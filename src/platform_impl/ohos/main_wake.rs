//! Coalesced wake-ups of the Ability main-thread event loop.
//!
//! `openharmony-ability` delivers wakes as `Entry::Wake` items on the same FIFO that
//! `drain_input()` empties in a loop. A wake pushed *while* the handler is running (a VSync
//! callback landing during a slow frame, `ControlFlow::WaitUntil` already in the past,
//! `EventLoopProxy::send_event` from a worker, ...) would therefore be popped by the very same
//! `drain_input()` call, and a frame slower than one VSync period could keep that loop spinning
//! forever without ever yielding back to libuv.
//!
//! [`MainWake`] tracks whether a loop turn is in progress. Wakes requested during a turn are only
//! recorded; when the turn ends a single wake is scheduled for the *next* main-thread tick
//! instead, so `drain_input()` can return first.
use std::sync::{Arc, Mutex};

/// Dispatches a task onto a later main-thread tick. Returns `false` if it could not be queued.
pub(crate) type DeferredDispatch<'a> = &'a dyn Fn(Box<dyn FnOnce() + Send + 'static>) -> bool;

#[derive(Debug, Default)]
struct WakeState {
    /// The loop handler is currently running a turn.
    in_turn: bool,
    /// A wake has been pushed to the Ability queue since the last turn began.
    requested: bool,
    /// A wake was requested during the current turn and must be scheduled when it ends.
    deferred: bool,
}

#[derive(Default)]
pub(crate) struct MainWake {
    state: Mutex<WakeState>,
    waker: Mutex<Option<Arc<dyn Fn() + Send + Sync>>>,
}

impl std::fmt::Debug for MainWake {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MainWake").field("state", &self.state).finish_non_exhaustive()
    }
}

impl MainWake {
    pub(crate) fn set_waker(&self, waker: impl Fn() + Send + Sync + 'static) {
        *self.waker.lock().unwrap() = Some(Arc::new(waker));
    }

    /// Requests a loop turn. During a turn this only marks the wake as deferred; it is never
    /// pushed into the Ability queue that is being drained.
    pub(crate) fn notify(&self) {
        {
            let mut state = self.state.lock().unwrap();
            if state.in_turn {
                state.deferred = true;
                return;
            }
            if state.requested {
                return;
            }
            state.requested = true;
        }
        let waker = self.waker.lock().unwrap().clone();
        if let Some(waker) = waker {
            waker();
        } else {
            self.state.lock().unwrap().requested = false;
        }
    }

    /// Marks the start of a loop turn. Everything queued so far is observed by this turn.
    pub(crate) fn begin_turn(&self) {
        let mut state = self.state.lock().unwrap();
        state.in_turn = true;
        state.requested = false;
        state.deferred = false;
    }

    /// Marks the end of a loop turn and, if a wake was requested during it, schedules exactly one
    /// wake on a later main-thread tick through `dispatch`.
    ///
    /// If `dispatch` fails (bridge not ready or already closed) and `fallback` is set, the wake is
    /// pushed directly instead; this may cost one more turn of the current drain but never loses
    /// the wake. With `fallback` unset (loop shutting down) the deferred wake is dropped.
    pub(crate) fn end_turn(self: &Arc<Self>, dispatch: DeferredDispatch<'_>, fallback: bool) {
        let deferred = {
            let mut state = self.state.lock().unwrap();
            state.in_turn = false;
            std::mem::take(&mut state.deferred)
        };
        if !deferred {
            return;
        }
        let wake = Arc::clone(self);
        if !dispatch(Box::new(move || wake.notify())) && fallback {
            self.notify();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    type Tasks = Arc<Mutex<Vec<Box<dyn FnOnce() + Send>>>>;

    fn wake_with_counter() -> (Arc<MainWake>, Arc<AtomicUsize>) {
        let wake = Arc::new(MainWake::default());
        let count = Arc::new(AtomicUsize::new(0));
        let counter = count.clone();
        wake.set_waker(move || {
            counter.fetch_add(1, Ordering::SeqCst);
        });
        (wake, count)
    }

    fn queue(tasks: &Tasks) -> impl Fn(Box<dyn FnOnce() + Send>) -> bool + '_ {
        move |task| {
            tasks.lock().unwrap().push(task);
            true
        }
    }

    fn run_all(tasks: &Tasks) {
        let pending = std::mem::take(&mut *tasks.lock().unwrap());
        for task in pending {
            task();
        }
    }

    #[test]
    fn notify_during_turn_is_deferred_without_waking() {
        let (wake, count) = wake_with_counter();
        wake.begin_turn();
        wake.notify();
        wake.notify();
        assert_eq!(count.load(Ordering::SeqCst), 0);
        assert!(wake.state.lock().unwrap().deferred);
    }

    #[test]
    fn end_turn_dispatches_single_deferred_wake() {
        let (wake, count) = wake_with_counter();
        let tasks: Tasks = Default::default();
        wake.begin_turn();
        wake.notify();
        wake.notify();
        wake.end_turn(&queue(&tasks), true);
        // Nothing is pushed into the queue being drained; one task is scheduled instead.
        assert_eq!(count.load(Ordering::SeqCst), 0);
        assert_eq!(tasks.lock().unwrap().len(), 1);
        run_all(&tasks);
        assert_eq!(count.load(Ordering::SeqCst), 1);

        // A turn without requests schedules nothing.
        wake.begin_turn();
        wake.end_turn(&queue(&tasks), true);
        assert!(tasks.lock().unwrap().is_empty());
    }

    #[test]
    fn failed_dispatch_falls_back_only_when_allowed() {
        let (wake, count) = wake_with_counter();
        let fail = |_: Box<dyn FnOnce() + Send>| false;
        wake.begin_turn();
        wake.notify();
        wake.end_turn(&fail, false);
        assert_eq!(count.load(Ordering::SeqCst), 0);

        wake.begin_turn();
        wake.notify();
        wake.end_turn(&fail, true);
        assert_eq!(count.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn notify_between_turns_is_coalesced() {
        let (wake, count) = wake_with_counter();
        wake.notify();
        wake.notify();
        assert_eq!(count.load(Ordering::SeqCst), 1);
        wake.begin_turn();
        wake.end_turn(&|_| true, true);
        wake.notify();
        assert_eq!(count.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn concurrent_notify_around_turn_end_is_never_lost() {
        let (wake, count) = wake_with_counter();
        let tasks: Tasks = Default::default();
        for iteration in 1..=2000 {
            wake.begin_turn();
            let notifier = {
                let wake = wake.clone();
                std::thread::spawn(move || wake.notify())
            };
            if iteration % 2 == 0 {
                std::thread::yield_now();
            }
            wake.end_turn(&queue(&tasks), true);
            notifier.join().unwrap();
            run_all(&tasks);
            // Whether the notify landed inside the turn (deferred + dispatched) or after it
            // (direct), exactly one wake must reach the Ability queue.
            assert_eq!(count.load(Ordering::SeqCst), iteration);
        }
    }
}
