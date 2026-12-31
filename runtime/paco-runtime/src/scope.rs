//! Scopes: who owns a task, how many of them run at once, and cancelling them.
//!
//! Every task and blocking job belongs to one scope: the innermost one open on
//! the task that started it, else the one that owns that task, else the
//! runtime's root scope. A scope is cancelled as a whole, with the scopes opened
//! inside it. Its tasks notice at their next suspension point and unwind there,
//! as a panic does, with the message [`CANCELLED`].

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, Weak};
use std::time::{Duration, Instant};

use crate::io::{IoDriver, TimerKey};
use crate::join::{Finish, Slot};
use crate::locals;
use crate::scheduler::SchedulerShared;
use crate::sync::Notify;
use crate::task::{TaskEntry, TaskRef};

pub(crate) const CANCELLED: &str = "cancelled";

/// A wait that ended because the task was cancelled. Whoever gets it takes back
/// what the wait registered, and drops what it owns, before [`Cancelled::unwind`].
#[must_use]
#[derive(Debug)]
pub(crate) struct Cancelled;

impl Cancelled {
    pub(crate) fn unwind(self) {
        locals::cancel_current();
    }
}

/// Starts unwinding the running task if it has been cancelled and isn't
/// unwinding yet. Returns whether it did: the caller's operation doesn't happen.
pub fn check_cancelled() -> bool {
    let cancelled = locals::with(|locals| locals.cancellable().is_some_and(|scope| scope.is_cancelled()));
    if cancelled {
        Cancelled.unwind();
    }
    cancelled
}

/// Whether the scope that owns the running task or job has been cancelled.
pub fn cancelled() -> bool {
    locals::with(|locals| locals.owner().is_some_and(|scope| scope.is_cancelled()))
}

/// The first thing a task or job does. One whose scope is cancelled already ends
/// here, a job too, though nothing can cancel it once it runs.
pub fn start_task() {
    if cancelled() {
        Cancelled.unwind();
    }
}

pub struct Scope {
    scheduler: Arc<SchedulerShared>,
    io: Arc<IoDriver>,
    parent: Option<Arc<Scope>>,
    cancelled: AtomicBool,
    state: Mutex<State>,
}

struct State {
    next_id: u64,
    /// The tasks and jobs that haven't ended.
    running: usize,
    /// How many of them hold one of the `limit` places.
    limited: usize,
    limit: usize,
    /// The task that opened the scope, while it waits for a place or for the
    /// tasks to end. Nobody else waits for either.
    waiter: Option<Notify>,
    tasks: HashMap<u64, Weak<TaskEntry>>,
    children: Vec<Weak<Scope>>,
    /// The panics no `join` has returned, in the order they happened.
    panics: Vec<(u64, String)>,
    deadline: Option<TimerKey>,
}

/// A task's or job's membership of its scope.
pub(crate) struct Member {
    pub(crate) scope: Arc<Scope>,
    id: u64,
    limited: bool,
    /// Whether the scope panics with this task's panic if nobody joins it.
    reports: bool,
}

impl Member {
    pub(crate) fn track(&self, task: &TaskRef) {
        self.scope.state().tasks.insert(self.id, Arc::downgrade(task));
    }

    pub(crate) fn panicked(&self, message: &str) {
        if self.reports {
            self.scope.state().panics.push((self.id, message.to_string()));
        }
    }

    /// `join` has returned the task's panic to the program.
    pub(crate) fn panic_seen(&self) {
        if self.reports {
            self.scope.state().panics.retain(|(id, _)| *id != self.id);
        }
    }

    fn leave(&self) {
        let waiter = {
            let mut state = self.scope.state();
            state.tasks.remove(&self.id);
            state.running -= 1;
            state.limited -= usize::from(self.limited);
            if state.running == 0 || self.limited { state.waiter.take() } else { None }
        };
        if let Some(waiter) = waiter {
            waiter.notify();
        }
    }
}

/// Ends a task or job: its joiners first, then its scope.
pub(crate) struct Completion<T> {
    pub(crate) slot: Arc<Mutex<Slot<T>>>,
    pub(crate) member: Arc<Member>,
}

impl<T: Send> Finish for Completion<T> {
    fn finish(&self) {
        self.slot.finish();
        self.member.leave();
    }
}

impl Scope {
    pub(crate) fn new(scheduler: Arc<SchedulerShared>, io: Arc<IoDriver>, parent: Option<Arc<Scope>>) -> Arc<Self> {
        let state = State {
            next_id: 0,
            running: 0,
            limited: 0,
            limit: usize::MAX,
            waiter: None,
            tasks: HashMap::new(),
            children: Vec::new(),
            panics: Vec::new(),
            deadline: None,
        };
        let scope =
            Arc::new(Self { scheduler, io, parent, cancelled: AtomicBool::new(false), state: Mutex::new(state) });
        if let Some(parent) = &scope.parent {
            let mut outer = parent.state();
            outer.children.push(Arc::downgrade(&scope));
            // `cancel` sets this under the same lock, before it reads `children`.
            scope.cancelled.store(parent.is_cancelled(), Ordering::Release);
        }
        scope
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().expect("a scope's lock is never held across a panic")
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Acquire)
    }

    /// At most `limit` of the tasks started by the task that opened the scope
    /// exist at once from now on.
    pub fn limit(&self, limit: usize) {
        self.state().limit = limit;
    }

    /// Cancels the scope `after` from now, unless an earlier call does so sooner.
    pub fn deadline(self: &Arc<Self>, after: Duration) {
        // One past what the clock can hold never comes.
        let Some(at) = Instant::now().checked_add(after) else { return };
        let mut state = self.state();
        if state.deadline.is_some_and(|(earlier, _)| earlier <= at) {
            return;
        }
        let key = self.io.add_cancellation(at, Arc::downgrade(self));
        if let Some(later) = state.deadline.replace(key) {
            self.io.cancel_timer(&later);
        }
    }

    /// Makes the caller's next [`spawn_selected`](crate::spawn_selected) start its
    /// task here.
    pub fn select(self: &Arc<Self>) {
        locals::with(|locals| locals.selected = Some(self.clone()));
    }

    /// Cancels the scope's tasks, and the scopes opened inside it.
    pub fn cancel(&self) {
        let (waiter, tasks, children) = {
            let mut state = self.state();
            if self.cancelled.swap(true, Ordering::AcqRel) {
                return;
            }
            let tasks: Vec<_> = state.tasks.values().filter_map(Weak::upgrade).collect();
            let children: Vec<_> = state.children.iter().filter_map(Weak::upgrade).collect();
            (state.waiter.take(), tasks, children)
        };
        // Before the tasks, which may be waiting in one of these.
        children.iter().for_each(|child| child.cancel());
        tasks.iter().for_each(|task| task.wake_cancelled(&self.scheduler));
        if let Some(waiter) = waiter {
            waiter.notify();
        }
    }

    /// Suspends the caller until every task of the scope has ended. Cancelling
    /// the caller doesn't end this wait: the tasks may borrow from its stack.
    pub fn wait(&self) {
        loop {
            let notify = Notify::current(&self.scheduler);
            {
                let mut state = self.state();
                if state.running == 0 {
                    return;
                }
                state.waiter = Some(notify.clone());
            }
            notify.park_through();
        }
    }

    /// The message of the earliest panic that no `join` returned.
    pub fn take_panic(&self) -> Option<String> {
        let panics = std::mem::take(&mut self.state().panics);
        panics.into_iter().next().map(|(_, message)| message)
    }

    /// Ends a scope opened by [`Runtime::open_scope`](crate::Runtime::open_scope),
    /// on the same task. Tasks still in it are cancelled and waited for.
    pub fn close(self: &Arc<Self>) {
        if self.state().running > 0 {
            self.cancel();
            self.wait();
        }
        if let Some(deadline) = self.state().deadline.take() {
            self.io.cancel_timer(&deadline);
        }
        if let Some(parent) = &self.parent {
            parent.state().children.retain(|child| !std::ptr::eq(child.as_ptr(), Arc::as_ptr(self)));
        }
        locals::with(|locals| locals.scopes.retain(|scope| !Arc::ptr_eq(scope, self)));
    }

    /// Makes room for a task the caller starts, suspending it while the limit is
    /// reached. The second value says the caller was cancelled meanwhile.
    pub(crate) fn enter(self: &Arc<Self>, reports: bool) -> (Member, Option<Cancelled>) {
        let limited = locals::with(|locals| locals.scopes.iter().any(|scope| Arc::ptr_eq(scope, self)));
        let mut stopped = None;
        loop {
            let notify = Notify::current(&self.scheduler);
            {
                let mut state = self.state();
                if !limited || state.limited < state.limit || self.is_cancelled() {
                    let id = state.next_id;
                    state.next_id += 1;
                    state.running += 1;
                    state.limited += usize::from(limited);
                    return (Member { scope: self.clone(), id, limited, reports }, stopped);
                }
                state.waiter = Some(notify.clone());
            }
            if let Err(cancelled) = notify.park() {
                self.state().waiter = None;
                // What the caller starts must not run, whichever scope the
                // cancellation has reached so far.
                self.cancel();
                stopped = Some(cancelled);
            }
        }
    }
}
