#[derive(Debug, Default)]
pub(crate) struct WindowLifecycle {
    pub(crate) surface_available: bool,
    pub(crate) dropped_by_app: bool,
    pub(crate) closed: bool,
}

impl WindowLifecycle {
    pub(crate) fn presentable(&self, occluded: bool, privacy_pending: bool) -> bool {
        self.surface_available
            && !occluded
            && !privacy_pending
            && !self.closed
            && !self.dropped_by_app
    }

    pub(crate) fn take_redraw(
        &self,
        tick: bool,
        occluded: bool,
        privacy_pending: bool,
        pending: &mut bool,
    ) -> bool {
        tick && self.presentable(occluded, privacy_pending) && std::mem::take(pending)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn presentable_gates_on_surface_occlusion_privacy_and_close() {
        let mut lc = WindowLifecycle::default();
        assert!(!lc.presentable(false, false));

        lc.surface_available = true;
        assert!(lc.presentable(false, false));
        assert!(!lc.presentable(true, false));
        assert!(!lc.presentable(false, true));

        let mut pending = true;
        assert!(!lc.take_redraw(true, false, true, &mut pending));
        assert!(pending);
        assert!(lc.take_redraw(true, false, false, &mut pending));
        assert!(!pending);

        lc.dropped_by_app = true;
        assert!(!lc.presentable(false, false));
    }
}
