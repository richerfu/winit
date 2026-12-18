//! A request ticket and its frame time share one lock across render sessions.
use std::sync::Mutex;
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct FrameTicket(u64);

#[derive(Debug, Clone, Copy)]
pub(crate) struct PendingFrame {
    pub(crate) received_at: Instant,
    pub(crate) vsync_timestamp_ns: i64,
}

#[derive(Debug, Clone, Copy)]
struct PendingTick {
    frame: PendingFrame,
    /// `true` once a `UserEvent` turn observed this tick with no redraw pending; an unspent tick
    /// stays usable briefly for late-arriving input within the same VSync slot, then expires.
    unspent: bool,
}

#[derive(Debug, Default)]
struct State {
    generation: u64,
    active: bool,
    requested: Option<FrameTicket>,
    pending: Option<PendingTick>,
    failed: bool,
}

#[derive(Debug, Default)]
pub(crate) struct FrameRequest {
    state: Mutex<State>,
}

impl FrameRequest {
    pub(crate) fn set_active(&self, active: bool) {
        let mut state = self.state.lock().unwrap();
        if state.active == active {
            return;
        }
        state.active = active;
        if !active {
            state.generation = state.generation.wrapping_add(1);
            state.requested = None;
            state.pending = None;
        }
    }

    pub(crate) fn reset_pending(&self) {
        let mut state = self.state.lock().unwrap();
        state.generation = state.generation.wrapping_add(1);
        state.requested = None;
        state.pending = None;
        state.failed = false;
    }

    pub(crate) fn request(&self) -> Option<FrameTicket> {
        let mut state = self.state.lock().unwrap();
        if !state.active || state.requested.is_some() || state.failed {
            return None;
        }
        state.generation = state.generation.wrapping_add(1);
        let ticket = FrameTicket(state.generation);
        state.requested = Some(ticket);
        Some(ticket)
    }

    pub(crate) fn complete(
        &self,
        ticket: FrameTicket,
        frame_time: Instant,
        vsync_timestamp_ns: i64,
    ) -> bool {
        let mut state = self.state.lock().unwrap();
        if !state.active || state.requested != Some(ticket) {
            return false;
        }
        state.requested = None;
        // Replace queued ticks instead of replaying missed animation frames.
        // Timestamp and ticket validation must be published together: a late
        // callback from a hidden/destroyed surface cannot overwrite a new tick.
        let (received_at, ts) = match state.pending {
            Some(old) if old.frame.received_at > frame_time => {
                (old.frame.received_at, old.frame.vsync_timestamp_ns)
            },
            _ => (frame_time, vsync_timestamp_ns),
        };
        state.pending = Some(PendingTick {
            frame: PendingFrame { received_at, vsync_timestamp_ns: ts },
            unspent: false,
        });
        true
    }

    pub(crate) fn fail(&self, ticket: FrameTicket) {
        let mut state = self.state.lock().unwrap();
        if state.requested == Some(ticket) {
            state.requested = None;
            state.failed = true;
        }
    }

    pub(crate) fn failed(&self) -> bool {
        self.state.lock().unwrap().failed
    }

    /// Marks any pending tick as unspent when a VSync wake arrived with no redraw requested yet,
    /// discarding it immediately if it has already aged past `max_age`.
    pub(crate) fn defer_pending(&self, now: Instant, max_age: Duration) {
        let mut state = self.state.lock().unwrap();
        if let Some(tick) = &mut state.pending {
            if now.saturating_duration_since(tick.frame.received_at) <= max_age {
                tick.unspent = true;
            } else {
                state.pending = None;
            }
        }
    }

    /// Consumes a pending VSync tick when a redraw is actually needed.
    ///
    /// A fresh tick (not yet observed by an idle `UserEvent` turn) is always accepted so a slow
    /// previous frame never drops the following frame's wake. An already-deferred `unspent` tick
    /// is accepted only while it is within `max_age` of `now`, avoiding stale draws after idle.
    pub(crate) fn take_pending_for_redraw(
        &self,
        now: Instant,
        max_age: Duration,
    ) -> Option<PendingFrame> {
        let mut state = self.state.lock().unwrap();
        let tick = state.pending.take()?;
        if !tick.unspent || now.saturating_duration_since(tick.frame.received_at) <= max_age {
            Some(tick.frame)
        } else {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fresh_tick_survives_overrun_while_deferred_unspent_tick_expires() {
        let req = FrameRequest::default();
        req.set_active(true);

        let t0 = Instant::now();
        let ticket = req.request().unwrap();
        assert!(req.complete(ticket, t0, 123_456));
        // Fresh (non-deferred) tick is accepted even past max_age (e.g. after a slow frame).
        let frame = req
            .take_pending_for_redraw(t0 + Duration::from_millis(12), Duration::from_millis(4))
            .unwrap();
        assert_eq!(frame.vsync_timestamp_ns, 123_456);

        // Deferred unspent tick is accepted while fresh, allowing late touch input to draw
        // immediately in the current VSync slot.
        let ticket = req.request().unwrap();
        assert!(req.complete(ticket, t0, 234_567));
        req.defer_pending(t0 + Duration::from_millis(1), Duration::from_millis(4));
        let frame = req
            .take_pending_for_redraw(t0 + Duration::from_millis(3), Duration::from_millis(4))
            .unwrap();
        assert_eq!(frame.vsync_timestamp_ns, 234_567);

        // Deferred unspent tick expires once older than max_age (idle pause).
        let ticket = req.request().unwrap();
        assert!(req.complete(ticket, t0, 345_678));
        req.defer_pending(t0 + Duration::from_millis(1), Duration::from_millis(4));
        assert!(req
            .take_pending_for_redraw(t0 + Duration::from_millis(10), Duration::from_millis(4))
            .is_none());
    }

    #[test]
    fn reset_pending_invalidates_inflight_ticket() {
        let req = FrameRequest::default();
        req.set_active(true);
        let ticket = req.request().unwrap();
        req.reset_pending();
        assert!(!req.complete(ticket, Instant::now(), 999));
        assert!(req.take_pending_for_redraw(Instant::now(), Duration::from_millis(4)).is_none());
    }
}
