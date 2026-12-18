//! Pure device-event gating, gesture conversions, and numeric sanitizers.
use crate::dpi::PhysicalSize;
use crate::event::TouchPhase;
use crate::event_loop::DeviceEvents;

pub(crate) fn allows_device_events(allowed: DeviceEvents, focused: bool) -> bool {
    match allowed {
        DeviceEvents::Never => false,
        DeviceEvents::WhenFocused => focused,
        DeviceEvents::Always => true,
    }
}

pub(crate) fn axis_pinch_delta(
    active_scale: &mut Option<f64>,
    scale: f64,
    phase: TouchPhase,
) -> f64 {
    match phase {
        TouchPhase::Started => {
            *active_scale = Some(scale);
            scale - 1.0
        },
        TouchPhase::Moved => {
            let prev = active_scale.replace(scale).unwrap_or(1.0);
            scale - prev
        },
        TouchPhase::Ended => {
            let prev = active_scale.take().unwrap_or(1.0);
            scale - prev
        },
        TouchPhase::Cancelled => {
            *active_scale = None;
            0.0
        },
    }
}

pub(crate) fn rotation_delta_degrees(ohos_clockwise_degrees: f32) -> f32 {
    if ohos_clockwise_degrees == 0.0 {
        0.0
    } else {
        -ohos_clockwise_degrees
    }
}

pub(crate) fn sanitize_scale_factor(scale_factor: f64) -> f64 {
    if scale_factor.is_finite() && scale_factor > 0.0 {
        scale_factor
    } else {
        1.0
    }
}

pub(crate) fn normalized_force(force: f32) -> f64 {
    if force.is_finite() {
        force.clamp(0.0, 1.0) as f64
    } else {
        0.0
    }
}

pub(crate) fn physical_size(width: i32, height: i32) -> PhysicalSize<u32> {
    PhysicalSize::new(u32::try_from(width).unwrap_or(0), u32::try_from(height).unwrap_or(0))
}

pub(crate) fn nonzero_size_or(
    preferred: PhysicalSize<u32>,
    fallback: PhysicalSize<u32>,
) -> PhysicalSize<u32> {
    if preferred.width == 0 || preferred.height == 0 {
        fallback
    } else {
        preferred
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn device_events_gating_respects_policy_and_focus() {
        assert!(!allows_device_events(DeviceEvents::Never, false));
        assert!(!allows_device_events(DeviceEvents::Never, true));
        assert!(!allows_device_events(DeviceEvents::WhenFocused, false));
        assert!(allows_device_events(DeviceEvents::WhenFocused, true));
        assert!(allows_device_events(DeviceEvents::Always, false));
        assert!(allows_device_events(DeviceEvents::Always, true));
    }

    #[test]
    fn axis_pinch_delta_tracks_incremental_scale_and_resets() {
        let mut active = None;
        assert!((axis_pinch_delta(&mut active, 1.25, TouchPhase::Started) - 0.25).abs() < 1e-12);
        assert!((axis_pinch_delta(&mut active, 1.5, TouchPhase::Moved) - 0.25).abs() < 1e-12);
        assert!((axis_pinch_delta(&mut active, 1.4, TouchPhase::Ended) + 0.1).abs() < 1e-12);
        assert_eq!(active, None);

        assert!((axis_pinch_delta(&mut active, 1.1, TouchPhase::Started) - 0.1).abs() < 1e-12);
        assert_eq!(axis_pinch_delta(&mut active, 2.0, TouchPhase::Cancelled), 0.0);
        assert_eq!(active, None);
    }

    #[test]
    fn rotation_delta_negates_clockwise_and_avoids_negative_zero() {
        assert_eq!(rotation_delta_degrees(15.0), -15.0);
        assert_eq!(rotation_delta_degrees(-10.0), 10.0);
        let zero = rotation_delta_degrees(0.0);
        assert_eq!(zero, 0.0);
        assert!(!zero.is_sign_negative());
    }

    #[test]
    fn numeric_sanitizers_handle_invalid_values() {
        assert_eq!(physical_size(-1, 20), PhysicalSize::new(0, 20));
        assert_eq!(
            nonzero_size_or(PhysicalSize::new(0, 100), PhysicalSize::new(800, 600)),
            PhysicalSize::new(800, 600)
        );
        assert_eq!(
            nonzero_size_or(PhysicalSize::new(320, 240), PhysicalSize::new(800, 600)),
            PhysicalSize::new(320, 240)
        );
        assert_eq!(sanitize_scale_factor(0.0), 1.0);
        assert_eq!(sanitize_scale_factor(f64::NAN), 1.0);
        assert_eq!(sanitize_scale_factor(2.5), 2.5);
        assert_eq!(normalized_force(f32::NAN), 0.0);
        assert_eq!(normalized_force(-1.0), 0.0);
        assert_eq!(normalized_force(2.0), 1.0);
    }
}
