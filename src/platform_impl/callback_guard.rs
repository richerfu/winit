//! Panic containment for platform event callbacks that cross a foreign boundary.
//!
//! The OpenHarmony N-API callback runs Rust on the ArkUI thread; a panic that unwinds across the
//! boundary aborts the process. These helpers turn a panic into a logged event and keep the loop
//! running. They are platform-agnostic so the containment logic is unit-tested on the host build,
//! not only on the OpenHarmony target.

use std::sync::{Mutex, MutexGuard};

/// Lock a mutex, recovering the value when a panic in the event callback poisoned it.
///
/// [`run_callback_guarded`] reports the panic and the loop keeps running, so the state a panic
/// leaves behind stays in use: refusing to lock it would turn one bad callback into a dead
/// window.
pub(crate) fn lock_recovering<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Run one event callback turn, containing a panic instead of unwinding across the N-API
/// boundary on the OHOS UI thread.
///
/// Returns `false` when the callback panicked, after logging its payload: the event loop
/// discards that event and keeps delivering later ones. Returns `true` when the callback
/// returned normally.
pub(crate) fn run_callback_guarded<F: FnOnce()>(callback: F) -> bool {
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(callback)) {
        Ok(()) => true,
        Err(payload) => {
            let message = payload
                .downcast_ref::<&str>()
                .copied()
                .or_else(|| payload.downcast_ref::<String>().map(String::as_str))
                .unwrap_or("a non-string panic payload");
            tracing::warn!("OHOS event callback panicked: {message}");
            false
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_callback_panic_is_contained_and_later_callbacks_still_run() {
        let mut calls = 0;
        let contained = run_callback_guarded(|| {
            calls += 1;
            panic!("event callback exploded");
        });
        assert!(!contained, "a panicking callback is reported as contained");
        assert_eq!(calls, 1, "the callback ran before it panicked");

        let continued = run_callback_guarded(|| calls += 1);
        assert!(continued, "a later callback still runs after a contained panic");
        assert_eq!(calls, 2);
    }

    #[test]
    fn a_poisoned_lock_recovers_the_value() {
        let mutex = std::sync::Arc::new(Mutex::new(7));
        let poisoner = mutex.clone();
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _guard = poisoner.lock().unwrap();
            panic!("poison the lock");
        }));
        assert!(mutex.is_poisoned(), "the test poisoned the lock");
        assert_eq!(*lock_recovering(&mutex), 7, "a poisoned lock still yields its value");
    }

    #[test]
    fn a_non_string_payload_is_reported_without_panicking_the_guard() {
        // The payload is not a string: the guard must not panic while formatting it.
        let contained = run_callback_guarded(|| std::panic::panic_any(42_u32));
        assert!(!contained);
    }
}
