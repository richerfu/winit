use crate::window::Theme;

/// Controls which initial geometry attributes `Window::configure` may apply.
///
/// The root Ability window (`GLOBAL_WINDOW`) is already sized and positioned by
/// HarmonyOS before Rust claims it; replaying desktop `inner_size` or `position`
/// causes a post-load resize/move snap. Non-root windows already receive their
/// initial `position` via `create_os_window`, while `inner_size` may still be
/// adjusted after creation to account for window decorations.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct InitialGeometryPolicy {
    pub(crate) apply_inner_size: bool,
    pub(crate) apply_position: bool,
}

impl InitialGeometryPolicy {
    pub(crate) fn for_window(is_root: bool, has_inner_size: bool, has_position: bool) -> Self {
        let _ = has_position;
        Self { apply_inner_size: !is_root && has_inner_size, apply_position: false }
    }
}

/// Deduplicates `AppControlPlugin.setColorMode` IPC calls against the active OS
/// color mode and any app-level override already requested or in flight.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ThemeSync {
    os_theme: Option<Theme>,
    override_mode: Option<Theme>,
    pending: Option<Option<Theme>>,
    generation: u64,
    /// Set once any explicit (`Some`) theme has been requested. The app may have
    /// applied a color-mode override before the window existed (e.g. in ArkTS
    /// `onCreate`), so after an explicit request `override_mode == None` no
    /// longer proves that System is active; cleared once a request is confirmed.
    explicit_requested: bool,
}

impl ThemeSync {
    pub(crate) fn new(os_theme: Option<Theme>) -> Self {
        Self {
            os_theme,
            override_mode: None,
            pending: None,
            generation: 0,
            explicit_requested: false,
        }
    }

    pub(crate) fn sync_os_theme(&mut self, os_theme: Option<Theme>) {
        self.os_theme = os_theme;
    }

    pub(crate) fn begin(&mut self, target: Option<Theme>) -> Option<u64> {
        if target.is_some() {
            self.explicit_requested = true;
        }
        let redundant = match self.pending {
            Some(pending) => pending == target,
            None => match target {
                None => self.override_mode.is_none() && !self.explicit_requested,
                Some(theme) => {
                    self.override_mode == Some(theme)
                        || (self.override_mode.is_none() && self.os_theme == Some(theme))
                },
            },
        };
        if redundant {
            return None;
        }
        self.generation = self.generation.wrapping_add(1);
        self.pending = Some(target);
        Some(self.generation)
    }

    pub(crate) fn finish_ok(&mut self, generation: u64, target: Option<Theme>) {
        if self.generation == generation {
            self.override_mode = target;
            self.pending = None;
            // The confirmed request makes `override_mode` authoritative again.
            self.explicit_requested = false;
        }
    }

    pub(crate) fn finish_err(&mut self, generation: u64) {
        if self.generation == generation {
            self.pending = None;
        }
    }
}

/// Deduplicates `WindowPlugin.setWindowTitle` IPC calls per window.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(crate) struct TitleSync {
    applied: Option<String>,
    pending: Option<String>,
    generation: u64,
}

impl TitleSync {
    pub(crate) fn begin(&mut self, title: &str) -> Option<u64> {
        let redundant = match self.pending.as_deref() {
            Some(pending) => pending == title,
            None => self.applied.as_deref() == Some(title),
        };
        if redundant {
            return None;
        }
        self.generation = self.generation.wrapping_add(1);
        self.pending = Some(title.to_owned());
        Some(self.generation)
    }

    pub(crate) fn finish_ok(&mut self, generation: u64, title: String) {
        if self.generation == generation {
            self.applied = Some(title);
            self.pending = None;
        }
    }

    pub(crate) fn finish_err(&mut self, generation: u64) {
        if self.generation == generation {
            self.pending = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn root_window_skips_initial_size_and_position_while_subwindow_keeps_size() {
        let root_both = InitialGeometryPolicy::for_window(true, true, true);
        assert!(!root_both.apply_inner_size && !root_both.apply_position);
        let root_size = InitialGeometryPolicy::for_window(true, true, false);
        assert!(!root_size.apply_inner_size && !root_size.apply_position);
        let child_both = InitialGeometryPolicy::for_window(false, true, true);
        assert!(child_both.apply_inner_size && !child_both.apply_position);
        let child_pos = InitialGeometryPolicy::for_window(false, false, true);
        assert!(!child_pos.apply_inner_size && !child_pos.apply_position);
    }

    #[test]
    fn theme_sync_skips_matching_os_mode_and_system_default() {
        let mut sync = ThemeSync::new(Some(Theme::Light));
        assert_eq!(sync.begin(None), None);
        assert_eq!(sync.begin(Some(Theme::Light)), None);

        let gen1 = sync.begin(Some(Theme::Dark)).expect("light -> dark must emit");
        assert_eq!(sync.begin(Some(Theme::Dark)), None);
        sync.finish_ok(gen1, Some(Theme::Dark));
        assert_eq!(sync.begin(Some(Theme::Dark)), None);

        // External config update confirms Dark; switching back to System must emit.
        sync.sync_os_theme(Some(Theme::Dark));
        assert_eq!(sync.begin(Some(Theme::Dark)), None);
        let gen2 = sync.begin(None).expect("clearing override must emit");
        sync.finish_ok(gen2, None);
        assert_eq!(sync.begin(None), None);
        assert_eq!(sync.begin(Some(Theme::Dark)), None);
    }

    #[test]
    fn theme_sync_tracks_external_updates_and_retries_after_errors() {
        let mut sync = ThemeSync::new(Some(Theme::Light));
        sync.sync_os_theme(Some(Theme::Dark));
        assert_eq!(sync.begin(Some(Theme::Dark)), None);

        let gen1 = sync.begin(Some(Theme::Light)).expect("dark -> light must emit");
        sync.finish_err(gen1);
        let gen2 = sync.begin(Some(Theme::Light)).expect("failed request must retry");
        // Supersede while gen2 is still in flight; stale completion must be ignored.
        let gen3 = sync.begin(Some(Theme::Dark)).expect("new target while pending must emit");
        sync.finish_ok(gen2, Some(Theme::Light));
        assert_eq!(sync.begin(Some(Theme::Dark)), None);
        sync.finish_err(gen2);
        sync.finish_ok(gen3, Some(Theme::Dark));
        assert_eq!(sync.begin(Some(Theme::Dark)), None);
        assert!(sync.begin(None).is_some());
    }

    #[test]
    fn theme_sync_forwards_system_after_skipped_explicit_request() {
        // The app may have set an override before the window existed, so even a
        // skipped explicit request means a later System request must be sent.
        let mut sync = ThemeSync::new(Some(Theme::Dark));
        assert_eq!(sync.begin(Some(Theme::Dark)), None);
        assert!(sync.begin(None).is_some());
    }

    #[test]
    fn theme_sync_skips_startup_system_request_without_explicit_request() {
        let mut sync = ThemeSync::new(Some(Theme::Light));
        assert_eq!(sync.begin(None), None);
    }

    #[test]
    fn title_sync_deduplicates_pending_and_applied_titles() {
        let mut sync = TitleSync::default();
        let gen1 = sync.begin("Dimrune").expect("initial title must emit");
        assert_eq!(sync.begin("Dimrune"), None);
        sync.finish_ok(gen1, "Dimrune".to_owned());
        assert_eq!(sync.begin("Dimrune"), None);

        let gen2 = sync.begin("Dimrune *").expect("changed title must emit");
        sync.finish_err(gen2);
        let gen3 = sync.begin("Dimrune *").expect("failed title must retry");
        let gen4 = sync.begin("Dimrune").expect("reverting while pending must emit");
        sync.finish_ok(gen3, "Dimrune *".to_owned());
        assert_eq!(sync.begin("Dimrune"), None);
        sync.finish_ok(gen4, "Dimrune".to_owned());
        assert_eq!(sync.begin("Dimrune"), None);
    }
}
