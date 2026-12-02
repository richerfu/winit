use std::{
    ffi::c_void,
    ptr::NonNull,
    sync::{
        atomic::{AtomicBool, AtomicU32, AtomicU8, Ordering},
        Arc, Mutex, OnceLock,
    },
    time::{Duration, Instant},
};

use ohos_native_window_binding::NativeWindow;
use ohos_qos_binding::{reset_thread_qos, set_thread_qos, QosLevel};
use ohos_vsync_binding::{OH_NativeVSync_ExpectedRateRange, Vsync};
use openharmony_ability::{FrameInputDelivery, OpenHarmonyApp};

use super::{
    frame_request::{FrameRequest, PendingFrame},
    main_wake::MainWake,
};

/// Grace period before dropping the elevated refresh-rate hint, presentation pacing, and UI-thread
/// QoS back to idle. Prevents LTPO 120 -> 60 Hz flickering across brief single-frame input gaps
/// during dragging while still returning cleanly to low-power idle once motion stops.
const BOOST_COOLDOWN: Duration = Duration::from_millis(150);

/// Maximum age of an unspent pre-armed VSync tick that can still be consumed immediately when
/// input arrives slightly after VSync fired (avoiding a wasted full VSync period during dragging
/// while preventing stale ticks after idle pauses from triggering unpaced redraws).
const UNSPENT_TICK_MAX_AGE: Duration = Duration::from_millis(4);

/// Minimum native window buffer-queue capacity required before enabling forward presentation
/// timestamp pacing (`SET_DESIRED_PRESENT_TIMESTAMP`), ensuring RenderService has enough free
/// buffers to hold a 1-frame jitter cushion without stalling `RequestBuffer`.
const MIN_PACING_BUFFER_QUEUE_SIZE: i32 = 3;

pub(crate) fn main_wake(app: &OpenHarmonyApp) -> Arc<MainWake> {
    static WAKE: OnceLock<Arc<MainWake>> = OnceLock::new();
    WAKE.get_or_init(|| {
        let wake = Arc::new(MainWake::default());
        let app = app.clone();
        wake.set_waker(move || app.create_waker().wake());
        wake
    })
    .clone()
}

pub(crate) struct FrameScheduler {
    window_id: i64,
    vsync: Mutex<Option<Vsync>>,
    native_window: Mutex<Option<NativeWindow>>,
    state: Arc<FrameRequest>,
    wake: Arc<MainWake>,
    synced_delivery: AtomicU8,
    /// Currently hinted expected frame rate (`0` = idle/default).
    hinted_rate: AtomicU32,
    /// Whether the main UI thread is currently elevated to `QosLevel::UserInteractive`.
    qos_boosted: AtomicBool,
    /// Whether the attached native surface has enough buffer-queue headroom for 1-frame pacing.
    pacing_supported: AtomicBool,
    /// Whether a non-zero desired presentation timestamp has been applied during the current burst.
    pacing_active: AtomicBool,
    /// Timestamp of the most recent `RedrawRequested`, for [`BOOST_COOLDOWN`].
    last_redraw: Mutex<Option<Instant>>,
}

const DELIVERY_UNSYNCED: u8 = 0;
const DELIVERY_ON_DEMAND: u8 = 1;
const DELIVERY_CONTINUOUS: u8 = 2;

impl std::fmt::Debug for FrameScheduler {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FrameScheduler").field("state", &self.state).finish_non_exhaustive()
    }
}

impl FrameScheduler {
    pub(crate) fn new(id: i64, wake: Arc<MainWake>) -> Self {
        let vsync = Vsync::try_new(format!("winit-ohos-{id}"));
        if vsync.is_none() {
            tracing::warn!("OHOS VSync unavailable for window {id}");
        }
        Self {
            window_id: id,
            vsync: Mutex::new(vsync),
            native_window: Mutex::new(None),
            state: Arc::new(FrameRequest::default()),
            wake,
            synced_delivery: AtomicU8::new(DELIVERY_UNSYNCED),
            hinted_rate: AtomicU32::new(0),
            qos_boosted: AtomicBool::new(false),
            pacing_supported: AtomicBool::new(false),
            pacing_active: AtomicBool::new(false),
            last_redraw: Mutex::new(None),
        }
    }

    /// Associates this scheduler with the live XComponent `OHNativeWindow` so VSync binds directly
    /// to the window's surface ID (`OH_NativeVSync_Create_ForAssociatedWindow`) and can pace
    /// presentation timestamps (`SET_DESIRED_PRESENT_TIMESTAMP`) on RenderService.
    pub(crate) fn attach_surface(&self, raw_window: Option<*mut c_void>) {
        self.clear_boost(|| 60);
        let retained = raw_window.and_then(NonNull::new).and_then(|ptr| {
            // SAFETY: `raw_window` comes from `OpenHarmonyApp::native_window_for` while the
            // surface is live; `retain_from_ptr` increments its native reference count and
            // `detach_surface` drops it on `SurfaceDestroy`.
            unsafe { NativeWindow::retain_from_ptr(ptr) }.ok()
        });

        let (surface_id, queue_size) = match &retained {
            Some(window) => (window.surface_id().ok(), window.buffer_queue_size().unwrap_or(0)),
            None => (None, 0),
        };
        *self.native_window.lock().unwrap() = retained;
        self.pacing_supported.store(queue_size >= MIN_PACING_BUFFER_QUEUE_SIZE, Ordering::Relaxed);

        if let Some(surface_id) = surface_id {
            let name = format!("winit-ohos-{}", self.window_id);
            if let Some(associated) = Vsync::try_new_for_associated_window(surface_id, &name) {
                *self.vsync.lock().unwrap() = Some(associated);
                self.hinted_rate.store(0, Ordering::Relaxed);
                self.pacing_active.store(false, Ordering::Relaxed);
                self.state.reset_pending();
            }
        }
    }

    /// Releases the retained `OHNativeWindow` reference on surface destruction.
    pub(crate) fn detach_surface(&self) {
        self.clear_boost(|| 60);
        self.pacing_supported.store(false, Ordering::Relaxed);
        *self.native_window.lock().unwrap() = None;
    }

    pub(crate) fn healthy(&self) -> bool {
        self.vsync.lock().unwrap().is_some() && !self.state.failed()
    }

    pub(crate) fn set_active(&self, active: bool) {
        self.state.set_active(active);
        if !active {
            self.clear_boost(|| 60);
        }
    }

    pub(crate) fn take_pending_for_redraw(&self, now: Instant) -> Option<PendingFrame> {
        self.state.take_pending_for_redraw(now, UNSPENT_TICK_MAX_AGE)
    }

    pub(crate) fn defer_pending(&self, now: Instant) {
        self.state.defer_pending(now, UNSPENT_TICK_MAX_AGE);
    }

    /// Prepares the frame before invoking `RedrawRequested`: elevates UI-thread QoS, hints peak
    /// LTPO refresh rate, applies a 1-frame RenderService presentation cushion when supported,
    /// and pre-arms the next VSync tick.
    pub(crate) fn begin_redraw(&self, vsync_timestamp_ns: i64, target_hz: impl FnOnce() -> u32) {
        *self.last_redraw.lock().unwrap() = Some(Instant::now());
        if !self.qos_boosted.swap(true, Ordering::Relaxed) {
            let _ = set_thread_qos(QosLevel::UserInteractive);
        }
        if self.hinted_rate.load(Ordering::Relaxed) == 0 {
            // On LTPO displays (1–120 Hz), `DisplayManager` reports the *current* idle refresh
            // rate (often 60 Hz) rather than the panel's peak capability. Request at least 120 Hz
            // when active so RenderService ramps LTPO up to its hardware maximum (60/90/120/144 Hz).
            let hz = target_hz().max(120);
            self.set_rate_hint(hz, hz);
        }
        if self.pacing_supported.load(Ordering::Relaxed) && vsync_timestamp_ns > 0 {
            let hinted_period_ns =
                1_000_000_000 / self.hinted_rate.load(Ordering::Relaxed).max(60) as i64;
            let actual_period_ns = self.vsync.lock().unwrap().as_ref().map_or(0, Vsync::period);
            let period_ns = if actual_period_ns > 0 {
                actual_period_ns.min(hinted_period_ns).clamp(4_000_000, 20_000_000)
            } else {
                hinted_period_ns
            };
            // Target 1.5 VSync periods ahead of the app VSync timestamp (centered between the 1*P
            // and 2*P RenderService latch ticks with ~4 ms margin on both sides) so every frame
            // lands deterministically in the 1-frame buffer-queue cushion (+8.3 ms at 120 Hz),
            // absorbing transient CPU/DVFS spikes without frame drops.
            let desired_ns = vsync_timestamp_ns.saturating_add(period_ns + period_ns / 2);
            if let Some(window) = self.native_window.lock().unwrap().as_ref() {
                if window.set_desired_present_timestamp(desired_ns).is_ok() {
                    self.pacing_active.store(true, Ordering::Relaxed);
                }
            }
        }
        // Pre-arm the next VSync immediately before `RedrawRequested` so frames that finish near
        // the 8.33 ms 120 Hz budget never miss the next VSync registration deadline.
        if self.healthy() {
            self.request_frame();
        }
    }

    /// Checks whether the post-redraw boost cooldown has expired.
    ///
    /// Returns `Some(deadline)` while still within [`BOOST_COOLDOWN`] so the event loop can wake
    /// once at `deadline` to restore idle power state, or `None` once idle (clearing presentation
    /// timestamp pacing, the rate hint, and thread QoS if needed).
    pub(crate) fn refresh_boost_cooldown(
        &self,
        now: Instant,
        max_hz: impl FnOnce() -> u32,
    ) -> Option<Instant> {
        if self.hinted_rate.load(Ordering::Relaxed) == 0
            && !self.qos_boosted.load(Ordering::Relaxed)
            && !self.pacing_active.load(Ordering::Relaxed)
        {
            return None;
        }
        if let Some(last) = *self.last_redraw.lock().unwrap() {
            let deadline = last + BOOST_COOLDOWN;
            if now < deadline {
                return Some(deadline);
            }
        }
        self.clear_boost(max_hz);
        None
    }

    fn clear_boost(&self, max_hz: impl FnOnce() -> u32) {
        *self.last_redraw.lock().unwrap() = None;
        if self.pacing_active.swap(false, Ordering::Relaxed) {
            if let Some(window) = self.native_window.lock().unwrap().as_ref() {
                let _ = window.set_desired_present_timestamp(0);
            }
        }
        if self.hinted_rate.load(Ordering::Relaxed) != 0 {
            self.set_rate_hint(0, max_hz().max(120));
        }
        if self.qos_boosted.swap(false, Ordering::Relaxed) {
            let _ = reset_thread_qos();
        }
    }

    fn set_rate_hint(&self, expected: u32, max_hz: u32) {
        let guard = self.vsync.lock().unwrap();
        let Some(vsync) = guard.as_ref() else {
            return;
        };
        if self.hinted_rate.swap(expected, Ordering::Relaxed) == expected {
            return;
        }
        let max_i32 = max_hz.clamp(60, 240) as i32;
        let expected_i32 = expected.min(max_i32 as u32) as i32;
        let min_i32 = if expected_i32 > 0 { 60.min(expected_i32) } else { 0 };
        let _ = vsync.set_expected_frame_rate_range(OH_NativeVSync_ExpectedRateRange {
            min: min_i32,
            max: max_i32,
            expected: expected_i32,
        });
    }

    pub(crate) fn request_frame(&self) {
        let guard = self.vsync.lock().unwrap();
        let Some(vsync) = guard.as_ref() else {
            return;
        };
        let Some(ticket) = self.state.request() else {
            return;
        };
        let state = self.state.clone();
        let wake = self.wake.clone();
        let result = vsync.request_frame_once(move |timestamp| {
            if state.complete(ticket, Instant::now(), timestamp) {
                wake.notify();
            }
        });
        drop(guard);
        if result != 0 {
            self.state.fail(ticket);
            tracing::warn!("OHOS VSync request failed: {result}");
            self.wake.notify();
        }
    }

    pub(crate) fn invalidate_delivery(&self) {
        self.synced_delivery.store(DELIVERY_UNSYNCED, Ordering::Release);
    }

    pub(crate) fn sync_delivery(&self, app: &OpenHarmonyApp, id: i64) {
        let (delivery, tag) = if self.healthy() {
            (FrameInputDelivery::OnDemand, DELIVERY_ON_DEMAND)
        } else {
            (FrameInputDelivery::Continuous, DELIVERY_CONTINUOUS)
        };
        if self.synced_delivery.load(Ordering::Acquire) == tag {
            return;
        }
        match app.set_frame_input_delivery_for(id, delivery) {
            Ok(()) => self.synced_delivery.store(tag, Ordering::Release),
            Err(error) => tracing::warn!("OHOS frame delivery for window {id}: {error}"),
        }
    }
}
