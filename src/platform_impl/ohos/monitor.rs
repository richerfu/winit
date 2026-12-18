//! Cache owned display snapshots for monitor queries and frame pacing.
use std::collections::VecDeque;
use std::fmt;
use std::sync::Mutex;
use std::time::Instant;

use crate::dpi::{PhysicalPosition, PhysicalSize};

#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct MonitorHandle {
    id: u32,
    name: String,
    position: PhysicalPosition<i32>,
    size: PhysicalSize<u32>,
    scale_milli: u32,
    rate: u32,
}

impl fmt::Debug for MonitorHandle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MonitorHandle")
            .field("id", &self.id)
            .field("name", &self.name)
            .field("position", &self.position)
            .field("size", &self.size)
            .field("scale", &self.scale_factor())
            .field("rate", &self.rate)
            .finish()
    }
}

impl MonitorHandle {
    pub(crate) fn native_id(&self) -> u64 {
        u64::from(self.id)
    }

    pub fn name(&self) -> Option<String> {
        Some(self.name.clone())
    }

    pub fn size(&self) -> PhysicalSize<u32> {
        self.size
    }

    pub fn position(&self) -> PhysicalPosition<i32> {
        self.position
    }

    pub fn scale_factor(&self) -> f64 {
        f64::from(self.scale_milli) / 1000.0
    }

    pub fn refresh_rate_millihertz(&self) -> Option<u32> {
        Some(self.rate.saturating_mul(1000))
    }

    pub fn video_modes(&self) -> std::vec::IntoIter<VideoModeHandle> {
        let rates = super::placement::merge_refresh_rates(
            openharmony_ability::display_supported_refresh_rates(self.id),
            self.rate,
        );
        if rates.is_empty() {
            return vec![VideoModeHandle {
                size: self.size,
                bit_depth: 32,
                refresh_rate_millihertz: self.rate.saturating_mul(1000),
                monitor: self.clone(),
            }]
            .into_iter();
        }
        rates
            .into_iter()
            .map(|rate| VideoModeHandle {
                size: self.size,
                bit_depth: 32,
                refresh_rate_millihertz: rate.saturating_mul(1000),
                monitor: self.clone(),
            })
            .collect::<Vec<_>>()
            .into_iter()
    }
}

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub struct VideoModeHandle {
    size: PhysicalSize<u32>,
    bit_depth: u16,
    refresh_rate_millihertz: u32,
    monitor: MonitorHandle,
}

impl VideoModeHandle {
    pub fn size(&self) -> PhysicalSize<u32> {
        self.size
    }

    pub fn bit_depth(&self) -> u16 {
        self.bit_depth
    }

    pub fn refresh_rate_millihertz(&self) -> u32 {
        self.refresh_rate_millihertz
    }

    pub fn monitor(&self) -> MonitorHandle {
        self.monitor.clone()
    }
}

struct Displays {
    captured: Instant,
    primary: u64,
    monitors: VecDeque<MonitorHandle>,
}

static CACHE: Mutex<Option<Displays>> = Mutex::new(None);

pub(crate) fn invalidate() {
    *CACHE.lock().unwrap() = None;
}

fn cached<T>(read: impl FnOnce(&Displays) -> T) -> T {
    let mut cache = CACHE.lock().unwrap();
    if cache.as_ref().is_some_and(|c| c.captured.elapsed().as_secs() >= 5) {
        *cache = None;
    }
    read(cache.get_or_insert_with(|| {
        use ohos_display_binding as display;
        let primary = display::primary_display()
            .map(|d| u64::from(d.id))
            .or_else(|_| display::default_display_id())
            .unwrap_or_default();
        let monitors = display::all_displays()
            .unwrap_or_default()
            .into_iter()
            .filter(|d| d.is_alive)
            .map(|d| {
                let scale = if d.density_pixels.is_finite() && d.density_pixels > 0.0 {
                    f64::from(d.density_pixels)
                } else {
                    1.0
                };
                let position = display::display_position(d.id.into())
                    .ok()
                    .map(|(x, y)| PhysicalPosition::new(x, y))
                    .unwrap_or_else(|| PhysicalPosition::new(0, 0));
                MonitorHandle {
                    id: d.id,
                    name: d.name,
                    position,
                    size: PhysicalSize::new(d.width.max(0) as u32, d.height.max(0) as u32),
                    scale_milli: ((scale * 1000.0).round() as u32).max(1),
                    rate: d.refresh_rate,
                }
            })
            .collect();
        Displays { captured: Instant::now(), primary, monitors }
    }))
}

impl Displays {
    fn find(&self, id: Option<u64>) -> Option<&MonitorHandle> {
        let by_id = |id| self.monitors.iter().find(|m| m.native_id() == id);
        id.and_then(by_id).or_else(|| by_id(self.primary)).or_else(|| self.monitors.front())
    }
}

pub(crate) fn all() -> VecDeque<MonitorHandle> {
    cached(|displays| displays.monitors.clone())
}

pub(crate) fn primary() -> Option<MonitorHandle> {
    current(None)
}

pub(crate) fn current(display: Option<u64>) -> Option<MonitorHandle> {
    cached(|displays| displays.find(display).cloned())
}

/// Returns the cached refresh rate in Hz for `display_id` (falling back to the primary display,
/// or 60 Hz if unknown), without cloning monitor metadata.
pub(crate) fn refresh_rate_hz(display_id: Option<u64>) -> u32 {
    cached(|displays| {
        displays.find(display_id).map_or(60, |m| if m.rate == 0 { 60 } else { m.rate })
    })
}

pub(crate) fn has_multiple() -> bool {
    cached(|displays| displays.monitors.len() > 1)
}
