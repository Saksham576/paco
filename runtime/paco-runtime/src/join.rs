use std::any::Any;
use std::sync::{Arc, Mutex};

use crate::scheduler::{Runtime, SchedulerShared};
use crate::scope::{self, Completion, Member, Scope};
use crate::sync::Notify;

#[derive(Debug)]
pub struct TaskPanic {
    pub message: String,
    /// Whether its scope was cancelled, rather than its code having panicked.
    pub cancelled: bool,
}

impl TaskPanic {
    pub(crate) fn cancelled() -> Self {
        Self { message: scope::CANCELLED.to_string(), cancelled: true }
    }

    pub(crate) fn from_payload(payload: Box<dyn Any + Send>) -> Self {
        let message = if let Some(s) = payload.downcast_ref::<&str>() {
            (*s).to_string()
        } else if let Some(s) = payload.downcast_ref::<String>() {
            s.clone()
        } else {
            "task panicked".to_string()
        };
        Self { message, cancelled: false }
    }
}

pub(crate) struct Slot<T> {
    value: Option<Result<T, TaskPanic>>,
    /// Whether a joiner may take `value`.
    finished: bool,
    waiters: Vec<Notify>,
}

pub(crate) fn new_slot<T>() -> Arc<Mutex<Slot<T>>> {
    Arc::new(Mutex::new(Slot { value: None, finished: false, waiters: Vec::new() }))
}

/// Runs a task's or job's body to its result, which is the panic its compiled
/// code unwound out of, if any, else its Rust panic or value. The tapes of a
/// gradient it unwound out of are released first, before a joiner can look.
pub(crate) fn run_body<T>(f: impl FnOnce() -> T) -> Result<T, TaskPanic> {
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)).map_err(TaskPanic::from_payload);
    crate::locals::release_recording();
    match crate::locals::take_unwinding() {
        Some(panic) => Err(panic),
        None => result,
    }
}

/// What is left to do once a task's body has returned and its stack is gone.
///
/// A joiner woken from the task's own stack could end the program while that
/// stack still held references of the task.
pub(crate) trait Finish: Send + Sync {
    fn finish(&self);
}

impl<T: Send> Finish for Mutex<Slot<T>> {
    /// Lets the joiners see the result.
    fn finish(&self) {
        let waiters = {
            let mut guard = self.lock().expect("join slot lock is never held across a panic");
            guard.finished = true;
            std::mem::take(&mut guard.waiters)
        };
        for waiter in waiters {
            waiter.notify();
        }
    }
}

/// Stores the result, which joiners see after [`Finish::finish`].
pub(crate) fn store<T>(slot: &Mutex<Slot<T>>, member: &Member, result: Result<T, TaskPanic>) {
    if let Err(panic) = &result
        && !panic.cancelled
    {
        member.panicked(&panic.message);
    }
    put(slot, result);
}

/// [`store`], for a job outside every scope.
pub(crate) fn put<T>(slot: &Mutex<Slot<T>>, result: Result<T, TaskPanic>) {
    slot.lock().expect("join slot lock is never held across a panic").value = Some(result);
}

pub struct JoinHandle<T> {
    slot: Arc<Mutex<Slot<T>>>,
    scheduler: Arc<SchedulerShared>,
    /// None for a job outside every scope.
    member: Option<Arc<Member>>,
}

impl<T> JoinHandle<T> {
    pub(crate) fn from_parts(
        slot: Arc<Mutex<Slot<T>>>,
        scheduler: Arc<SchedulerShared>,
        member: Option<Arc<Member>>,
    ) -> Self {
        Self { slot, scheduler, member }
    }
}

impl<T: Send + 'static> JoinHandle<T> {
    /// Suspends the caller until the task has ended, and returns its result. When
    /// the caller is cancelled first, it is unwinding on return.
    pub fn join(&self) -> Result<T, TaskPanic> {
        if scope::check_cancelled() {
            return Err(TaskPanic::cancelled());
        }
        loop {
            let notify = match self.take_or_register() {
                Ok(result) => return result,
                Err(notify) => notify,
            };
            if let Err(cancelled) = notify.park() {
                self.lock().waiters.retain(|waiter| !waiter.same(&notify));
                cancelled.unwind();
                return Err(TaskPanic::cancelled());
            }
        }
    }

    /// [`JoinHandle::join`], but cancelling the caller doesn't end the wait.
    pub fn join_through(&self) -> Result<T, TaskPanic> {
        loop {
            match self.take_or_register() {
                Ok(result) => return result,
                Err(notify) => notify.park_through(),
            }
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Slot<T>> {
        self.slot.lock().expect("join slot lock is never held across a panic")
    }

    fn take_or_register(&self) -> Result<Result<T, TaskPanic>, Notify> {
        let notify = Notify::current(&self.scheduler);
        let mut slot = self.lock();
        if slot.finished
            && let Some(result) = slot.value.take()
        {
            drop(slot);
            if let (Err(_), Some(member)) = (&result, &self.member) {
                member.panic_seen();
            }
            return Ok(result);
        }
        slot.waiters.push(notify.clone());
        Err(notify)
    }
}

/// Starts a task in the caller's current scope.
pub fn spawn<T, F>(runtime: &Runtime, f: F) -> JoinHandle<T>
where
    T: Send + 'static,
    F: FnOnce() -> T + Send + 'static,
{
    start(runtime, &runtime.current_scope(), false, f)
}

/// Starts a task in `scope`, which panics when it ends if the task did and
/// nobody joined it.
pub fn spawn_in<T, F>(runtime: &Runtime, scope: &Arc<Scope>, f: F) -> JoinHandle<T>
where
    T: Send + 'static,
    F: FnOnce() -> T + Send + 'static,
{
    start(runtime, scope, true, f)
}

/// [`spawn_in`] the scope the caller has [`select`](Scope::select)ed, else [`spawn`].
pub fn spawn_selected<T, F>(runtime: &Runtime, f: F) -> JoinHandle<T>
where
    T: Send + 'static,
    F: FnOnce() -> T + Send + 'static,
{
    match crate::locals::with(|locals| locals.selected.take()) {
        Some(scope) => spawn_in(runtime, &scope, f),
        None => spawn(runtime, f),
    }
}

/// When the caller is cancelled while it waits for a place in `scope`, the task
/// starts cancelled and the caller is unwinding on return.
fn start<T, F>(runtime: &Runtime, scope: &Arc<Scope>, reports: bool, f: F) -> JoinHandle<T>
where
    T: Send + 'static,
    F: FnOnce() -> T + Send + 'static,
{
    let (member, stopped) = scope.enter(reports);
    let (slot, member) = (new_slot(), Arc::new(member));
    let completion = Arc::new(Completion { slot: slot.clone(), member: member.clone() });
    let (body_slot, body_member) = (slot.clone(), member.clone());
    let body = move || store(&body_slot, &body_member, run_body(f));
    runtime.spawn_raw(body, completion, scope.clone(), |task| member.track(task));
    if let Some(cancelled) = stopped {
        cancelled.unwind();
    }
    JoinHandle::from_parts(slot, runtime.shared().clone(), Some(member))
}
