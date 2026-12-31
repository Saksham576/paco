use std::collections::VecDeque;
use std::num::NonZeroUsize;
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::Duration;

use crate::join::{self, Finish, JoinHandle};
use crate::locals::{self, Locals};
use crate::scheduler::Runtime;
use crate::scope::{Completion, Scope};

const IDLE_TIMEOUT: Duration = Duration::from_secs(5);
const THREADS: NonZeroUsize = NonZeroUsize::new(512).expect("it isn't zero");

type Job = Box<dyn FnOnce() + Send>;

#[derive(Default)]
struct State {
    jobs: VecDeque<Job>,
    /// Threads waiting for a job, those just told of one included.
    idle: usize,
    threads: usize,
}

struct Pool {
    state: Mutex<State>,
    ready: Condvar,
    max_threads: usize,
}

impl Pool {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().expect("the blocking pool's lock is never held across a panic")
    }
}

pub struct BlockingPool {
    pool: Arc<Pool>,
}

impl Default for BlockingPool {
    fn default() -> Self {
        Self::new()
    }
}

impl BlockingPool {
    pub fn new() -> Self {
        Self::with_threads(THREADS)
    }

    /// A pool that runs at most `max` jobs at once.
    pub(crate) fn with_threads(max: NonZeroUsize) -> Self {
        let (state, ready) = (Mutex::default(), Condvar::new());
        Self { pool: Arc::new(Pool { state, ready, max_threads: max.get() }) }
    }

    /// Runs `f` as a member of `scope`.
    pub(crate) fn spawn<T, F>(&self, runtime: &Runtime, scope: &Arc<Scope>, f: F) -> JoinHandle<T>
    where
        T: Send + 'static,
        F: FnOnce() -> T + Send + 'static,
    {
        let (member, stopped) = scope.enter(false);
        let (slot, member) = (join::new_slot(), Arc::new(member));
        let completion = Completion { slot: slot.clone(), member: member.clone() };
        self.submit(Box::new(move || {
            let mut locals = Locals::of_job(Some(completion.member.scope.clone()));
            let result = locals::run_with(&mut locals, || join::run_body(f));
            join::store(&completion.slot, &completion.member, result);
            completion.finish();
        }));
        if let Some(cancelled) = stopped {
            cancelled.unwind();
        }
        JoinHandle::from_parts(slot, runtime.shared().clone(), Some(member))
    }

    /// Runs `f` outside every scope.
    pub(crate) fn run<T, F>(&self, runtime: &Runtime, f: F) -> JoinHandle<T>
    where
        T: Send + 'static,
        F: FnOnce() -> T + Send + 'static,
    {
        let slot = join::new_slot();
        let body_slot = slot.clone();
        self.submit(Box::new(move || {
            let result = locals::run_with(&mut Locals::of_job(None), || join::run_body(f));
            join::put(&body_slot, result);
            body_slot.finish();
        }));
        JoinHandle::from_parts(slot, runtime.shared().clone(), None)
    }

    fn submit(&self, job: Job) {
        let mut state = self.pool.state();
        state.jobs.push_back(job);
        if state.jobs.len() > state.idle && state.threads < self.pool.max_threads {
            state.threads += 1;
            let pool = self.pool.clone();
            std::thread::spawn(move || worker_loop(&pool));
        }
        drop(state);
        self.pool.ready.notify_one();
    }
}

fn worker_loop(pool: &Pool) {
    let mut state = pool.state();
    loop {
        if let Some(job) = state.jobs.pop_front() {
            drop(state);
            job();
            state = pool.state();
            continue;
        }
        state.idle += 1;
        let waited = pool.ready.wait_timeout_while(state, IDLE_TIMEOUT, |state| state.jobs.is_empty());
        state = waited.expect("the blocking pool's lock is never held across a panic").0;
        state.idle -= 1;
        if state.jobs.is_empty() {
            state.threads -= 1;
            return;
        }
    }
}
