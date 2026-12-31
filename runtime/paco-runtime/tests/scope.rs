use std::num::NonZeroUsize;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use paco_runtime::{Access, Poison, Runtime, Signal, Wake, channel, spawn, spawn_in, unlock_cell};

const LONG: Duration = Duration::from_secs(60);
const SOON: Duration = Duration::from_secs(5);

/// Counts how many of its holders exist at once.
#[derive(Default)]
struct Gauge {
    now: AtomicUsize,
    most: AtomicUsize,
}

impl Gauge {
    fn hold(&self, work: impl FnOnce()) {
        self.most.fetch_max(self.now.fetch_add(1, Ordering::SeqCst) + 1, Ordering::SeqCst);
        work();
        self.now.fetch_sub(1, Ordering::SeqCst);
    }
}

#[test]
fn a_deadline_cancels_a_sleeping_task() {
    let runtime = Arc::new(Runtime::new(2));
    let started = Instant::now();
    let scope = runtime.open_scope();
    scope.deadline(LONG);
    scope.deadline(Duration::from_millis(50));
    let inner = runtime.clone();
    let task = spawn_in(&runtime, &scope, move || inner.sleep_until(Instant::now() + LONG));
    scope.wait();
    assert!(task.join().expect_err("the task was cancelled").cancelled);
    assert_eq!(scope.take_panic(), None);
    scope.close();
    assert!(started.elapsed() < SOON);
}

#[test]
fn a_limited_scope_never_has_more_tasks_than_its_limit() {
    let runtime = Arc::new(Runtime::new(4));
    let gauge = Arc::new(Gauge::default());
    let scope = runtime.open_scope();
    scope.limit(4);
    for _ in 0..100 {
        let (gauge, inner) = (gauge.clone(), runtime.clone());
        let nap = move || inner.sleep_until(Instant::now() + Duration::from_millis(1));
        drop(spawn(&runtime, move || gauge.hold(nap)));
    }
    scope.wait();
    scope.close();
    assert_eq!(gauge.most.load(Ordering::SeqCst), 4);
}

#[test]
fn the_limit_leaves_the_tasks_of_the_scopes_tasks_out() {
    let runtime = Arc::new(Runtime::new(1));
    let scope = runtime.open_scope();
    scope.limit(1);
    let inner = runtime.clone();
    let task = spawn(&runtime, move || spawn(&inner, || 7).join().expect("the child ends"));
    assert_eq!(task.join().expect("the task ends"), 7);
    scope.close();
}

#[test]
fn every_wait_ends_when_the_scope_is_cancelled() {
    let runtime = Arc::new(Runtime::new(2));
    let scope = runtime.open_scope();
    let word = Arc::new(AtomicU64::new(0));
    runtime.lock_cell(&word, Access::Exclusive);
    let (full, _receiver) = channel::<i32>(&runtime, 1);
    full.send(1).expect("there is room");
    let (_sender, empty) = channel::<i32>(&runtime, 1);
    let (reader, _writer) = std::net::UdpSocket::bind("127.0.0.1:0").map(|socket| (socket, ())).expect("a socket");

    let mut tasks = Vec::new();
    type Wait = Box<dyn FnOnce(&Arc<Runtime>) + Send>;
    let mut start = |wait: Wait| {
        let inner = runtime.clone();
        tasks.push(spawn(&runtime, move || wait(&inner)));
    };
    start(Box::new(|runtime| runtime.sleep_until(Instant::now() + LONG)));
    start(Box::new(move |_| assert!(full.send(2).is_err())));
    start(Box::new(move |_| assert!(empty.recv().is_err())));
    start(Box::new(|runtime| assert_eq!(runtime.wait_signal(&Signal::new(), None), Wake::Cancelled)));
    start(Box::new(move |runtime| {
        assert_eq!(runtime.wait_readable_until(&reader, None, None).unwrap(), Wake::Cancelled);
    }));
    let contended = word.clone();
    start(Box::new(move |runtime| assert!(!runtime.lock_cell(&contended, Access::Exclusive))));
    start(Box::new(|runtime| {
        let sleeper = runtime.clone();
        let child = spawn(runtime, move || sleeper.sleep_until(Instant::now() + LONG));
        assert!(child.join().expect_err("the join was cancelled").cancelled);
    }));
    std::thread::sleep(Duration::from_millis(50));
    scope.cancel();
    for (index, task) in tasks.iter().enumerate() {
        let panic = task.join().expect_err("the task was cancelled");
        assert!(panic.cancelled, "task {index}: {}", panic.message);
    }
    scope.close();
    unlock_cell(&word, Access::Exclusive, Poison::Keep);
    assert_eq!(word.load(Ordering::SeqCst), 0, "the cancelled waiter left the lock's queue");
}

#[test]
fn a_cancelled_waiter_passes_the_lock_on() {
    let runtime = Arc::new(Runtime::new(4));
    for round in 0..300 {
        let word = Arc::new(AtomicU64::new(0));
        runtime.lock_cell(&word, Access::Exclusive);
        let scope = runtime.open_scope();
        let lock_in = |scope: &Arc<paco_runtime::Scope>, access| {
            let (inner, word) = (runtime.clone(), word.clone());
            spawn_in(&runtime, scope, move || {
                inner.lock_cell(&word, access);
                if !paco_runtime::unwinding() {
                    unlock_cell(&word, access, Poison::Keep);
                }
            })
        };
        let doomed = lock_in(&scope, Access::Exclusive);
        let others =
            [Access::Shared, Access::Exclusive, Access::Shared].map(|access| lock_in(runtime.root_scope(), access));
        (0..round * 20).for_each(|_| std::hint::spin_loop());
        unlock_cell(&word, Access::Exclusive, Poison::Keep);
        scope.cancel();
        let _ = doomed.join();
        for other in others {
            other.join().expect("it gets the lock");
        }
        scope.close();
        assert_eq!(word.load(Ordering::SeqCst), 0, "round {round}");
    }
}

#[test]
fn cancelling_reaches_the_scopes_opened_inside() {
    let runtime = Arc::new(Runtime::new(2));
    let scope = runtime.open_scope();
    let inner = runtime.clone();
    let task = spawn_in(&runtime, &scope, move || {
        let nested = inner.open_scope();
        let sleeper = inner.clone();
        let child = spawn(&inner, move || sleeper.sleep_until(Instant::now() + LONG));
        nested.wait();
        nested.close();
        assert!(child.join_through().expect_err("the child was cancelled").cancelled);
        paco_runtime::cancelled()
    });
    std::thread::sleep(Duration::from_millis(20));
    scope.cancel();
    assert!(task.join().expect("waiting for a scope is not interrupted"));
    scope.close();
}

#[test]
fn a_task_started_in_a_cancelled_scope_sees_it_first() {
    let runtime = Runtime::new(1);
    let scope = runtime.open_scope();
    scope.limit(1);
    scope.cancel();
    for _ in 0..3 {
        let task = spawn_in(&runtime, &scope, paco_runtime::start_task);
        assert!(task.join().expect_err("the task was cancelled").cancelled);
        let job = runtime.spawn_blocking(paco_runtime::start_task);
        assert!(job.join().expect_err("the job was cancelled").cancelled);
    }
    scope.close();
}

#[test]
fn a_scope_reports_the_earliest_panic_nobody_joined() {
    let runtime = Runtime::new(1);
    let scope = runtime.open_scope();
    let fail = |message: &'static str| move || paco_runtime::start_unwinding(message.to_string());
    let joined = spawn_in(&runtime, &scope, fail("first"));
    assert_eq!(joined.join().expect_err("it panics").message, "first");
    drop(spawn(&runtime, fail("bare")));
    drop(spawn_in(&runtime, &scope, fail("second")));
    scope.wait();
    drop(spawn_in(&runtime, &scope, fail("third")));
    scope.wait();
    assert_eq!(scope.take_panic().as_deref(), Some("second"));
    scope.close();
}

#[test]
fn cancelling_races_with_tasks_that_wake_and_wait() {
    let runtime = Arc::new(Runtime::new(4));
    for round in 0..300u64 {
        let scope = runtime.open_scope();
        let (sender, receiver) = channel::<u64>(&runtime, 1);
        drop(spawn(&runtime, move || while sender.send(1).is_ok() {}));
        drop(spawn(&runtime, move || while receiver.recv().is_ok() {}));
        let inner = runtime.clone();
        drop(spawn(&runtime, move || {
            while !paco_runtime::unwinding() {
                inner.sleep_until(Instant::now() + Duration::from_micros(round % 7));
            }
        }));
        std::thread::sleep(Duration::from_micros(round));
        scope.close();
    }
}

#[test]
fn blocking_jobs_beyond_the_pools_threads_wait_their_turn() {
    let mut runtime = Runtime::new(1);
    runtime.limit_blocking(NonZeroUsize::new(2).unwrap());
    let gauge = Arc::new(Gauge::default());
    for _ in 0..10 {
        let gauge = gauge.clone();
        runtime.spawn_blocking(move || gauge.hold(|| std::thread::sleep(Duration::from_millis(20))));
    }
    runtime.root_scope().wait();
    assert_eq!(gauge.most.load(Ordering::SeqCst), 2);
}
