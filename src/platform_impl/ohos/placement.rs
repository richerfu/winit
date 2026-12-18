//! Winit uses coordinates relative to the parent content area for child roles.
//! The OHOS window manager always moves windows in display coordinates.
use crate::dpi::{PhysicalPosition, Position};

pub(crate) fn absolute(
    origin: PhysicalPosition<i32>,
    offset: PhysicalPosition<i32>,
) -> PhysicalPosition<i32> {
    PhysicalPosition::new(origin.x.saturating_add(offset.x), origin.y.saturating_add(offset.y))
}

pub(crate) fn relative(
    origin: PhysicalPosition<i32>,
    position: PhysicalPosition<i32>,
) -> PhysicalPosition<i32> {
    PhysicalPosition::new(position.x.saturating_sub(origin.x), position.y.saturating_sub(origin.y))
}

pub(crate) fn window_menu_anchor(
    position: Position,
    content_origin: PhysicalPosition<i32>,
    scale_factor: f64,
) -> (Option<f64>, Option<f64>) {
    let scale = if scale_factor.is_finite() && scale_factor > 0.0 { scale_factor } else { 1.0 };
    let surface_px = position.to_physical::<f64>(scale);
    let raw_x = (surface_px.x + f64::from(content_origin.x)) / scale;
    let raw_y = (surface_px.y + f64::from(content_origin.y)) / scale;
    if raw_x.is_finite() && raw_y.is_finite() {
        (Some(raw_x.max(0.0)), Some(raw_y.max(0.0)))
    } else {
        (None, None)
    }
}

pub(crate) fn merge_refresh_rates(
    supported: impl IntoIterator<Item = u32>,
    current: u32,
) -> Vec<u32> {
    let mut rates: Vec<u32> =
        supported.into_iter().chain(std::iter::once(current)).filter(|&rate| rate > 0).collect();
    rates.sort_unstable();
    rates.dedup();
    rates
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dpi::LogicalPosition;

    #[test]
    fn absolute_and_relative_round_trip_and_saturate() {
        let origin = PhysicalPosition::new(120, 48);
        let offset = PhysicalPosition::new(-20, 30);
        let abs = absolute(origin, offset);
        assert_eq!(abs, PhysicalPosition::new(100, 78));
        assert_eq!(relative(origin, abs), offset);
        assert_eq!(
            absolute(PhysicalPosition::new(i32::MAX, i32::MIN), PhysicalPosition::new(10, -10)),
            PhysicalPosition::new(i32::MAX, i32::MIN)
        );
    }

    #[test]
    fn window_menu_anchor_converts_surface_coordinates_to_window_vp() {
        let anchor = window_menu_anchor(
            Position::Physical(PhysicalPosition::new(100, 200)),
            PhysicalPosition::new(20, 40),
            2.0,
        );
        assert_eq!(anchor, (Some(60.0), Some(120.0)));

        let logical = window_menu_anchor(
            Position::Logical(LogicalPosition::new(50.0, 75.0)),
            PhysicalPosition::new(20, 40),
            2.0,
        );
        assert_eq!(logical, (Some(60.0), Some(95.0)));

        // Clamps negative values to 0 and falls back on non-finite coordinates.
        assert_eq!(
            window_menu_anchor(
                Position::Physical(PhysicalPosition::new(-50, -10)),
                PhysicalPosition::new(0, 0),
                0.0,
            ),
            (Some(0.0), Some(0.0))
        );
        assert_eq!(
            window_menu_anchor(
                Position::Logical(LogicalPosition::new(f64::NAN, 10.0)),
                PhysicalPosition::new(0, 0),
                2.0,
            ),
            (None, None)
        );
    }

    #[test]
    fn merge_refresh_rates_dedups_sorts_and_drops_zeros() {
        assert_eq!(merge_refresh_rates([120, 60, 0, 120], 90), vec![60, 90, 120]);
        assert_eq!(merge_refresh_rates([], 0), Vec::<u32>::new());
    }
}
