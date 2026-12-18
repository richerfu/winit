use std::time::{Duration, Instant};

pub(crate) const SETTLE: Duration = Duration::from_millis(200);

#[derive(Debug, Default)]
pub(crate) struct ResizeSettle {
    until: Option<Instant>,
}

impl ResizeSettle {
    pub(crate) fn extend(&mut self, now: Instant) {
        let until = now + SETTLE;
        self.until = Some(self.until.map_or(until, |old| old.max(until)));
    }

    pub(crate) fn active(&mut self, now: Instant) -> bool {
        if self.until.is_some_and(|until| now < until) {
            return true;
        }
        self.until = None;
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settle_extends_monotonically_and_expires() {
        let mut settle = ResizeSettle::default();
        let t0 = Instant::now();
        assert!(!settle.active(t0));

        settle.extend(t0);
        assert!(settle.active(t0 + Duration::from_millis(100)));

        // Extending from an earlier timestamp must not shorten the active deadline.
        settle.extend(t0 + Duration::from_millis(150));
        settle.extend(t0 + Duration::from_millis(50));
        assert!(settle.active(t0 + SETTLE + Duration::from_millis(100)));
        assert!(!settle.active(t0 + SETTLE + Duration::from_millis(150)));
        assert!(!settle.active(t0));
    }
}
