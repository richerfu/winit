//! Convert window-relative avoid areas to surface-relative edge insets.

/// Surface-relative safe-area insets in physical pixels.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash)]
pub struct SafeAreaInsets {
    pub top: u32,
    pub left: u32,
    pub bottom: u32,
    pub right: u32,
}

impl SafeAreaInsets {
    pub const fn new(top: u32, left: u32, bottom: u32, right: u32) -> Self {
        Self { top, left, bottom, right }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) struct RawAvoidArea {
    pub(crate) visible: bool,
    pub(crate) is_cutout: bool,
    pub(crate) is_keyboard: bool,
    pub(crate) top: (i32, i32, i32, i32),
    pub(crate) left: (i32, i32, i32, i32),
    pub(crate) bottom: (i32, i32, i32, i32),
    pub(crate) right: (i32, i32, i32, i32),
}

fn spans_overlap(start: i32, len: i32, other_start: i32, other_len: i32) -> bool {
    if len <= 0 || other_len <= 0 {
        return false;
    }
    let start = i64::from(start);
    let end = start + i64::from(len);
    let other_start = i64::from(other_start);
    let other_end = other_start + i64::from(other_len);
    other_end > start && other_start < end
}

fn near_inset(surface_start: i32, surface_len: i32, avoid_start: i32, avoid_len: i32) -> u32 {
    if surface_len <= 0 || avoid_len <= 0 {
        return 0;
    }
    let start = i64::from(surface_start);
    let len = i64::from(surface_len);
    let end = start + len;
    let avoid_start = i64::from(avoid_start);
    let avoid_end = avoid_start + i64::from(avoid_len);
    if avoid_end > start && avoid_start < end {
        (avoid_end - start).clamp(0, len) as u32
    } else {
        0
    }
}

fn far_inset(surface_start: i32, surface_len: i32, avoid_start: i32, avoid_len: i32) -> u32 {
    if surface_len <= 0 || avoid_len <= 0 {
        return 0;
    }
    let start = i64::from(surface_start);
    let len = i64::from(surface_len);
    let end = start + len;
    let avoid_start = i64::from(avoid_start);
    let avoid_end = avoid_start + i64::from(avoid_len);
    if avoid_end > start && avoid_start < end {
        (end - avoid_start).clamp(0, len) as u32
    } else {
        0
    }
}

pub(crate) fn compute_safe_area(
    content: (i32, i32, i32, i32),
    areas: impl IntoIterator<Item = RawAvoidArea>,
) -> SafeAreaInsets {
    let (content_left, content_top, content_width, content_height) = content;
    if content_width <= 0 || content_height <= 0 {
        return SafeAreaInsets::default();
    }

    let mut top = 0_u32;
    let mut left = 0_u32;
    let mut bottom = 0_u32;
    let mut right = 0_u32;

    for area in areas {
        if area.is_keyboard || (!area.visible && !area.is_cutout) {
            continue;
        }
        if spans_overlap(content_left, content_width, area.top.0, area.top.2) {
            top = top.max(near_inset(content_top, content_height, area.top.1, area.top.3));
        }
        if spans_overlap(content_top, content_height, area.left.1, area.left.3) {
            left = left.max(near_inset(content_left, content_width, area.left.0, area.left.2));
        }
        if spans_overlap(content_left, content_width, area.bottom.0, area.bottom.2) {
            bottom =
                bottom.max(far_inset(content_top, content_height, area.bottom.1, area.bottom.3));
        }
        if spans_overlap(content_top, content_height, area.right.1, area.right.3) {
            right = right.max(far_inset(content_left, content_width, area.right.0, area.right.2));
        }
    }

    let bottom = bottom.min((content_height as u32).saturating_sub(top));
    let right = right.min((content_width as u32).saturating_sub(left));
    SafeAreaInsets::new(top, left, bottom, right)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arkui_already_avoids_system_bars() {
        let system = RawAvoidArea {
            visible: true,
            top: (0, 0, 1260, 136),
            bottom: (0, 2662, 1260, 98),
            ..Default::default()
        };
        assert_eq!(compute_safe_area((0, 136, 1260, 2526), [system]), SafeAreaInsets::default());
    }

    #[test]
    fn edge_to_edge_and_partial_overlap() {
        let system = RawAvoidArea {
            visible: true,
            top: (0, 0, 1260, 136),
            bottom: (0, 2662, 1260, 98),
            ..Default::default()
        };
        assert_eq!(
            compute_safe_area((0, 0, 1260, 2760), [system]),
            SafeAreaInsets::new(136, 0, 98, 0)
        );
        assert_eq!(
            compute_safe_area((0, 100, 1260, 2600), [system]),
            SafeAreaInsets::new(36, 0, 38, 0)
        );
    }

    #[test]
    fn detached_cutouts_apply_even_when_not_visible_and_skip_non_overlapping() {
        // Detached camera punch-hole at (580, 24, 100, 80) reported with visible = false.
        let cutout = RawAvoidArea {
            visible: false,
            is_cutout: true,
            top: (580, 24, 100, 80),
            ..Default::default()
        };
        assert_eq!(
            compute_safe_area((0, 0, 1260, 2760), [cutout]),
            SafeAreaInsets::new(104, 0, 0, 0)
        );
        // Sub-window placed to the left of the cutout does not overlap horizontally.
        assert_eq!(compute_safe_area((0, 0, 500, 2760), [cutout]), SafeAreaInsets::default());

        // Hidden non-cutout system bar is ignored.
        let hidden_system = RawAvoidArea {
            visible: false,
            is_cutout: false,
            top: (0, 0, 1260, 136),
            ..Default::default()
        };
        assert_eq!(
            compute_safe_area((0, 0, 1260, 2760), [hidden_system]),
            SafeAreaInsets::default()
        );
    }

    #[test]
    fn keyboard_excluded_and_opposing_edges_clamped() {
        let keyboard = RawAvoidArea {
            visible: true,
            is_keyboard: true,
            bottom: (0, 1800, 1260, 960),
            ..Default::default()
        };
        assert_eq!(compute_safe_area((0, 0, 1260, 2760), [keyboard]), SafeAreaInsets::default());

        let overlapping = RawAvoidArea {
            visible: true,
            top: (0, 0, 100, 80),
            bottom: (0, 50, 100, 50),
            left: (0, 0, 70, 100),
            right: (40, 0, 60, 100),
            ..Default::default()
        };
        assert_eq!(
            compute_safe_area((0, 0, 100, 100), [overlapping]),
            SafeAreaInsets::new(80, 70, 20, 30)
        );
        assert_eq!(compute_safe_area((0, 0, 0, 100), [overlapping]), SafeAreaInsets::default());
    }
}
