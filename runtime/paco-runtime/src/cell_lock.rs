//! The lock of a `Mutex` or an `RwLock` cell: one word in the cell, and here
//! the queue of the tasks waiting for it. Compiled code takes and gives back an
//! uncontended lock with one compare-and-swap of its own, which fails while any
//! of the word's flags is set, and calls this module for the rest.
//!
//! Anyone may change who holds the lock, but [`WAITERS`] and [`WRITER_WAITING`]
//! change only under the lock of the address's shard, which guards the queue.
//!
//! A release wakes the first waiter, or every reader at the front of the queue,
//! without giving it the lock, so tasks that are running can use the lock until
//! the woken one is scheduled. Handing it over each time would make all of them
//! wait for that, one after another. A waiter that finds the lock taken again
//! after [`STARVED`] is handed it by the next release.

use std::collections::{BTreeMap, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use crate::scheduler::{Runtime, SchedulerShared};
use crate::scope::Cancelled;
use crate::sync::Notify;

/// The number of readers holding the lock.
const READERS: u64 = (1 << 32) - 1;
/// A writer holds it.
const WRITER: u64 = 1 << 32;
/// A task panicked while updating the value.
const POISONED: u64 = 1 << 33;
/// The first waiter in the queue hasn't been woken, so whoever leaves the lock
/// free has to wake it.
const WAITERS: u64 = 1 << 34;
/// A writer that hasn't been woken is queued, which keeps new readers out.
const WRITER_WAITING: u64 = 1 << 35;
/// A writer is trying for the lock without having queued, which keeps new
/// readers from taking it for as long as they try too. Only a hint: whoever sets
/// it clears it, for others as well, on getting the lock or on queueing.
const WRITER_TRYING: u64 = 1 << 36;

const SPIN_ROUNDS: u32 = 7;
const STARVED: Duration = Duration::from_millis(1);

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Access {
    Shared,
    Exclusive,
}

/// What giving back a lock does to the cell's poison.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Poison {
    Keep,
    Set,
    Clear,
}

struct Waiter {
    access: Access,
    notify: Notify,
    /// Set once the lock is the waiter's, which is then out of the queue.
    granted: Arc<AtomicBool>,
    /// It was woken and has not run since. A woken writer is always the first.
    woken: bool,
    /// It found the lock taken again after [`STARVED`].
    starved: bool,
}

#[derive(Default)]
struct Queue {
    waiters: VecDeque<Waiter>,
    writers: usize,
}

impl Queue {
    fn push(&mut self, waiter: Waiter) {
        self.writers += usize::from(waiter.access == Access::Exclusive);
        self.waiters.push_back(waiter);
    }

    fn remove(&mut self, index: usize) -> Waiter {
        let waiter = self.waiters.remove(index).expect("the index of a queued waiter");
        self.writers -= usize::from(waiter.access == Access::Exclusive);
        waiter
    }

    fn position(&self, granted: &Arc<AtomicBool>) -> usize {
        let position = self.waiters.iter().position(|waiter| Arc::ptr_eq(&waiter.granted, granted));
        position.expect("a waiter without the lock is queued")
    }

    /// The word's flags for this queue, or for what is left of it without the
    /// waiter at `leaving`.
    fn flags(&self, leaving: Option<usize>) -> u64 {
        let mut left = self.waiters.iter().enumerate().filter(|(index, _)| Some(*index) != leaving);
        let first = left.next().map(|(_, first)| first);
        let is_writer = |waiter: &Waiter| waiter.access == Access::Exclusive;
        let leaves = leaving.is_some_and(|index| is_writer(&self.waiters[index]));
        let woken = first.is_some_and(|first| first.woken && is_writer(first));
        let waiters = if first.is_none_or(|first| first.woken) { 0 } else { WAITERS };
        let writer = if self.writers == usize::from(leaves) + usize::from(woken) { 0 } else { WRITER_WAITING };
        waiters | writer
    }

    /// How many readers are before the first writer.
    fn leading_readers(&self) -> usize {
        self.waiters.iter().take_while(|waiter| waiter.access == Access::Shared).count()
    }
}

/// The queues by the address of their word. A queue without waiters has no entry.
type Shard = BTreeMap<usize, Queue>;

const SHARDS: usize = 64;
static QUEUES: [Mutex<Shard>; SHARDS] = [const { Mutex::new(BTreeMap::new()) }; SHARDS];

fn shard(address: usize) -> MutexGuard<'static, Shard> {
    // Cells are at least 16 bytes apart, and most are more.
    let hash = (address >> 4) ^ (address >> 10);
    QUEUES[hash % SHARDS].lock().expect("a shard's lock is never held across a panic")
}

/// Whether `access` can be had with the word at `state`, which may have waiters.
fn is_free(state: u64, access: Access) -> bool {
    match access {
        Access::Shared => state & (WRITER | WRITER_WAITING) == 0 && state & READERS != READERS,
        Access::Exclusive => state & (WRITER | READERS) == 0,
    }
}

fn hold(access: Access) -> u64 {
    match access {
        Access::Shared => 1,
        Access::Exclusive => WRITER,
    }
}

/// Changes the word in one step from its state to what `next` says. `None`
/// leaves it, and returns `false`.
fn change(word: &AtomicU64, next: impl FnMut(u64) -> Option<u64>) -> bool {
    word.fetch_update(Ordering::AcqRel, Ordering::Relaxed, next).is_ok()
}

/// Tries for a moment: most critical sections are shorter than a suspension.
/// Each try waits twice as long as the one before, since every one of them takes
/// the word's cache line from the task that holds the lock.
fn spin(word: &AtomicU64, access: Access) -> bool {
    for round in 0..SPIN_ROUNDS {
        let mut taken = false;
        change(word, |state| {
            taken = is_free(state, access) && (access == Access::Exclusive || state & WRITER_TRYING == 0);
            match access {
                _ if taken => Some((state & !WRITER_TRYING) + hold(access)),
                Access::Exclusive if state & READERS != 0 && state & WRITER_TRYING == 0 => Some(state | WRITER_TRYING),
                _ => None,
            }
        });
        if taken {
            return true;
        }
        (0..1 << round).for_each(|_| std::hint::spin_loop());
    }
    false
}

impl Runtime {
    /// Takes the lock at `word`, suspending the task (or parking the thread
    /// outside one) until it is free. Returns whether the cell is poisoned; the
    /// caller holds the lock either way, unless its task was cancelled while it
    /// waited and is unwinding now.
    pub fn lock_cell(&self, word: &AtomicU64, access: Access) -> bool {
        if !spin(word, access)
            && let Err(cancelled) = wait(self.shared(), word, access)
        {
            cancelled.unwind();
            return false;
        }
        // Only a writer changes it, and none can while the caller holds the lock.
        is_poisoned(word)
    }
}

pub fn is_poisoned(word: &AtomicU64) -> bool {
    word.load(Ordering::Acquire) & POISONED != 0
}

fn with_flags(state: u64, flags: u64) -> u64 {
    state & !(WAITERS | WRITER_WAITING | WRITER_TRYING) | flags
}

/// Takes the lock for the waiter at `index`, which leaves the queue, if it is
/// free. The word gets the queue's flags either way, in one step that no release
/// can come between.
fn take_or_flag(word: &AtomicU64, queue: &mut Queue, index: usize) -> bool {
    queue.waiters[index].woken = false;
    let access = queue.waiters[index].access;
    let (waiting, leaving) = (queue.flags(None), queue.flags(Some(index)));
    // Only the writers before a reader keep it out.
    let passes_writers = index < queue.leading_readers();
    let mut taken = false;
    change(word, |state| {
        let state = if passes_writers { state & !WRITER_WAITING } else { state };
        taken = is_free(state, access);
        Some(if taken { with_flags(state, leaving) + hold(access) } else { with_flags(state, waiting) })
    });
    if taken {
        queue.remove(index);
    }
    taken
}

fn wait(scheduler: &Arc<SchedulerShared>, word: &AtomicU64, access: Access) -> Result<(), Cancelled> {
    let address = std::ptr::from_ref(word) as usize;
    let since = Instant::now();
    let granted = Arc::new(AtomicBool::new(false));
    let mut notify = Notify::current(scheduler);
    {
        let mut shard = shard(address);
        let queue = shard.entry(address).or_default();
        let (notify, granted) = (notify.clone(), granted.clone());
        queue.push(Waiter { access, notify, granted, woken: false, starved: false });
        if take_or_flag(word, queue, queue.waiters.len() - 1) {
            if queue.waiters.is_empty() {
                shard.remove(&address);
            }
            return Ok(());
        }
    }
    loop {
        let waited = notify.park();
        // No release grants the lock to anyone while this waiter has it.
        let taken = waited.is_ok() && access == Access::Exclusive && spin(word, access);
        // A grant notifies before it lets go of the shard.
        let mut shard = shard(address);
        if granted.load(Ordering::Acquire) {
            return Ok(());
        }
        let queue = shard.get_mut(&address).expect("a waiter without the lock is queued");
        let index = queue.position(&granted);
        if waited.is_err() {
            queue.remove(index);
            pass_on(word, queue);
        }
        if taken {
            queue.remove(index);
            let flags = queue.flags(None);
            change(word, |state| Some(with_flags(state, flags)));
        }
        if taken || waited.is_err() || take_or_flag(word, queue, index) {
            if queue.waiters.is_empty() {
                shard.remove(&address);
            }
            return waited;
        }
        // Each notification is good for one wake.
        notify = Notify::current(scheduler);
        queue.waiters[index].notify = notify.clone();
        queue.waiters[index].starved = since.elapsed() >= STARVED;
    }
}

/// Wakes the waiters a release would, if they could have the lock now: the one
/// that has left the queue may have been woken for it, or kept them out.
fn pass_on(word: &AtomicU64, queue: &mut Queue) {
    let next = queue.leading_readers().max(1);
    let mut flags = queue.flags(None);
    let mut free = false;
    change(word, |state| {
        let state = with_flags(state, flags);
        free = queue.waiters.front().is_some_and(|first| is_free(state & !WRITER_WAITING, first.access));
        Some(state)
    });
    if free {
        let woken = wake(queue, next);
        flags = queue.flags(None);
        change(word, |state| Some(with_flags(state, flags)));
        woken.iter().for_each(Notify::notify);
    }
}

/// Marks the first `count` waiters as woken, and returns those that weren't.
fn wake(queue: &mut Queue, count: usize) -> Vec<Notify> {
    let sleeping = queue.waiters.iter_mut().take(count).filter(|waiter| !waiter.woken);
    sleeping
        .map(|waiter| {
            waiter.woken = true;
            waiter.notify.clone()
        })
        .collect()
}

/// Gives back the lock at `word`, which the caller holds with `access`, and
/// lets the next waiters have it. Whoever has it next may free the cell, so
/// nothing reads `word` after its last change.
pub fn unlock_cell(word: &AtomicU64, access: Access, poison: Poison) {
    let released = |state: u64| {
        let state = state - hold(access);
        match poison {
            Poison::Keep => state,
            Poison::Set => state | POISONED,
            Poison::Clear => state & !POISONED,
        }
    };
    let wakes_nobody = |state: u64| state & (READERS | WRITER) != 0 || state & WAITERS == 0;
    let release = |state: u64| Some(released(state)).filter(|state| wakes_nobody(*state));
    if change(word, release) {
        return;
    }
    let address = std::ptr::from_ref(word) as usize;
    let mut shard = shard(address);
    // The caller still holds the lock, but another reader may have come or a
    // waiter may have given up its flag before the shard was locked.
    if change(word, release) {
        return;
    }
    let queue = shard.get_mut(&address).expect("a word with waiters has a queue");
    let next = queue.leading_readers().max(1);
    if !queue.waiters.iter().take(next).any(|waiter| waiter.starved) {
        let woken = wake(queue, next);
        let flags = queue.flags(None);
        change(word, |state| Some(with_flags(released(state), flags)));
        woken.iter().for_each(Notify::notify);
        return;
    }
    let granted: Vec<Waiter> = (0..next).map(|_| queue.remove(0)).collect();
    let flags = queue.flags(None);
    if queue.waiters.is_empty() {
        shard.remove(&address);
    }
    let holds: u64 = granted.iter().map(|waiter| hold(waiter.access)).sum();
    change(word, |state| Some(with_flags(released(state), flags) + holds));
    for waiter in granted {
        waiter.granted.store(true, Ordering::Release);
        waiter.notify.notify();
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicUsize;

    use super::*;

    fn wait_for(word: &AtomicU64, flags: u64) {
        while word.load(Ordering::Acquire) & flags != flags {
            std::thread::yield_now();
        }
    }

    fn queued(word: &AtomicU64) -> usize {
        let address = std::ptr::from_ref(word) as usize;
        shard(address).get(&address).map_or(0, |queue| queue.waiters.len())
    }

    #[test]
    fn the_fields_of_the_word_do_not_disturb_each_other() {
        let runtime = Arc::new(Runtime::new(1));
        let word = Arc::new(AtomicU64::new(0));
        runtime.lock_cell(&word, Access::Exclusive);
        unlock_cell(&word, Access::Exclusive, Poison::Set);
        assert_eq!(word.load(Ordering::Acquire), POISONED);

        assert!(runtime.lock_cell(&word, Access::Exclusive));
        let (runtime_, word_) = (runtime.clone(), word.clone());
        let reader = crate::spawn(&runtime, move || runtime_.lock_cell(&word_, Access::Shared));
        wait_for(&word, WAITERS);
        assert_eq!(word.load(Ordering::Acquire), WRITER | POISONED | WAITERS);
        unlock_cell(&word, Access::Exclusive, Poison::Keep);
        assert!(reader.join().expect("the reader ends"));
        runtime.run_until_idle();
        assert_eq!(word.load(Ordering::Acquire), POISONED | 1);
        unlock_cell(&word, Access::Shared, Poison::Keep);
        assert!(runtime.lock_cell(&word, Access::Exclusive));
        unlock_cell(&word, Access::Exclusive, Poison::Clear);
        assert_eq!(word.load(Ordering::Acquire), 0);
    }

    #[test]
    fn a_waiting_writer_goes_before_the_readers_that_come_after_it() {
        let runtime = Arc::new(Runtime::new(2));
        let word = Arc::new(AtomicU64::new(0));
        let order = Arc::new(Mutex::new(Vec::new()));
        runtime.lock_cell(&word, Access::Shared);
        let task = |access: Access| {
            let (runtime_, word, order) = (runtime.clone(), word.clone(), order.clone());
            crate::spawn(&runtime, move || {
                runtime_.lock_cell(&word, access);
                order.lock().unwrap().push(access);
                unlock_cell(&word, access, Poison::Keep);
            })
        };
        let writer = task(Access::Exclusive);
        wait_for(&word, WRITER_WAITING);
        let reader = task(Access::Shared);
        while queued(&word) < 2 {
            std::thread::yield_now();
        }
        unlock_cell(&word, Access::Shared, Poison::Keep);
        writer.join().expect("the writer ends");
        reader.join().expect("the reader ends");
        runtime.run_until_idle();
        assert_eq!(*order.lock().unwrap(), [Access::Exclusive, Access::Shared]);
        assert_eq!((word.load(Ordering::Acquire), queued(&word)), (0, 0));
    }

    /// On the only worker, B has to give it up for C to run and let A finish.
    #[test]
    fn a_task_that_waits_for_the_lock_leaves_its_worker_to_others() {
        let runtime = Arc::new(Runtime::new(1));
        let word = Arc::new(AtomicU64::new(0));
        let (locked, is_locked) = crate::channel(&runtime, 2);
        let (release, is_released) = crate::channel(&runtime, 1);
        let (runtime_a, word_a) = (runtime.clone(), word.clone());
        let a = crate::spawn(&runtime, move || {
            runtime_a.lock_cell(&word_a, Access::Exclusive);
            locked.send(()).expect("B waits");
            locked.send(()).expect("C waits");
            is_released.recv().expect("C sends");
            unlock_cell(&word_a, Access::Exclusive, Poison::Keep);
        });
        is_locked.recv().expect("A sends");
        let (runtime_b, word_b) = (runtime.clone(), word.clone());
        let b = crate::spawn(&runtime, move || {
            runtime_b.lock_cell(&word_b, Access::Exclusive);
            unlock_cell(&word_b, Access::Exclusive, Poison::Keep);
        });
        wait_for(&word, WAITERS);
        let c = crate::spawn(&runtime, move || {
            is_locked.recv().expect("A sends");
            release.send(()).expect("A waits");
        });
        for task in [a, b, c] {
            task.join().expect("the task ends");
        }
        runtime.run_until_idle();
        assert_eq!((word.load(Ordering::Acquire), queued(&word)), (0, 0));
    }

    /// Tasks and plain threads together, on a value only the lock protects.
    #[test]
    fn writers_exclude_everyone_and_nobody_waits_forever() {
        struct Shared {
            word: AtomicU64,
            readers: AtomicUsize,
            writers: AtomicUsize,
            writes: AtomicUsize,
        }
        const ROUNDS: usize = 2000;
        let runtime = Arc::new(Runtime::new(4));
        let shared = Arc::new(Shared {
            word: AtomicU64::new(0),
            readers: AtomicUsize::new(0),
            writers: AtomicUsize::new(0),
            writes: AtomicUsize::new(0),
        });
        let work = |seed: usize| {
            let (runtime, shared) = (runtime.clone(), shared.clone());
            move || {
                for round in 0..ROUNDS {
                    if (round + seed).is_multiple_of(3) {
                        runtime.lock_cell(&shared.word, Access::Exclusive);
                        assert_eq!(shared.writers.fetch_add(1, Ordering::SeqCst), 0);
                        assert_eq!(shared.readers.load(Ordering::SeqCst), 0);
                        // Two steps, so that writers together would lose some.
                        let writes = shared.writes.load(Ordering::Relaxed);
                        shared.writes.store(writes + 1, Ordering::Relaxed);
                        shared.writers.fetch_sub(1, Ordering::SeqCst);
                        unlock_cell(&shared.word, Access::Exclusive, Poison::Keep);
                    } else {
                        runtime.lock_cell(&shared.word, Access::Shared);
                        shared.readers.fetch_add(1, Ordering::SeqCst);
                        assert_eq!(shared.writers.load(Ordering::SeqCst), 0);
                        shared.readers.fetch_sub(1, Ordering::SeqCst);
                        unlock_cell(&shared.word, Access::Shared, Poison::Keep);
                    }
                }
                (0..ROUNDS).filter(|round| (round + seed).is_multiple_of(3)).count()
            }
        };
        let threads: Vec<_> = (0..3).map(|seed| std::thread::spawn(work(seed))).collect();
        let tasks: Vec<_> = (0..24).map(|seed| crate::spawn(&runtime, work(seed))).collect();
        let written: usize = threads.into_iter().map(|thread| thread.join().unwrap()).sum::<usize>()
            + tasks.into_iter().map(|task| task.join().expect("no assertion fails")).sum::<usize>();
        runtime.run_until_idle();
        assert_eq!(shared.writes.load(Ordering::SeqCst), written);
        assert_eq!((shared.word.load(Ordering::SeqCst), queued(&shared.word)), (0, 0));
    }
}
