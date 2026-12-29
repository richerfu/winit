#![cfg(target_env = "ohos")]

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, VecDeque};
use std::fmt::{self, Display, Formatter};
use std::hash::Hash;
use std::marker::PhantomData;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use dpi::{PhysicalPosition, PhysicalSize, Position, Size};
use openharmony_ability::arkui::arkui_input_binding::{
    UIInputAction, UIInputEvent, UIInputSourceType, UIInputToolType,
};
use openharmony_ability::ime::{
    Action as ImeAction, Direction as ImeDirection, EnterKey, InputType, KeyboardStatus,
};
use openharmony_ability::xcomponent::{
    Action, EventSource, KeyCode as Keycode, MouseAction as OhosMouseAction,
    MouseButton as OhosMouseButton, TouchEvent, TouchPointData, TouchPointTool,
};
use openharmony_ability::{
    ArkUiInputEvent, AvoidAreaType, ColorMode, Configuration, Event as MainEvent, GestureEvent,
    GesturePhase as OhosGesturePhase, ImeEvent, InputEvent, KeyboardEventData,
    KeyboardInputDelivery, MouseInputData, OpenHarmonyApp, Rect, TouchInputData,
    XComponentInputEvent,
};
use smol_str::SmolStr;
use tracing::{trace, warn};

use crate::cursor::{Cursor, CustomCursor, CustomCursorSource};
use crate::error::{self, EventLoopError};
use crate::event::{
    self, DeviceEvent, ElementState, Force, Ime, InnerSizeWriter, KeyEvent, Modifiers, MouseButton,
    MouseScrollDelta, RawKeyEvent, StartCause, Touch, TouchPhase,
};
use crate::event_loop::{self, ControlFlow, DeviceEvents};
use crate::keyboard::{Key, ModifiersKeys, ModifiersState};
use crate::platform::pump_events::PumpStatus;
use crate::platform_impl::Fullscreen;
use crate::window::{
    self, CursorGrabMode, ImePurpose, ResizeDirection, Theme, WindowAttributes, WindowButtons,
    WindowLevel,
};

mod control_flow;
mod cursor;
pub mod drag_drop;
pub mod events;
mod features;
pub mod file_access;
mod frame;
mod frame_request;
mod geometry;
mod keycodes;
mod main_wake;
mod monitor;
mod placement;
pub mod plugins;
mod pointer;
mod resize_settle;
mod safe_area;
mod stylus;
pub mod task;
mod timer;
mod window_lifecycle;
mod window_policy;
mod window_status;

pub(crate) use crate::cursor::{
    OnlyCursorImage as PlatformCustomCursor, OnlyCursorImageSource as PlatformCustomCursorSource,
};
pub(crate) use crate::icon::RgbaIcon as PlatformIcon;
pub use features::{api_capabilities, ApiCapabilities, MIN_API};
pub use monitor::{MonitorHandle, VideoModeHandle};
pub use safe_area::SafeAreaInsets;

use placement::window_menu_anchor;
use pointer::{
    allows_device_events, axis_pinch_delta, nonzero_size_or, normalized_force, physical_size,
    rotation_delta_degrees, sanitize_scale_factor,
};

/// Edits absent from winit's cross-platform IME event vocabulary.
#[derive(Debug, Clone)]
pub enum ImeEdit {
    Selection { start: usize, end: usize },
    DeleteSurrounding { before: usize, after: usize },
}

#[derive(Debug, Clone, Eq, PartialEq, Hash)]
pub struct KeyEventExtra {
    pub text_with_all_modifiers: Option<SmolStr>,
    pub key_without_modifiers: Key,
}

#[derive(Default, Clone, Debug)]
pub struct OsError(Option<String>);

impl OsError {
    pub(crate) fn from_msg(msg: impl Into<String>) -> Self {
        Self(Some(msg.into()))
    }
}

impl Display for OsError {
    fn fmt(&self, fmt: &mut Formatter<'_>) -> Result<(), fmt::Error> {
        match &self.0 {
            Some(msg) => write!(fmt, "OpenHarmony OS Error: {msg}"),
            None => write!(fmt, "OpenHarmony OS Error"),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct WindowId(pub(crate) u64);

impl WindowId {
    pub const fn dummy() -> Self {
        WindowId(u64::MAX)
    }

    pub(crate) const fn from_raw(id: usize) -> Self {
        WindowId(id as u64)
    }

    pub(crate) const fn into_raw(self) -> usize {
        self.0 as usize
    }
}

impl From<WindowId> for u64 {
    fn from(id: WindowId) -> Self {
        id.0
    }
}

impl From<u64> for WindowId {
    fn from(id: u64) -> Self {
        Self(id)
    }
}

#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct DeviceId(pub(crate) i32);

impl DeviceId {
    pub const fn dummy() -> Self {
        DeviceId(0)
    }

    pub(crate) fn from_raw(id: i64) -> Self {
        Self(id as i32)
    }
}

const GLOBAL_WINDOW: WindowId = WindowId::from_raw(0);
static EVENT_LOOP_CREATED: AtomicBool = AtomicBool::new(false);

#[derive(Debug, Clone, Copy)]
struct ActiveFinger {
    device_id: DeviceId,
    location: PhysicalPosition<f64>,
}

/// Pointer contacts cleared without their native release (focus loss, surface destruction).
#[derive(Debug, Default)]
struct ReleasedPointers {
    fingers: Vec<(i32, ActiveFinger)>,
    mouse_buttons: Vec<OhosMouseButton>,
    mouse_device_id: Option<DeviceId>,
}

impl ReleasedPointers {
    fn take_from(input: &mut InputState) -> Self {
        let mut fingers: Vec<_> = input.pressed_fingers.drain().collect();
        fingers.sort_by_key(|(id, _)| *id);
        Self {
            fingers,
            mouse_buttons: std::mem::take(&mut input.pressed_mouse_buttons),
            mouse_device_id: input.mouse_device_id,
        }
    }
}

#[derive(Debug)]
struct InputState {
    /// Active touch contacts with their last reported location, so they can be cancelled.
    pressed_fingers: HashMap<i32, ActiveFinger>,
    mouse_inside: bool,
    mouse_device_id: Option<DeviceId>,
    last_mouse_position: Option<PhysicalPosition<f64>>,
    pressed_mouse_buttons: Vec<OhosMouseButton>,
    axis_pinch_scale: Option<f64>,
    modifiers: ModifiersState,
    modifier_keys: ModifiersKeys,
    caps_lock: bool,
    num_lock: bool,
    pressed_keys: Vec<Keycode>,
    delivered_keys: Vec<(Keycode, Key)>,
}

impl Default for InputState {
    fn default() -> Self {
        Self {
            pressed_fingers: HashMap::new(),
            mouse_inside: false,
            mouse_device_id: None,
            last_mouse_position: None,
            pressed_mouse_buttons: Vec::new(),
            axis_pinch_scale: None,
            modifiers: ModifiersState::empty(),
            modifier_keys: ModifiersKeys::empty(),
            caps_lock: false,
            num_lock: true,
            pressed_keys: Vec::new(),
            delivered_keys: Vec::new(),
        }
    }
}

#[derive(Debug)]
struct SharedWindowState {
    commands: task::CommandQueue,
    inner: Mutex<WindowState>,
    frame: frame::FrameScheduler,
    geometry: geometry::Geometry<GeometryTarget>,
}

#[derive(Debug, Clone, Copy)]
struct GeometryTarget {
    position: PhysicalPosition<i32>,
    size: Option<PhysicalSize<u32>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum CursorKey {
    Icon(i32),
    Custom(CustomCursor),
}

#[derive(Debug, Clone, Copy)]
struct WindowDrag {
    direction: Option<ResizeDirection>,
    pointer: PhysicalPosition<f64>,
    position: PhysicalPosition<i32>,
    size: PhysicalSize<u32>,
    moved: bool,
}

type DeferredTask = std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>>;

struct WindowState {
    parent: Option<std::sync::Weak<SharedWindowState>>,
    lifecycle: window_lifecycle::WindowLifecycle,
    close_requested: bool,
    cursor_key: Option<CursorKey>,
    cursor_pending: Option<CursorKey>,
    cursor_generation: u64,
    surface_size: PhysicalSize<u32>,
    pending_surface_size: Option<PhysicalSize<u32>>,
    surface_position: PhysicalPosition<i32>,
    outer_size: PhysicalSize<u32>,
    position: PhysicalPosition<i32>,
    scale_factor: f64,
    focused: bool,
    focus_emitted: bool,
    visible: bool,
    shown: bool,
    independent: bool,
    privacy_pending: bool,
    deferred_tasks: Option<Vec<DeferredTask>>,
    deferred_dropped: bool,
    deferred_minimized: bool,
    host_materialized: bool,
    theme: Option<Theme>,
    theme_sync: window_policy::ThemeSync,
    ime_allowed: bool,
    ime_reattach_needed: bool,
    ime_purpose: ImePurpose,
    ime_cursor_area: Option<(Position, Size)>,
    ime_surrounding_text: Option<(String, usize, usize)>,
    ime_preedit_active: bool,
    pending_enter: Option<(DeviceId, Keycode)>,
    pending_ime_events: VecDeque<event::WindowEvent>,
    title: String,
    title_sync: window_policy::TitleSync,
    resizable: bool,
    decorations: bool,
    enabled_buttons: WindowButtons,
    minimized: bool,
    maximized: bool,
    fullscreen: Option<Fullscreen>,
    background_color: Option<u32>,
    min_size: Option<PhysicalSize<u32>>,
    max_size: Option<PhysicalSize<u32>>,
    real_window_id: Option<i32>,
    /// Cursor grab requested by the application (`Some(confined)`), re-applied on focus gain.
    #[cfg(feature = "api-23")]
    cursor_grab: Option<bool>,
    /// Whether the native cursor lock is currently held for this window.
    #[cfg(feature = "api-23")]
    cursor_grab_active: bool,
    display_id: Option<u64>,
    display_dirty: bool,
    redraw_pending: bool,
    resize_settle: resize_settle::ResizeSettle,
    pointer_position: PhysicalPosition<f64>,
    dragging: Option<WindowDrag>,
    move_request: plugins::window::WindowMoveSubscription,
    resize_increments: Option<PhysicalSize<u32>>,
    ime_edits: Vec<ImeEdit>,
}

impl fmt::Debug for WindowState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WindowState")
            .field("visible", &self.visible)
            .field("shown", &self.shown)
            .field("independent", &self.independent)
            .field("privacy_pending", &self.privacy_pending)
            .field("deferred_tasks", &self.deferred_tasks.as_ref().map(Vec::len))
            .field("deferred_dropped", &self.deferred_dropped)
            .field("deferred_minimized", &self.deferred_minimized)
            .field("host_materialized", &self.host_materialized)
            .field("display_id", &self.display_id)
            .field("display_dirty", &self.display_dirty)
            .field("move_request", &self.move_request.is_pending())
            .finish_non_exhaustive()
    }
}

impl SharedWindowState {
    fn new(app: &OpenHarmonyApp, id: i64, visible: bool) -> Self {
        let content_rect = app.content_rect_for(id);
        let window_rect = app.window_rect_for(id);
        let surface_size = physical_size(content_rect.width, content_rect.height);
        let outer_size = physical_size(window_rect.width, window_rect.height);
        let initial_theme = theme(app.config().color_mode);

        Self {
            commands: task::CommandQueue::default(),
            frame: frame::FrameScheduler::new(id, frame::main_wake(app)),
            geometry: Default::default(),
            inner: Mutex::new(WindowState {
                parent: None,
                lifecycle: Default::default(),
                close_requested: false,
                cursor_key: None,
                cursor_pending: None,
                cursor_generation: 0,
                surface_size,
                pending_surface_size: None,
                surface_position: PhysicalPosition::new(content_rect.left, content_rect.top),
                outer_size: nonzero_size_or(outer_size, surface_size),
                position: PhysicalPosition::new(window_rect.left, window_rect.top),
                scale_factor: 1.0,
                focused: false,
                focus_emitted: false,
                visible,
                shown: true,
                independent: false,
                privacy_pending: false,
                deferred_tasks: None,
                deferred_dropped: false,
                deferred_minimized: false,
                host_materialized: true,
                theme: initial_theme,
                theme_sync: window_policy::ThemeSync::new(initial_theme),
                ime_allowed: false,
                ime_reattach_needed: false,
                ime_purpose: ImePurpose::Normal,
                ime_cursor_area: None,
                ime_surrounding_text: None,
                ime_preedit_active: false,
                pending_enter: None,
                pending_ime_events: VecDeque::new(),
                title: String::new(),
                title_sync: window_policy::TitleSync::default(),
                resizable: true,
                decorations: true,
                enabled_buttons: WindowButtons::all(),
                minimized: false,
                maximized: false,
                fullscreen: None,
                background_color: None,
                min_size: None,
                max_size: None,
                real_window_id: None,
                #[cfg(feature = "api-23")]
                cursor_grab: None,
                #[cfg(feature = "api-23")]
                cursor_grab_active: false,
                display_id: u64::try_from(app.config().display_id).ok(),
                display_dirty: false,
                redraw_pending: false,
                resize_settle: Default::default(),
                pointer_position: PhysicalPosition::default(),
                dragging: None,
                move_request: plugins::window::WindowMoveSubscription::new(id),
                resize_increments: None,
                ime_edits: Vec::new(),
            }),
        }
    }

    fn enqueue_locked(
        &self,
        state: &mut WindowState,
        task: impl std::future::Future<Output = ()> + Send + 'static,
    ) {
        if let Some(tasks) = &mut state.deferred_tasks {
            tasks.push(Box::pin(task));
        } else {
            self.commands.push(task);
        }
    }

    fn enqueue(&self, task: impl std::future::Future<Output = ()> + Send + 'static) {
        let mut state = self.lock();
        self.enqueue_locked(&mut state, task);
    }

    // The editor reads its configuration during attach, including after a focus change.
    fn configure_ime(&self, app: &OpenHarmonyApp, window_id: i64) -> bool {
        let input_type = ime_input_type(self.lock().ime_purpose);
        match app.with_ime_for(window_id, |ime| {
            #[cfg(feature = "api-26")]
            if features::ApiCapabilities::current().api26 {
                // ArkUI already reports per-key IME ownership through its pre/post callbacks.
                // Asking the editor to consume the key as well suppresses the desktop
                // IME's Done callback, leaving only a consumed press and an unclaimed release.
                ime.set_consume_key_events(false);
            }
            ime.try_update_configuration(EnterKey::Done, input_type)
        }) {
            Ok(Ok(())) => true,
            // The binding retains the configuration and invalidates a stale proxy.
            Ok(Err(error)) if is_stale_ime_error(error.code()) => true,
            Ok(Err(error)) => {
                warn!("Cannot configure OHOS IME: {error}");
                false
            },
            Err(error) => {
                warn!("Cannot access OHOS IME: {error}");
                false
            },
        }
    }

    fn attach_ime(&self, app: &OpenHarmonyApp, window_id: i64, context: &str) -> bool {
        let _ = app.set_text_input_active_for(window_id, true);
        if !self.configure_ime(app, window_id) {
            return false;
        }
        if let Err(error) = app.try_attach_ime_for(window_id) {
            warn!("Cannot attach OHOS IME {context}: {error}");
            return false;
        }
        true
    }

    fn show_ime(&self, app: &OpenHarmonyApp, window_id: i64, context: &str) -> bool {
        if !self.attach_ime(app, window_id, context) {
            return false;
        }
        match app.with_ime_for(window_id, |ime| ime.try_show_keyboard()) {
            Ok(Ok(())) => true,
            Ok(Err(error)) => {
                warn!("Cannot show OHOS keyboard {context}: {error}");
                false
            },
            Err(error) => {
                warn!("Cannot show OHOS keyboard {context}: {error}");
                false
            },
        }
    }

    fn request_close(&self, wake: &main_wake::MainWake) -> bool {
        let mut state = self.lock();
        if state.lifecycle.dropped_by_app || state.lifecycle.closed {
            return false;
        }
        state.close_requested = true;
        drop(state);
        wake.notify();
        true
    }

    fn request_size(self: &Arc<Self>, app: &OpenHarmonyApp, id: WindowId, size: PhysicalSize<u32>) {
        let mut state = self.lock();
        if !state.lifecycle.surface_available {
            // Only the content-to-outer conversion needs XComponent geometry.
            // Keep the latest request, without blocking show, close or other commands.
            state.pending_surface_size = Some(size);
            return;
        }
        let outer = state.outer_size;
        let surface = state.surface_size;
        drop(state);
        let width = size.width.saturating_add(outer.width.saturating_sub(surface.width));
        let height = size.height.saturating_add(outer.height.saturating_sub(surface.height));
        let client = plugins::window::WindowClient::new(app);
        let state = self.clone();
        self.enqueue(async move {
            {
                let locked = state.lock();
                if locked.lifecycle.dropped_by_app || locked.lifecycle.closed {
                    return;
                }
            }
            let result = async {
                client?.resize_window(id.into_raw() as i64, width.into(), height.into()).await
            }
            .await;
            if let Err(error) = result {
                warn!("OHOS resize window: {error}");
            }
        });
    }

    fn submit_geometry(
        self: &Arc<Self>,
        app: &OpenHarmonyApp,
        id: WindowId,
        target: GeometryTarget,
    ) {
        {
            let state = self.lock();
            if !state.presentable() || !self.geometry.submit(target) {
                return;
            }
        }
        let shared = self.clone();
        let client = plugins::window::WindowClient::new(app);
        let id = id.into_raw() as i64;
        self.enqueue(async move {
            {
                let locked = shared.lock();
                if locked.lifecycle.dropped_by_app || locked.lifecycle.closed {
                    return;
                }
            }
            while let Some(target) = shared.geometry.take() {
                let result = async {
                    let client = client.as_ref().map_err(|error| {
                        openharmony_ability::napi_ohos::Error::from_reason(error.to_string())
                    })?;
                    client
                        .move_window_to(id, target.position.x.into(), target.position.y.into())
                        .await?;
                    if let Some(size) = target.size {
                        let border = {
                            let state = shared.lock();
                            PhysicalSize::new(
                                state.outer_size.width.saturating_sub(state.surface_size.width),
                                state.outer_size.height.saturating_sub(state.surface_size.height),
                            )
                        };
                        client
                            .resize_window(
                                id,
                                i64::from(size.width) + i64::from(border.width),
                                i64::from(size.height) + i64::from(border.height),
                            )
                            .await?;
                    }
                    Ok::<_, openharmony_ability::napi_ohos::Error>(())
                }
                .await;
                if let Err(error) = result {
                    warn!("OHOS drag geometry: {error}");
                }
            }
        });
    }

    fn request_redraw(&self) {
        let mut state = self.lock();
        state.redraw_pending = true;
        if state.presentable() {
            self.frame.request_redraw();
        }
    }

    /// Releases a held native cursor lock (focus loss, surface destruction) while remembering the
    /// application's request so it can be restored when the window regains focus.
    #[cfg(feature = "api-23")]
    fn release_cursor_grab(&self) {
        let real_id = {
            let mut state = self.lock();
            if !std::mem::take(&mut state.cursor_grab_active) {
                return;
            }
            state.real_window_id
        };
        if let Some(id) = real_id {
            if let Err(error) = ohos_window_manager_binding::Window::from_id(id).unlock_cursor() {
                warn!("OHOS release cursor grab: {error}");
            }
        }
    }

    #[cfg(not(feature = "api-23"))]
    fn release_cursor_grab(&self) {}

    #[cfg(feature = "api-23")]
    fn restore_cursor_grab(&self) {
        let (confined, id) = {
            let state = self.lock();
            if state.cursor_grab_active || !state.presentable() {
                return;
            }
            match (state.cursor_grab, state.real_window_id) {
                (Some(confined), Some(id)) => (confined, id),
                _ => return,
            }
        };
        match ohos_window_manager_binding::Window::from_id(id).lock_cursor(confined) {
            Ok(_) => self.lock().cursor_grab_active = true,
            Err(error) => warn!("OHOS restore cursor grab: {error}"),
        }
    }

    #[cfg(not(feature = "api-23"))]
    fn restore_cursor_grab(&self) {}

    fn sync_active(&self, state: &WindowState) {
        self.frame.set_active(state.presentable());
        if state.presentable() && state.redraw_pending {
            self.frame.request_redraw();
        }
    }

    fn lock(&self) -> MutexGuard<'_, WindowState> {
        self.inner.lock().unwrap()
    }
}

impl WindowState {
    fn content_origin(&self) -> PhysicalPosition<i32> {
        placement::absolute(self.position, self.surface_position)
    }

    fn parent_origin(&self) -> PhysicalPosition<i32> {
        self.parent
            .as_ref()
            .and_then(std::sync::Weak::upgrade)
            .map(|root| root.lock().content_origin())
            .unwrap_or_default()
    }

    fn invalidate_cursor(&mut self) {
        self.cursor_key = None;
        self.cursor_pending = None;
        self.cursor_generation = self.cursor_generation.wrapping_add(1);
    }

    fn presentable(&self) -> bool {
        self.lifecycle.presentable(self.occluded(), self.privacy_pending)
    }

    fn occluded(&self) -> bool {
        !self.visible || !self.shown || self.minimized
    }

    fn update_preedit(&mut self, active: bool) {
        self.pending_enter = None;
        self.ime_preedit_active = active;
    }

    fn clear_ime_reset_state(&mut self) {
        self.update_preedit(false);
        self.pending_ime_events.clear();
    }

    fn ime_enabled(&self) -> bool {
        self.ime_allowed && !self.lifecycle.closed && !self.lifecycle.dropped_by_app
    }

    fn can_reset_ime(&self) -> bool {
        self.ime_enabled()
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub(crate) struct PlatformSpecificEventLoopAttributes {
    pub(crate) openharmony_app: Option<OpenHarmonyApp>,
    pub(crate) raw_keyboard_input: bool,
}

pub struct EventLoop<T: 'static> {
    pub(crate) openharmony_app: OpenHarmonyApp,
    window_target: event_loop::ActiveEventLoop,
    user_events_sender: mpsc::Sender<T>,
    user_events_receiver: mpsc::Receiver<T>,
    loop_running: bool,
    surface_available: bool,
    shutdown_complete: bool,
    timer: timer::Timer,
    resumed: bool,
    current_window: WindowId,
    input: InputState,
    input_states: HashMap<WindowId, InputState>,
    wait_started: Instant,
    qos: frame::UiThreadQos,
}

impl<T: 'static> EventLoop<T> {
    pub(crate) fn new(
        attributes: &PlatformSpecificEventLoopAttributes,
    ) -> Result<Self, EventLoopError> {
        let openharmony_app = attributes.openharmony_app.as_ref().expect(
            "An `OpenHarmonyApp` as passed to lib is required to create an `EventLoop` on \
             OpenHarmony or HarmonyNext",
        );

        let keyboard = if attributes.raw_keyboard_input {
            KeyboardInputDelivery::RawXComponent
        } else {
            KeyboardInputDelivery::ArkUi
        };
        if let Err(error) = openharmony_app.set_keyboard_input_delivery(keyboard) {
            warn!("Cannot select OHOS keyboard input delivery: {error}");
        }

        plugins::register_enabled(openharmony_app).map_err(|error| {
            EventLoopError::Os(os_error!(OsError::from_msg(error.reason.clone())))
        })?;

        if EVENT_LOOP_CREATED.swap(true, Ordering::AcqRel) {
            return Err(EventLoopError::RecreationAttempt);
        }

        Ok(Self::from_app(openharmony_app))
    }

    fn from_app(openharmony_app: &OpenHarmonyApp) -> Self {
        let (user_events_sender, user_events_receiver) = mpsc::channel();
        let shared = Arc::new(SharedWindowState::new(openharmony_app, 0, true));

        shared.frame.sync_delivery(openharmony_app, 0, false);
        let main_wake = frame::main_wake(openharmony_app);
        let timer_wake = main_wake.clone();

        Self {
            timer: timer::Timer::new(move || timer_wake.notify()),
            openharmony_app: openharmony_app.clone(),
            window_target: event_loop::ActiveEventLoop {
                p: ActiveEventLoop {
                    close_handlers: RefCell::default(),
                    app: openharmony_app.clone(),
                    main_wake,
                    visible: Cell::new(true),
                    control_flow: Cell::new(ControlFlow::default()),
                    exit: Cell::new(false),
                    drag_drop: Default::default(),
                    device_events: Cell::default(),
                    windows: Mutex::new(HashMap::from([(GLOBAL_WINDOW, shared.clone())])),
                    root_claimed: Arc::new(AtomicBool::new(false)),
                    shared,
                },
                _marker: PhantomData,
            },
            user_events_sender,
            user_events_receiver,
            loop_running: false,
            surface_available: false,
            shutdown_complete: false,
            resumed: false,
            current_window: GLOBAL_WINDOW,
            input: InputState::default(),
            input_states: HashMap::new(),
            wait_started: Instant::now(),
            qos: frame::UiThreadQos::default(),
        }
    }

    pub fn window_target(&self) -> &event_loop::ActiveEventLoop {
        &self.window_target
    }

    pub fn create_proxy(&self) -> EventLoopProxy<T> {
        EventLoopProxy {
            user_events_sender: self.user_events_sender.clone(),
            main_wake: self.window_target.p.main_wake.clone(),
        }
    }

    fn emit_window_event<F>(
        &self,
        window_id: WindowId,
        event: event::WindowEvent,
        event_handler: &mut F,
    ) where
        F: FnMut(event::Event<T>, &event_loop::ActiveEventLoop) + ?Sized,
    {
        if !self.resumed
            && !matches!(event, event::WindowEvent::Destroyed | event::WindowEvent::CloseRequested)
        {
            return;
        }
        event_handler(
            event::Event::WindowEvent { window_id: crate::window::WindowId(window_id), event },
            &self.window_target,
        );
    }

    fn emit_device_event<F>(&self, device_id: DeviceId, event: DeviceEvent, event_handler: &mut F)
    where
        F: FnMut(event::Event<T>, &event_loop::ActiveEventLoop) + ?Sized,
    {
        let focused = self.current_window_state().is_some_and(|shared| shared.lock().focused);
        if !allows_device_events(self.window_target.p.device_events.get(), focused) {
            return;
        }
        event_handler(
            event::Event::DeviceEvent { device_id: crate::event::DeviceId(device_id), event },
            &self.window_target,
        );
    }

    fn emit_raw_key<F>(
        &self,
        device_id: DeviceId,
        code: Keycode,
        state: ElementState,
        event_handler: &mut F,
    ) where
        F: FnMut(event::Event<T>, &event_loop::ActiveEventLoop) + ?Sized,
    {
        self.emit_device_event(
            device_id,
            DeviceEvent::Key(RawKeyEvent { physical_key: keycodes::to_physical_key(code), state }),
            event_handler,
        );
    }
}

impl<T: 'static> EventLoop<T> {
    fn handle_input_event<F>(&mut self, event: &InputEvent, event_handler: &mut F)
    where
        F: FnMut(event::Event<T>, &event_loop::ActiveEventLoop) + ?Sized,
    {
        match event {
            InputEvent::XComponent(event) => match event {
                XComponentInputEvent::Touch(motion_event) => {
                    let mouse_source = motion_event.source == EventSource::Mouse;
                    let mouse_tool = motion_event
                        .touch_points
                        .iter()
                        .find(|point| point.id == motion_event.id)
                        .is_some_and(|point| point.event_tool_type == TouchPointTool::Mouse);
                    if mouse_source || mouse_tool {
                        trace!(
                            "Ignoring a mouse-emulated OHOS touch; the mouse callback reports it"
                        );
                        return;
                    }
                    self.handle_touch_event(motion_event, event_handler);
                },
                XComponentInputEvent::Mouse(mouse_event) => {
                    self.handle_mouse_event(mouse_event, event_handler);
                },
                XComponentInputEvent::Hover(hovered) => {
                    if !hovered {
                        self.window_target.p.shared.lock().invalidate_cursor();
                    }
                    if !hovered && self.input.mouse_inside {
                        self.input.mouse_inside = false;
                        self.input.last_mouse_position = None;
                        let device_id =
                            self.input.mouse_device_id.take().unwrap_or_else(DeviceId::dummy);
                        self.emit_window_event(
                            self.current_window,
                            event::WindowEvent::CursorLeft {
                                device_id: crate::event::DeviceId(device_id),
                            },
                            event_handler,
                        );
                    }
                },
                XComponentInputEvent::Key(key) => {
                    let state = match key.action {
                        Action::Down => ElementState::Pressed,
                        Action::Up => ElementState::Released,
                        Action::Unknown => {
                            trace!("Ignoring an OHOS key event with unknown action");
                            return;
                        },
                    };
                    let device_id = DeviceId::from_raw(key.device_id);
                    self.emit_raw_key(device_id, key.code, state, event_handler);
                    let repeat = state.is_pressed() && self.input.pressed_keys.contains(&key.code);
                    if !state.is_pressed() {
                        self.input.pressed_keys.retain(|code| *code != key.code);
                    } else if !repeat {
                        self.input.pressed_keys.push(key.code);
                    }
                    self.emit_key_event(key.code, state, device_id, repeat, false, event_handler);
                },
            },
            InputEvent::ArkUi(event) => self.handle_arkui_input_event(event, event_handler),
            InputEvent::Ime(data) => {
                // IME callbacks can already be queued when the client detaches.
                if !self.window_target.p.shared.lock().ime_enabled() {
                    return;
                }
                match data {
                    ImeEvent::TextInputEvent(s) => {
                        self.window_target.p.shared.lock().update_preedit(false);
                        self.emit_window_event(
                            self.current_window,
                            event::WindowEvent::Ime(Ime::Commit(s.text.clone())),
                            event_handler,
                        );
                    },
                    ImeEvent::BackspaceEvent(count) | ImeEvent::DeleteForwardEvent(count) => {
                        let count = (*count).max(0) as usize;
                        let (before, after) = if matches!(data, ImeEvent::BackspaceEvent(_)) {
                            (count, 0)
                        } else {
                            (0, count)
                        };
                        self.window_target
                            .p
                            .shared
                            .lock()
                            .ime_edits
                            .push(ImeEdit::DeleteSurrounding { before, after });
                        self.emit_window_event(
                            self.current_window,
                            event::WindowEvent::Ime(Ime::Enabled),
                            event_handler,
                        );
                    },
                    ImeEvent::PreviewTextEvent { text, .. } => {
                        self.window_target.p.shared.lock().update_preedit(!text.is_empty());
                        self.emit_window_event(
                            self.current_window,
                            event::WindowEvent::Ime(Ime::Preedit(
                                text.clone(),
                                Some((text.len(), text.len())),
                            )),
                            event_handler,
                        );
                    },
                    ImeEvent::FinishPreviewEvent => {
                        self.window_target.p.shared.lock().update_preedit(false);
                        self.emit_window_event(
                            self.current_window,
                            event::WindowEvent::Ime(Ime::Preedit(String::new(), None)),
                            event_handler,
                        );
                    },
                    ImeEvent::MoveCursorEvent(direction) => {
                        let key = match direction {
                            ImeDirection::Left => Some(Keycode::DpadLeft),
                            ImeDirection::Right => Some(Keycode::DpadRight),
                            ImeDirection::Up => Some(Keycode::DpadUp),
                            ImeDirection::Down => Some(Keycode::DpadDown),
                            ImeDirection::None => None,
                        };
                        if let Some(key) = key {
                            self.emit_ime_key(key, true, event_handler);
                        }
                    },
                    ImeEvent::ExtendActionEvent(action) => {
                        let key = match action {
                            ImeAction::Copy => Keycode::Copy,
                            ImeAction::Cut => Keycode::Cut,
                            ImeAction::Paste => Keycode::Paste,
                            ImeAction::SelectAll => Keycode::A,
                        };
                        let select_all = matches!(action, ImeAction::SelectAll);
                        let modifiers = self.input.modifiers;
                        if select_all {
                            self.input.modifiers.insert(ModifiersState::CONTROL);
                            self.emit_window_event(
                                self.current_window,
                                event::WindowEvent::ModifiersChanged(Modifiers {
                                    state: self.input.modifiers,
                                    pressed_mods: self.input.modifier_keys,
                                }),
                                event_handler,
                            );
                        }
                        self.emit_ime_key(key, true, event_handler);
                        if select_all {
                            self.input.modifiers = modifiers;
                            self.emit_window_event(
                                self.current_window,
                                event::WindowEvent::ModifiersChanged(Modifiers {
                                    state: self.input.modifiers,
                                    pressed_mods: self.input.modifier_keys,
                                }),
                                event_handler,
                            );
                        }
                    },
                    ImeEvent::SelectionEvent { start, end } => {
                        self.window_target.p.shared.lock().ime_edits.push(ImeEdit::Selection {
                            start: (*start).max(0) as usize,
                            end: (*end).max(0) as usize,
                        });
                        self.emit_window_event(
                            self.current_window,
                            event::WindowEvent::Ime(Ime::Enabled),
                            event_handler,
                        );
                    },
                    ImeEvent::EnterEvent(_) => {
                        // An editor action is a user confirmation. Composition commits arrive
                        // separately as text and must never imply an Enter press.
                        self.window_target.p.shared.lock().pending_enter = None;
                        self.emit_ime_key(Keycode::Enter, false, event_handler);
                    },
                    ImeEvent::ImeStatusEvent(status) => match status {
                        KeyboardStatus::Hide => {
                            let had_preedit = {
                                let mut state = self.window_target.p.shared.lock();
                                let had_preedit = state.ime_preedit_active;
                                if state.ime_allowed {
                                    state.ime_reattach_needed = true;
                                }
                                state.clear_ime_reset_state();
                                had_preedit
                            };
                            if had_preedit {
                                self.emit_window_event(
                                    self.current_window,
                                    event::WindowEvent::Ime(Ime::Preedit(String::new(), None)),
                                    event_handler,
                                );
                            }
                            self.emit_window_event(
                                self.current_window,
                                event::WindowEvent::Ime(Ime::Disabled),
                                event_handler,
                            );
                        },
                        KeyboardStatus::Show => {
                            self.window_target.p.shared.lock().ime_reattach_needed = false;
                            self.emit_window_event(
                                self.current_window,
                                event::WindowEvent::Ime(Ime::Enabled),
                                event_handler,
                            );
                        },
                        KeyboardStatus::None => trace!("Ignoring an empty OHOS IME status event"),
                    },
                }
            },
        }
    }

    fn handle_arkui_input_event<F>(&mut self, event: &ArkUiInputEvent, event_handler: &mut F)
    where
        F: FnMut(event::Event<T>, &event_loop::ActiveEventLoop) + ?Sized,
    {
        match event {
            ArkUiInputEvent::FocusChanged(focused) => {
                self.update_focus(*focused, event_handler);
            },
            ArkUiInputEvent::Key(key) => {
                key.response.consume();
                let state = match key.action {
                    Action::Down => ElementState::Pressed,
                    Action::Up => ElementState::Released,
                    Action::Unknown => return,
                };
                let device_id = DeviceId::from_raw(key.device_id);
                self.emit_raw_key(device_id, key.code, state, event_handler);
                let repeat = self.sync_key_modifiers(key, state, event_handler);
                if state.is_pressed() && !key.ime_consumed {
                    let window_id = self.current_window.into_raw() as i64;
                    let should_reattach = {
                        let state = self.window_target.p.shared.lock();
                        state.ime_enabled() && state.focused && state.ime_reattach_needed
                    };
                    if should_reattach && self.openharmony_app.is_text_input_ready_for(window_id) {
                        let attached = self.window_target.p.shared.show_ime(
                            &self.openharmony_app,
                            window_id,
                            "on key input",
                        );
                        self.window_target.p.shared.lock().ime_reattach_needed = !attached;
                    }
                }

                // A phone IME can claim only the release, a desktop IME only the press.
                // Forward plain Enter once both transitions have passed through the IME.
                if matches!(key.code, Keycode::Enter | Keycode::NumpadEnter) {
                    let mut editor = self.window_target.p.shared.lock();
                    let enter = (device_id, key.code);
                    if state.is_pressed()
                        && !key.ime_consumed
                        && !repeat
                        && self.input.modifiers.is_empty()
                        && editor.ime_enabled()
                        && !editor.ime_reattach_needed
                    {
                        editor.pending_enter = Some(enter);
                        return;
                    }
                    if editor.pending_enter == Some(enter) {
                        editor.pending_enter = None;
                        drop(editor);
                        if !key.ime_consumed {
                            self.emit_key_event(
                                key.code,
                                ElementState::Pressed,
                                device_id,
                                false,
                                false,
                                event_handler,
                            );
                        }
                    }
                }

                // Keep raw device events and modifiers intact. Never release an undelivered
                // key, and always balance a press that the application did receive.
                let deliver = match state {
                    ElementState::Pressed => !key.ime_consumed,
                    ElementState::Released => {
                        self.input.delivered_keys.iter().any(|(code, _)| *code == key.code)
                    },
                };
                if !deliver {
                    return;
                }
                self.emit_key_event_with_unicode(
                    key.code,
                    state,
                    device_id,
                    repeat,
                    false,
                    char::from_u32(key.unicode).filter(|ch| !ch.is_control()),
                    event_handler,
                );
            },
            ArkUiInputEvent::Drag(drag) => {
                let offset = self.window_target.p.shared.lock().surface_position;
                let events = self.window_target.p.drag_drop.lock().unwrap().event(
                    crate::window::WindowId(self.current_window),
                    drag,
                    offset,
                );
                for event in events {
                    self.emit_window_event(self.current_window, event, event_handler);
                }
            },
            ArkUiInputEvent::Axis(event) => {
                let discrete_mouse_wheel = event.scroll_step != 0
                    || (event.pinch_scale.is_none()
                        && event.phase.is_none()
                        && is_mouse_axis_pointer(&event.pointer));
                // A wheel notch arrives as a complete Down/Move/Up sequence in one
                // frame. It is a discrete scroll, not a touchpad gesture. In egui,
                // a gesture End would clear the deltas queued in that same frame.
                if discrete_mouse_wheel && event.pointer.action != UIInputAction::Move {
                    return;
                }
                let phase = if discrete_mouse_wheel {
                    TouchPhase::Moved
                } else {
                    event
                        .phase
                        .map(touch_phase_from_gesture)
                        .unwrap_or_else(|| touch_phase_from_arkui(event.pointer.action))
                };
                let device_id = event
                    .pointer
                    .device_id
                    .map(|id| DeviceId::from_raw(i64::from(id)))
                    .unwrap_or_else(DeviceId::dummy);
                if discrete_mouse_wheel && event.pointer.device_id.is_some() {
                    self.input.mouse_device_id = Some(device_id);
                }
                let position =
                    PhysicalPosition::new(f64::from(event.pointer.x), f64::from(event.pointer.y));
                self.ensure_mouse_entered(device_id, event_handler);
                self.input.last_mouse_position = Some(position);
                self.emit_window_event(
                    self.current_window,
                    event::WindowEvent::CursorMoved {
                        device_id: crate::event::DeviceId(device_id),
                        position,
                    },
                    event_handler,
                );
                if let Some(scale) = event.pinch_scale {
                    let delta = axis_pinch_delta(&mut self.input.axis_pinch_scale, scale, phase);
                    self.emit_window_event(
                        self.current_window,
                        event::WindowEvent::PinchGesture {
                            device_id: crate::event::DeviceId(device_id),
                            delta,
                            phase,
                        },
                        event_handler,
                    );
                }
                if event.pinch_scale.is_none() || event.delta_x != 0.0 || event.delta_y != 0.0 {
                    // OHOS wheel values are degrees (15 per notch); touchpads use pixels.
                    // Positive OHOS values scroll down/right, opposite winit's convention.
                    let delta = if discrete_mouse_wheel {
                        MouseScrollDelta::LineDelta(
                            (-event.delta_x / 15.0) as f32,
                            (-event.delta_y / 15.0) as f32,
                        )
                    } else {
                        MouseScrollDelta::PixelDelta(PhysicalPosition::new(
                            -event.delta_x,
                            -event.delta_y,
                        ))
                    };
                    if event.delta_x != 0.0 || event.delta_y != 0.0 {
                        self.emit_device_event(
                            device_id,
                            DeviceEvent::MouseWheel { delta },
                            event_handler,
                        );
                    }
                    self.emit_window_event(
                        self.current_window,
                        event::WindowEvent::MouseWheel {
                            device_id: crate::event::DeviceId(device_id),
                            delta,
                            phase,
                        },
                        event_handler,
                    );
                }
            },
            ArkUiInputEvent::Gesture(GestureEvent::Tap(event)) => {
                if self.openharmony_app.touch_input_delivery()
                    != openharmony_ability::TouchInputDelivery::ArkUiGestures
                {
                    trace!("Ignoring OHOS Tap alongside raw touch delivery");
                    return;
                }
                drag_drop::set_pointer(
                    crate::window::WindowId(self.current_window),
                    event.pointer.pointer_id,
                );
                let finger_id = event.pointer.pointer_id.unwrap_or(0);
                let device_id = i64::from(event.pointer.device_id.unwrap_or(0));
                self.emit_touch_point(
                    TouchEvent::Down,
                    finger_id,
                    event.pointer.x,
                    event.pointer.y,
                    0.0,
                    None,
                    device_id,
                    event_handler,
                );
                self.emit_touch_point(
                    TouchEvent::Up,
                    finger_id,
                    event.pointer.x,
                    event.pointer.y,
                    0.0,
                    None,
                    device_id,
                    event_handler,
                );
            },
            ArkUiInputEvent::Gesture(GestureEvent::DoubleTap(event)) => {
                drag_drop::set_pointer(
                    crate::window::WindowId(self.current_window),
                    event.pointer.pointer_id,
                );
                let device_id = event
                    .pointer
                    .device_id
                    .map(|id| DeviceId::from_raw(i64::from(id)))
                    .unwrap_or_else(DeviceId::dummy);
                self.emit_window_event(
                    self.current_window,
                    event::WindowEvent::DoubleTapGesture {
                        device_id: crate::event::DeviceId(device_id),
                    },
                    event_handler,
                );
            },
            ArkUiInputEvent::Gesture(GestureEvent::LongPress(event)) => {
                drag_drop::set_pointer(
                    crate::window::WindowId(self.current_window),
                    event.pointer.pointer_id,
                );
                trace!("Ignoring an OHOS long-press gesture without a winit 0.30 equivalent");
            },
            ArkUiInputEvent::Gesture(GestureEvent::Pan(event)) => {
                drag_drop::set_pointer(
                    crate::window::WindowId(self.current_window),
                    event.pointer.pointer_id,
                );
                let device_id = event
                    .pointer
                    .device_id
                    .map(|id| DeviceId::from_raw(i64::from(id)))
                    .unwrap_or_else(DeviceId::dummy);
                self.emit_window_event(
                    self.current_window,
                    event::WindowEvent::PanGesture {
                        device_id: crate::event::DeviceId(device_id),
                        delta: PhysicalPosition::new(event.delta_x, event.delta_y),
                        phase: touch_phase_from_gesture(event.phase),
                    },
                    event_handler,
                );
            },
            ArkUiInputEvent::Gesture(GestureEvent::Pinch(event)) => {
                drag_drop::set_pointer(
                    crate::window::WindowId(self.current_window),
                    event.pointer.pointer_id,
                );
                let device_id = event
                    .pointer
                    .device_id
                    .map(|id| DeviceId::from_raw(i64::from(id)))
                    .unwrap_or_else(DeviceId::dummy);
                self.emit_window_event(
                    self.current_window,
                    event::WindowEvent::PinchGesture {
                        device_id: crate::event::DeviceId(device_id),
                        delta: f64::from(event.delta_scale),
                        phase: touch_phase_from_gesture(event.phase),
                    },
                    event_handler,
                );
            },
            ArkUiInputEvent::Gesture(GestureEvent::Rotation(event)) => {
                drag_drop::set_pointer(
                    crate::window::WindowId(self.current_window),
                    event.pointer.pointer_id,
                );
                let device_id = event
                    .pointer
                    .device_id
                    .map(|id| DeviceId::from_raw(i64::from(id)))
                    .unwrap_or_else(DeviceId::dummy);
                self.emit_window_event(
                    self.current_window,
                    event::WindowEvent::RotationGesture {
                        device_id: crate::event::DeviceId(device_id),
                        delta: rotation_delta_degrees(event.delta_angle),
                        phase: touch_phase_from_gesture(event.phase),
                    },
                    event_handler,
                );
            },
            ArkUiInputEvent::Gesture(GestureEvent::Swipe(_)) => {
                trace!("Ignoring an OHOS swipe event after its pan stream");
            },
            ArkUiInputEvent::Gesture(_) => {},
        }
    }

    fn handle_touch_event<F>(&mut self, motion_event: &TouchInputData, event_handler: &mut F)
    where
        F: FnMut(event::Event<T>, &event_loop::ActiveEventLoop) + ?Sized,
    {
        drag_drop::set_pointer(crate::window::WindowId(self.current_window), Some(motion_event.id));
        match motion_event.event_type {
            TouchEvent::Move | TouchEvent::Cancel => {
                if motion_event.touch_points.is_empty() {
                    self.emit_touch_point(
                        motion_event.event_type,
                        motion_event.id,
                        motion_event.x,
                        motion_event.y,
                        motion_event.force,
                        motion_event.stylus,
                        motion_event.device_id,
                        event_handler,
                    );
                } else {
                    for point in &motion_event.touch_points {
                        self.emit_touch_data(motion_event, point, event_handler);
                    }
                }
            },
            TouchEvent::Down | TouchEvent::Up => {
                if let Some(point) =
                    motion_event.touch_points.iter().find(|point| point.id == motion_event.id)
                {
                    self.emit_touch_data(motion_event, point, event_handler);
                } else {
                    self.emit_touch_point(
                        motion_event.event_type,
                        motion_event.id,
                        motion_event.x,
                        motion_event.y,
                        motion_event.force,
                        motion_event.stylus,
                        motion_event.device_id,
                        event_handler,
                    );
                }
            },
            TouchEvent::Unknown => trace!("Ignoring an OHOS touch event with unknown action"),
        }
    }

    fn emit_touch_data<F>(
        &mut self,
        event: &TouchInputData,
        point: &TouchPointData,
        event_handler: &mut F,
    ) where
        F: FnMut(event::Event<T>, &event_loop::ActiveEventLoop) + ?Sized,
    {
        if point.event_tool_type == TouchPointTool::Mouse {
            return;
        }
        drag_drop::set_pointer(crate::window::WindowId(self.current_window), Some(point.id));
        let stylus = event.stylus.filter(|_| point.id == event.id).or_else(|| {
            matches!(
                point.event_tool_type,
                TouchPointTool::Pen
                    | TouchPointTool::Rubber
                    | TouchPointTool::Brush
                    | TouchPointTool::Pencil
                    | TouchPointTool::Airbrush
                    | TouchPointTool::Lens
            )
            .then(|| {
                let (tilt_x, tilt_y) = point
                    .tilt_x
                    .zip(point.tilt_y)
                    .filter(|(x, y)| x.is_finite() && y.is_finite())
                    .unwrap_or((0.0, 0.0));
                openharmony_ability::StylusInputData {
                    pressure: point.force,
                    tilt_x,
                    tilt_y,
                    rotation: None,
                }
            })
        });
        self.emit_touch_point(
            event.event_type,
            point.id,
            point.x,
            point.y,
            point.force,
            stylus,
            event.device_id,
            event_handler,
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn emit_touch_point<F>(
        &mut self,
        action: TouchEvent,
        raw_finger_id: i32,
        x: f32,
        y: f32,
        raw_force: f32,
        stylus: Option<openharmony_ability::StylusInputData>,
        raw_device_id: i64,
        event_handler: &mut F,
    ) where
        F: FnMut(event::Event<T>, &event_loop::ActiveEventLoop) + ?Sized,
    {
        drag_drop::set_pointer(crate::window::WindowId(self.current_window), Some(raw_finger_id));
        // A touch takes over pointer position in consumers like egui-winit (which
        // clears pointer_pos_in_points on TouchPhase::Ended). Reset the cached
        // mouse position so the next mouse press emits CursorMoved first.
        self.input.last_mouse_position = None;
        if action == TouchEvent::Cancel {
            self.cancel_window_drag();
        } else {
            self.update_window_drag(
                PhysicalPosition::new(f64::from(x), f64::from(y)),
                matches!(action, TouchEvent::Up),
            );
        }
        let device_id = DeviceId::from_raw(raw_device_id);
        let location = PhysicalPosition::new(f64::from(x), f64::from(y));
        let phase = match action {
            TouchEvent::Down => {
                self.input
                    .pressed_fingers
                    .insert(raw_finger_id, ActiveFinger { device_id, location });
                TouchPhase::Started
            },
            TouchEvent::Move => {
                if let Some(finger) = self.input.pressed_fingers.get_mut(&raw_finger_id) {
                    *finger = ActiveFinger { device_id, location };
                }
                TouchPhase::Moved
            },
            TouchEvent::Up => {
                self.input.pressed_fingers.remove(&raw_finger_id);
                TouchPhase::Ended
            },
            TouchEvent::Cancel => {
                self.input.pressed_fingers.remove(&raw_finger_id);
                TouchPhase::Cancelled
            },
            TouchEvent::Unknown => return,
        };
        let force = stylus
            .and_then(stylus::stylus_force)
            .or_else(|| Some(Force::Normalized(normalized_force(raw_force))));
        let id = u64::try_from(raw_finger_id).unwrap_or(0);
        self.emit_window_event(
            self.current_window,
            event::WindowEvent::Touch(Touch {
                device_id: crate::event::DeviceId(device_id),
                phase,
                location,
                force,
                id,
            }),
            event_handler,
        );
    }

    fn current_window_state(&self) -> Option<Arc<SharedWindowState>> {
        self.window_target.p.windows.lock().unwrap().get(&self.current_window).cloned()
    }

    fn cancel_window_drag(&self) {
        let Some(shared) = self.current_window_state() else {
            return;
        };
        {
            let mut state = shared.lock();
            state.dragging = None;
            state.move_request.cancel();
        }
        shared.geometry.cancel();
    }

    fn update_window_drag(&self, position: PhysicalPosition<f64>, released: bool) {
        let Some(shared) = self.current_window_state() else {
            return;
        };
        let mut state = shared.lock();
        state.pointer_position = position;
        let Some(drag) = state.dragging else {
            state.move_request.cancel();
            return;
        };
        let screen = PhysicalPosition::new(
            position.x + f64::from(state.position.x),
            position.y + f64::from(state.position.y),
        );
        let dx = (screen.x - drag.pointer.x) as i32;
        let dy = (screen.y - drag.pointer.y) as i32;
        if drag.direction.is_none() {
            if openharmony_ability::sdk_api_version() >= 14 && !state.move_request.is_pending() {
                // Native startMoving() took ownership of the drag.
                state.dragging = None;
                return;
            }
            if state.maximized || state.fullscreen.is_some() {
                if released {
                    state.move_request.cancel();
                    state.dragging = None;
                }
                return;
            }
        }
        if dx != 0 || dy != 0 {
            if let Some(d) = state.dragging.as_mut() {
                d.moved = true;
            }
        }
        let moved = drag.moved || dx != 0 || dy != 0;
        if !moved {
            if released {
                state.move_request.cancel();
                state.dragging = None;
            }
            return;
        }
        let mut origin = drag.position;
        let mut size = drag.size;
        let resize = drag.direction;
        if let Some(direction) = resize {
            use ResizeDirection::*;
            let west = matches!(direction, West | NorthWest | SouthWest);
            let east = matches!(direction, East | NorthEast | SouthEast);
            let north = matches!(direction, North | NorthEast | NorthWest);
            let south = matches!(direction, South | SouthEast | SouthWest);
            let min = state.min_size.unwrap_or(PhysicalSize::new(1, 1));
            let max = state.max_size.unwrap_or(PhysicalSize::new(u32::MAX, u32::MAX));
            if west || east {
                size.width = (i64::from(drag.size.width)
                    + if west { -i64::from(dx) } else { i64::from(dx) })
                .clamp(i64::from(min.width.max(1)), i64::from(max.width.max(min.width).max(1)))
                    as u32;
            }
            if north || south {
                size.height = (i64::from(drag.size.height)
                    + if north { -i64::from(dy) } else { i64::from(dy) })
                .clamp(i64::from(min.height.max(1)), i64::from(max.height.max(min.height).max(1)))
                    as u32;
            }
            if let Some(increments) = state.resize_increments {
                if (west || east) && increments.width > 0 {
                    size.width = (size.width - size.width % increments.width).max(min.width.max(1));
                }
                if (north || south) && increments.height > 0 {
                    size.height =
                        (size.height - size.height % increments.height).max(min.height.max(1));
                }
            }
            if west {
                origin.x += drag.size.width as i32 - size.width as i32;
            }
            if north {
                origin.y += drag.size.height as i32 - size.height as i32;
            }
        } else {
            origin.x += dx;
            origin.y += dy;
        }
        drop(state);
        let target = GeometryTarget { position: origin, size: resize.map(|_| size) };
        shared.submit_geometry(&self.openharmony_app, self.current_window, target);
        if released {
            // Keep the last target even when an earlier move is still in flight.
            let mut state = shared.lock();
            state.dragging = None;
            state.move_request.cancel();
        }
    }

    fn handle_mouse_event<F>(&mut self, mouse_event: &MouseInputData, event_handler: &mut F)
    where
        F: FnMut(event::Event<T>, &event_loop::ActiveEventLoop) + ?Sized,
    {
        drag_drop::set_pointer(
            crate::window::WindowId(self.current_window),
            mouse_event.pointer_id,
        );
        let matched_device_id = mouse_event.device_id.map(|id| DeviceId::from_raw(i64::from(id)));
        if matched_device_id.is_some() {
            self.input.mouse_device_id = matched_device_id;
        }
        let device_id =
            matched_device_id.or(self.input.mouse_device_id).unwrap_or_else(DeviceId::dummy);
        let position = PhysicalPosition::new(f64::from(mouse_event.x), f64::from(mouse_event.y));
        if mouse_event.action == OhosMouseAction::Move && mouse_event.buttons_pressed == Some(false)
        {
            if let Some(shared) = self.current_window_state() {
                shared.lock().pointer_position = position;
            }
            if self.input.pressed_fingers.is_empty()
                && (!self.input.pressed_mouse_buttons.is_empty()
                    || self
                        .current_window_state()
                        .is_some_and(|shared| shared.lock().dragging.is_some()))
            {
                self.cancel_window_drag();
            }
            self.ensure_mouse_entered(device_id, event_handler);
            for button in std::mem::take(&mut self.input.pressed_mouse_buttons) {
                self.emit_mouse_button(device_id, button, ElementState::Released, event_handler);
            }
        } else {
            if mouse_event.action == OhosMouseAction::Cancel {
                if self.input.pressed_fingers.is_empty() {
                    self.cancel_window_drag();
                }
            } else if self.input.pressed_fingers.is_empty() {
                self.update_window_drag(
                    position,
                    matches!(mouse_event.action, OhosMouseAction::Release),
                );
            } else if let Some(shared) = self.current_window_state() {
                shared.lock().pointer_position = position;
            }

            match mouse_event.action {
                OhosMouseAction::Press | OhosMouseAction::Release | OhosMouseAction::Move => {
                    self.ensure_mouse_entered(device_id, event_handler);
                },
                _ => {},
            }
        }

        match mouse_event.action {
            OhosMouseAction::Move => {
                let raw_delta = mouse_event
                    .raw_delta_x
                    .zip(mouse_event.raw_delta_y)
                    .map(|(dx, dy)| (f64::from(dx), f64::from(dy)))
                    .filter(|(dx, dy)| dx.is_finite() && dy.is_finite());
                let delta = raw_delta.or_else(|| {
                    self.input
                        .last_mouse_position
                        .map(|last| (position.x - last.x, position.y - last.y))
                });
                if let Some(delta) = delta {
                    if delta.0 != 0.0 || delta.1 != 0.0 {
                        self.emit_device_event(
                            device_id,
                            DeviceEvent::MouseMotion { delta },
                            event_handler,
                        );
                    }
                }
                self.input.last_mouse_position = Some(position);
                self.emit_window_event(
                    self.current_window,
                    event::WindowEvent::CursorMoved {
                        device_id: crate::event::DeviceId(device_id),
                        position,
                    },
                    event_handler,
                );
            },
            OhosMouseAction::Press | OhosMouseAction::Release => {
                if self.input.last_mouse_position != Some(position) {
                    self.input.last_mouse_position = Some(position);
                    self.emit_window_event(
                        self.current_window,
                        event::WindowEvent::CursorMoved {
                            device_id: crate::event::DeviceId(device_id),
                            position,
                        },
                        event_handler,
                    );
                }
                let button = mouse_event.button;
                let state = if matches!(mouse_event.action, OhosMouseAction::Press) {
                    if !self.input.pressed_mouse_buttons.contains(&button) {
                        self.input.pressed_mouse_buttons.push(button);
                    }
                    ElementState::Pressed
                } else {
                    self.input.pressed_mouse_buttons.retain(|pressed| *pressed != button);
                    ElementState::Released
                };
                self.emit_mouse_button(device_id, button, state, event_handler);
            },
            // No release follows a cancellation by a native drag or touch handoff.
            OhosMouseAction::Cancel => {
                for button in std::mem::take(&mut self.input.pressed_mouse_buttons) {
                    self.emit_mouse_button(
                        device_id,
                        button,
                        ElementState::Released,
                        event_handler,
                    );
                }
            },
            _ => trace!("Ignoring an OHOS mouse event with no actionable state"),
        }
    }

    fn emit_mouse_button<F>(
        &self,
        device_id: DeviceId,
        button: OhosMouseButton,
        state: ElementState,
        event_handler: &mut F,
    ) where
        F: FnMut(event::Event<T>, &event_loop::ActiveEventLoop) + ?Sized,
    {
        self.emit_device_event(
            device_id,
            DeviceEvent::Button { button: button.into(), state },
            event_handler,
        );
        self.emit_window_event(
            self.current_window,
            event::WindowEvent::MouseInput {
                device_id: crate::event::DeviceId(device_id),
                state,
                button: map_mouse_button(button),
            },
            event_handler,
        );
    }

    fn ensure_mouse_entered<F>(&mut self, device_id: DeviceId, event_handler: &mut F)
    where
        F: FnMut(event::Event<T>, &event_loop::ActiveEventLoop) + ?Sized,
    {
        if self.input.mouse_inside {
            return;
        }
        self.input.mouse_inside = true;
        self.window_target.p.shared.lock().invalidate_cursor();
        self.emit_window_event(
            self.current_window,
            event::WindowEvent::CursorEntered { device_id: crate::event::DeviceId(device_id) },
            event_handler,
        );
    }

    fn emit_ime_key<F>(&mut self, keycode: Keycode, is_synthetic: bool, event_handler: &mut F)
    where
        F: FnMut(event::Event<T>, &event_loop::ActiveEventLoop) + ?Sized,
    {
        for state in [ElementState::Pressed, ElementState::Released] {
            self.emit_key_event(
                keycode,
                state,
                DeviceId::dummy(),
                false,
                is_synthetic,
                event_handler,
            );
        }
    }

    fn emit_key_event<F>(
        &mut self,
        keycode: Keycode,
        state: ElementState,
        device_id: DeviceId,
        repeat: bool,
        is_synthetic: bool,
        event_handler: &mut F,
    ) where
        F: FnMut(event::Event<T>, &event_loop::ActiveEventLoop) + ?Sized,
    {
        self.emit_key_event_with_unicode(
            keycode,
            state,
            device_id,
            repeat,
            is_synthetic,
            None,
            event_handler,
        );
    }

    fn sync_key_modifiers<F>(
        &mut self,
        key: &KeyboardEventData,
        state: ElementState,
        event_handler: &mut F,
    ) -> bool
    where
        F: FnMut(event::Event<T>, &event_loop::ActiveEventLoop) + ?Sized,
    {
        let held = self.input.pressed_keys.contains(&key.code);
        if let Some(pressed) = &key.pressed_keys {
            self.input.pressed_keys.clone_from(pressed);
        }
        match state {
            ElementState::Pressed => {
                if !self.input.pressed_keys.contains(&key.code) {
                    self.input.pressed_keys.push(key.code);
                }
            },
            ElementState::Released => {
                self.input.pressed_keys.retain(|code| *code != key.code);
            },
        }
        if key.code == Keycode::CapsLock && state.is_pressed() && !held {
            self.input.caps_lock = !self.input.caps_lock;
        }
        if key.code == Keycode::NumLock && state.is_pressed() && !held {
            self.input.num_lock = !self.input.num_lock;
        }
        if let Some(caps_lock) = key.caps_lock {
            self.input.caps_lock = caps_lock;
        }
        if let Some(num_lock) = key.num_lock {
            self.input.num_lock = num_lock;
        }

        let before_state = self.input.modifiers;
        let before_keys = self.input.modifier_keys;
        if key.pressed_keys.is_some() {
            self.input.modifiers = ModifiersState::empty();
            self.input.modifier_keys = ModifiersKeys::empty();
            let pressed = self.input.pressed_keys.clone();
            for code in pressed {
                let _ = self.update_modifiers(code, ElementState::Pressed);
            }
        } else {
            let _ = self.update_modifiers(key.code, state);
        }
        if before_state != self.input.modifiers || before_keys != self.input.modifier_keys {
            self.emit_window_event(
                self.current_window,
                event::WindowEvent::ModifiersChanged(Modifiers {
                    state: self.input.modifiers,
                    pressed_mods: self.input.modifier_keys,
                }),
                event_handler,
            );
        }
        held && state.is_pressed()
    }

    #[allow(clippy::too_many_arguments)]
    fn emit_key_event_with_unicode<F>(
        &mut self,
        keycode: Keycode,
        state: ElementState,
        device_id: DeviceId,
        repeat: bool,
        is_synthetic: bool,
        unicode: Option<char>,
        event_handler: &mut F,
    ) where
        F: FnMut(event::Event<T>, &event_loop::ActiveEventLoop) + ?Sized,
    {
        if let Some(modifiers) = self.update_modifiers(keycode, state) {
            self.emit_window_event(
                self.current_window,
                event::WindowEvent::ModifiersChanged(modifiers),
                event_handler,
            );
        }

        let physical_key = keycodes::to_physical_key(keycode);
        let key_without_modifiers = keycodes::to_logical(keycode);
        let logical_key = keycodes::resolve_logical_key(
            keycode,
            unicode,
            self.input.modifiers.shift_key(),
            self.input.caps_lock,
            self.input.num_lock,
        );
        let text = keycodes::resolve_key_text(&logical_key, state, self.input.modifiers, unicode);
        if !is_synthetic {
            if state.is_pressed() {
                if let Some(slot) =
                    self.input.delivered_keys.iter_mut().find(|(code, _)| *code == keycode)
                {
                    slot.1 = logical_key.clone();
                } else {
                    self.input.delivered_keys.push((keycode, logical_key.clone()));
                }
            } else {
                self.input.delivered_keys.retain(|(code, _)| *code != keycode);
            }
        }
        self.emit_window_event(
            self.current_window,
            event::WindowEvent::KeyboardInput {
                device_id: crate::event::DeviceId(device_id),
                event: KeyEvent {
                    state,
                    physical_key,
                    logical_key,
                    location: keycodes::to_location(keycode),
                    repeat,
                    text: text.clone(),
                    platform_specific: KeyEventExtra {
                        text_with_all_modifiers: text,
                        key_without_modifiers,
                    },
                },
                is_synthetic,
            },
            event_handler,
        );
    }

    fn update_modifiers(&mut self, keycode: Keycode, state: ElementState) -> Option<Modifiers> {
        let (state_flag, key_flag) = match keycode {
            Keycode::ShiftLeft => (ModifiersState::SHIFT, ModifiersKeys::LSHIFT),
            Keycode::ShiftRight => (ModifiersState::SHIFT, ModifiersKeys::RSHIFT),
            Keycode::AltLeft => (ModifiersState::ALT, ModifiersKeys::LALT),
            Keycode::AltRight => (ModifiersState::ALT, ModifiersKeys::RALT),
            Keycode::CtrlLeft => (ModifiersState::CONTROL, ModifiersKeys::LCONTROL),
            Keycode::CtrlRight => (ModifiersState::CONTROL, ModifiersKeys::RCONTROL),
            Keycode::MetaLeft => (ModifiersState::SUPER, ModifiersKeys::LSUPER),
            Keycode::MetaRight => (ModifiersState::SUPER, ModifiersKeys::RSUPER),
            _ => return None,
        };
        let before_state = self.input.modifiers;
        let before_keys = self.input.modifier_keys;
        if state.is_pressed() {
            self.input.modifiers.insert(state_flag);
            self.input.modifier_keys.insert(key_flag);
        } else {
            self.input.modifier_keys.remove(key_flag);
            let still_pressed = match state_flag {
                ModifiersState::SHIFT => self
                    .input
                    .modifier_keys
                    .intersects(ModifiersKeys::LSHIFT | ModifiersKeys::RSHIFT),
                ModifiersState::ALT => {
                    self.input.modifier_keys.intersects(ModifiersKeys::LALT | ModifiersKeys::RALT)
                },
                ModifiersState::CONTROL => self
                    .input
                    .modifier_keys
                    .intersects(ModifiersKeys::LCONTROL | ModifiersKeys::RCONTROL),
                ModifiersState::SUPER => self
                    .input
                    .modifier_keys
                    .intersects(ModifiersKeys::LSUPER | ModifiersKeys::RSUPER),
                _ => false,
            };
            if !still_pressed {
                self.input.modifiers.remove(state_flag);
            }
        }
        (before_state != self.input.modifiers || before_keys != self.input.modifier_keys).then_some(
            Modifiers { state: self.input.modifiers, pressed_mods: self.input.modifier_keys },
        )
    }

    pub fn run<F>(mut self, event_handler: F) -> Result<(), EventLoopError>
    where
        F: FnMut(event::Event<T>, &event_loop::ActiveEventLoop),
    {
        let openharmony_app = self.openharmony_app.clone();
        let event_handler_cell: Box<dyn FnMut(event::Event<T>, &event_loop::ActiveEventLoop)> =
            Box::new(event_handler);
        // SAFETY: The event loop callback is owned by the Ability on the UI thread and dropped on
        // exit.
        let mut handler_opt: Option<
            Box<dyn FnMut(event::Event<T>, &event_loop::ActiveEventLoop) + 'static>,
        > = Some(unsafe { std::mem::transmute(event_handler_cell) });

        let wake_app = openharmony_app.clone();
        openharmony_app.run_loop(move |event| {
            // Ends the wake turn even if the handler unwinds, so `in_turn` can never stick.
            struct WakeTurn<'a> {
                wake: Arc<main_wake::MainWake>,
                app: &'a OpenHarmonyApp,
                closing: bool,
            }
            impl Drop for WakeTurn<'_> {
                fn drop(&mut self) {
                    frame::end_wake_turn(&self.wake, self.app, !self.closing);
                }
            }
            let wake = self.window_target.p.main_wake.clone();
            wake.begin_turn();
            let mut turn = WakeTurn { wake, app: &wake_app, closing: false };
            let destroyed = matches!(event, MainEvent::Destroy);
            if let Some(handler) = handler_opt.as_mut() {
                self.single_iteration(event, &mut **handler);
            }
            if (destroyed || self.window_target.p.exiting()) && handler_opt.take().is_some() {
                self.qos.set(false);
                if !destroyed {
                    let bridge = self.openharmony_app.bridge();
                    task::spawn(async move {
                        use plugins::app_control::{
                            AppControlBridgePlugin, TerminateRequest, TerminateResponse,
                        };
                        let result = async {
                            bridge?
                                .call_sync_from_worker::<
                                    AppControlBridgePlugin,
                                    TerminateRequest,
                                    TerminateResponse,
                                >("terminate", TerminateRequest { code: 0 })
                                .await
                        }
                        .await;
                        if let Err(error) = result {
                            warn!("OHOS terminate: {error}");
                        }
                    });
                }
            }
            turn.closing = destroyed || handler_opt.is_none();
        });
        Ok(())
    }

    pub fn run_on_demand<F>(&mut self, _event_handler: F) -> Result<(), EventLoopError>
    where
        F: FnMut(event::Event<T>, &event_loop::ActiveEventLoop),
    {
        Err(EventLoopError::NotSupported(error::NotSupportedError::new()))
    }

    pub fn pump_events<F>(&mut self, _timeout: Option<Duration>, _event_handler: F) -> PumpStatus
    where
        F: FnMut(event::Event<T>, &event_loop::ActiveEventLoop),
    {
        warn!("pump_events is not supported by the callback-driven OHOS Ability lifecycle");
        if self.window_target.p.exiting() {
            PumpStatus::Exit(0)
        } else {
            PumpStatus::Continue
        }
    }

    fn sync_frame_delivery(&self) {
        for (id, shared) in self.registered_windows() {
            let needed = {
                let state = shared.lock();
                state.presentable() && state.redraw_pending
            };
            shared.frame.invalidate_delivery();
            shared.frame.sync_delivery(&self.openharmony_app, id.into_raw() as i64, needed);
        }
    }

    fn registered_windows(&self) -> Vec<(WindowId, Arc<SharedWindowState>)> {
        let mut windows: Vec<_> = self
            .window_target
            .p
            .windows
            .lock()
            .unwrap()
            .iter()
            .map(|(id, shared)| (*id, shared.clone()))
            .collect();
        windows.sort_by_key(|(id, _)| id.into_raw());
        windows
    }

    fn request_window_redraw(&self, id: WindowId) {
        let shared = self.window_target.p.windows.lock().unwrap().get(&id).cloned();
        if let Some(shared) = shared {
            shared.request_redraw();
        }
    }

    fn clear_window_input<F>(&mut self, id: WindowId, event_handler: &mut F)
    where
        F: FnMut(event::Event<T>, &event_loop::ActiveEventLoop) + ?Sized,
    {
        let released = if self.current_window == id {
            Some(ReleasedPointers::take_from(&mut std::mem::take(&mut self.input)))
        } else {
            self.input_states.get_mut(&id).map(ReleasedPointers::take_from)
        };
        self.input_states.remove(&id);
        let shared = self.window_target.p.windows.lock().unwrap().get(&id).cloned();
        if let Some(shared) = shared {
            shared.release_cursor_grab();
        }
        if let Some(released) = released {
            self.emit_released_pointers(id, released, event_handler);
        }
    }

    /// Delivers synthetic `Touch(Cancelled)` / `MouseInput(Released)` for contacts that were
    /// cleared without a native release, so applications never keep a stuck press.
    fn emit_released_pointers<F>(
        &mut self,
        id: WindowId,
        released: ReleasedPointers,
        event_handler: &mut F,
    ) where
        F: FnMut(event::Event<T>, &event_loop::ActiveEventLoop) + ?Sized,
    {
        if !self.window_target.p.owns(id) {
            return;
        }
        for (raw_finger_id, finger) in released.fingers {
            self.emit_window_event(
                id,
                event::WindowEvent::Touch(Touch {
                    device_id: crate::event::DeviceId(finger.device_id),
                    phase: TouchPhase::Cancelled,
                    location: finger.location,
                    force: None,
                    id: u64::try_from(raw_finger_id).unwrap_or(0),
                }),
                event_handler,
            );
        }
        let device_id = released.mouse_device_id.unwrap_or_else(DeviceId::dummy);
        for button in released.mouse_buttons {
            self.emit_window_event(
                id,
                event::WindowEvent::MouseInput {
                    device_id: crate::event::DeviceId(device_id),
                    state: ElementState::Released,
                    button: map_mouse_button(button),
                },
                event_handler,
            );
        }
    }

    fn close_window<F>(&mut self, id: WindowId, event_handler: &mut F)
    where
        F: FnMut(event::Event<T>, &event_loop::ActiveEventLoop) + ?Sized,
    {
        let shared = self.window_target.p.windows.lock().unwrap().get(&id).cloned();
        let Some(shared) = shared else {
            return;
        };
        let dropped_tasks = {
            let mut state = shared.lock();
            if state.lifecycle.closed {
                return;
            }
            state.lifecycle.closed = true;
            state.deferred_dropped = false;
            let dropped_tasks = state.deferred_tasks.take();
            state.lifecycle.surface_available = false;
            state.dragging = None;
            state.move_request.cancel();
            state.clear_ime_reset_state();
            shared.sync_active(&state);
            dropped_tasks
        };
        drop(dropped_tasks);
        shared.frame.detach_surface();
        self.window_target.p.close_handlers.borrow_mut().remove(&id);
        self.window_target.p.drag_drop.lock().unwrap().discard_window(crate::window::WindowId(id));
        shared.geometry.cancel();
        drag_drop::cancel_outgoing(Some(crate::window::WindowId(id)));
        self.clear_window_input(id, event_handler);
        self.emit_window_event(id, event::WindowEvent::Destroyed, event_handler);
        self.window_target.p.windows.lock().unwrap().remove(&id);
    }

    #[cold]
    fn report_callback_panic(payload: Box<dyn std::any::Any + Send>) {
        // Dropping a custom panic payload can panic again. Never unwind back into the Ability.
        if let Err(secondary) = catch_unwind(AssertUnwindSafe(move || {
            let message = payload
                .downcast_ref::<&str>()
                .copied()
                .or_else(|| payload.downcast_ref::<String>().map(String::as_str))
                .unwrap_or("non-string panic payload");
            warn!("OHOS event callback panicked: {message}");
        })) {
            std::mem::forget(secondary);
        }
    }

    fn single_iteration<F>(&mut self, event: MainEvent<'_>, handler: &mut F)
    where
        F: FnMut(event::Event<T>, &event_loop::ActiveEventLoop) + ?Sized,
    {
        // The Ability calls us after run() returns. Contain each application panic at dispatch
        // so IME restoration, close decisions and queued events still finish in this turn.
        let event_handler = &mut |event, target: &event_loop::ActiveEventLoop| {
            if let Err(payload) = catch_unwind(AssertUnwindSafe(|| handler(event, target))) {
                Self::report_callback_panic(payload);
            }
        };

        if self.window_target.p.exiting() {
            self.shutdown(event_handler);
            return;
        }
        let id = match &event {
            MainEvent::WindowDestroy { window_id }
            | MainEvent::WindowResize { window_id, .. }
            | MainEvent::GainedFocus { window_id }
            | MainEvent::LostFocus { window_id }
            | MainEvent::WindowFocusChanged { window_id, .. }
            | MainEvent::WindowCloseRequested { window_id }
            | MainEvent::WindowStatusChanged { window_id, .. }
            | MainEvent::TextInputReadyChanged { window_id, .. }
            | MainEvent::SubWindowInput { window_id, .. }
            | MainEvent::SubWindowRedraw { window_id, .. } => *window_id,
            MainEvent::SubWindowSurfaceCreate(id)
            | MainEvent::SubWindowSurfaceDestroy(id)
            | MainEvent::SubWindowClosed(id) => *id,
            MainEvent::ContentRectChange(content) => content.window_id,
            MainEvent::AvoidAreaChange(info) => info.window_id,
            _ => 0,
        };
        let id = WindowId::from_raw(id as usize);
        let shared = self.window_target.p.windows.lock().unwrap().get(&id).cloned();
        if let Some(shared) = shared {
            if self.current_window != id {
                let old_input = std::mem::take(&mut self.input);
                if self.window_target.p.windows.lock().unwrap().contains_key(&self.current_window) {
                    self.input_states.insert(self.current_window, old_input);
                }
                self.input = self.input_states.remove(&id).unwrap_or_default();
            }
            self.current_window = id;
            self.window_target.p.shared = shared;
        }

        let user_turn = matches!(&event, MainEvent::UserEvent);
        let fallback_tick = match &event {
            MainEvent::WindowRedraw(_) | MainEvent::SubWindowRedraw { .. } => Some(id),
            _ => None,
        };
        let cause = if self.loop_running {
            start_cause(self.window_target.p.control_flow(), self.wait_started)
        } else {
            self.loop_running = true;
            StartCause::Init
        };
        event_handler(event::Event::NewEvents(cause), &self.window_target);
        if !self.window_target.p.owns(GLOBAL_WINDOW) {
            let root = self.window_target.p.windows.lock().unwrap().get(&GLOBAL_WINDOW).cloned();
            if let Some(root) = root {
                let mut state = root.lock();
                if state.lifecycle.dropped_by_app && !state.lifecycle.closed {
                    state.lifecycle.closed = true;
                    drop(state);
                    self.window_target.p.close_handlers.borrow_mut().remove(&GLOBAL_WINDOW);
                    self.clear_window_input(GLOBAL_WINDOW, event_handler);
                    self.emit_window_event(
                        GLOBAL_WINDOW,
                        event::WindowEvent::Destroyed,
                        event_handler,
                    );
                }
            }
        }
        let deferred_dropped: Vec<WindowId> = self
            .registered_windows()
            .into_iter()
            .filter_map(|(id, shared)| {
                (id != GLOBAL_WINDOW && shared.lock().deferred_dropped).then_some(id)
            })
            .collect();
        for dropped_id in deferred_dropped {
            self.close_window(dropped_id, event_handler);
        }

        let registered = self.window_target.p.windows.lock().unwrap().contains_key(&id);
        if registered
            || matches!(
                &event,
                MainEvent::ConfigChanged(_)
                    | MainEvent::Start
                    | MainEvent::Stop
                    | MainEvent::Resume(_)
                    | MainEvent::Destroy
                    | MainEvent::PrepareToTerminate { .. }
                    | MainEvent::WindowCloseRequested { .. }
                    | MainEvent::WindowStatusChanged { .. }
                    | MainEvent::LowMemory
                    | MainEvent::UserEvent
                    | MainEvent::NewWant { .. }
                    | MainEvent::Pause
                    | MainEvent::Create
                    | MainEvent::WindowCreate
                    | MainEvent::SaveState(_)
            )
        {
            self.handle_main_event(event, event_handler);
        }
        for (id, shared) in self.registered_windows() {
            let requested = {
                let mut state = shared.lock();
                std::mem::take(&mut state.close_requested)
                    && !state.lifecycle.dropped_by_app
                    && !state.lifecycle.closed
            };
            if requested && self.window_target.p.owns(id) {
                self.emit_window_event(id, event::WindowEvent::CloseRequested, event_handler);
            }
            loop {
                let next_event = {
                    let mut state = shared.lock();
                    if state.can_reset_ime() {
                        state.pending_ime_events.pop_front()
                    } else {
                        state.pending_ime_events.clear();
                        None
                    }
                };
                let Some(next_event) = next_event else {
                    break;
                };
                self.emit_window_event(id, next_event, event_handler);
            }
        }
        while let Ok(user_event) = self.user_events_receiver.try_recv() {
            event_handler(event::Event::UserEvent(user_event), &self.window_target);
        }
        drag_drop::drain_outgoing();
        if events::take_pending() {
            self.request_window_redraw(GLOBAL_WINDOW);
        }
        for (id, shared) in self.registered_windows() {
            let fallback = {
                let mut state = shared.lock();
                (std::mem::take(&mut state.display_dirty)
                    && !state.lifecycle.closed
                    && !state.lifecycle.dropped_by_app)
                    .then_some(state.display_id)
            };
            if let Some(fallback) = fallback {
                self.update_display(id, &shared, fallback, event_handler);
            }
        }
        let windows = self.registered_windows();
        if !self.window_target.p.exiting() {
            for (id, shared) in &windows {
                let id = *id;
                let (redraw, display_id, pending_frame, wants_redraw) = {
                    let mut state = shared.lock();
                    let display_id = state.display_id;
                    let wants_redraw = self.window_target.p.owns(id)
                        && state.presentable()
                        && state.redraw_pending;
                    let (tick, pending_frame) = if !wants_redraw {
                        if user_turn {
                            shared.frame.defer_pending(Instant::now());
                        }
                        (false, None)
                    } else if shared.frame.healthy() {
                        if let Some(frame) = shared.frame.take_pending_for_redraw(Instant::now()) {
                            (true, Some(frame))
                        } else {
                            shared.frame.request_frame();
                            (false, None)
                        }
                    } else {
                        (fallback_tick == Some(id), None)
                    };
                    let occluded = state.occluded();
                    let privacy_pending = state.privacy_pending;
                    let WindowState { lifecycle, redraw_pending, .. } = &mut *state;
                    (
                        lifecycle.take_redraw(tick, occluded, privacy_pending, redraw_pending),
                        display_id,
                        pending_frame,
                        wants_redraw,
                    )
                };
                if user_turn || wants_redraw {
                    shared.frame.sync_delivery(
                        &self.openharmony_app,
                        id.into_raw() as i64,
                        wants_redraw,
                    );
                }
                if redraw {
                    self.qos.set(true);
                    let vsync_ts = pending_frame.map_or(0, |f| f.vsync_timestamp_ns);
                    shared.frame.begin_redraw(vsync_ts, || monitor::refresh_rate_hz(display_id));
                    self.emit_window_event(id, event::WindowEvent::RedrawRequested, event_handler);
                    let mut state = shared.lock();
                    if state.presentable() && state.resize_settle.active(Instant::now()) {
                        state.redraw_pending = true;
                    }
                    // Arm the next VSync only now that the frame is done (see `begin_redraw`).
                    if state.presentable() && state.redraw_pending && shared.frame.healthy() {
                        shared.frame.request_frame();
                    }
                }
            }
        }
        event_handler(event::Event::AboutToWait, &self.window_target);
        if self.window_target.p.exiting() {
            self.shutdown(event_handler);
            return;
        }
        self.wait_started = Instant::now();
        let mut boost_deadline: Option<Instant> = None;
        for (_, shared) in &windows {
            let display_id = shared.lock().display_id;
            if let Some(deadline) = shared
                .frame
                .refresh_boost_cooldown(self.wait_started, || monitor::refresh_rate_hz(display_id))
            {
                boost_deadline = Some(match boost_deadline {
                    Some(current) => current.min(deadline),
                    None => deadline,
                });
            }
        }
        if boost_deadline.is_none() {
            self.qos.set(false);
        }
        let presentable = windows
            .into_iter()
            .find(|(id, shared)| self.window_target.p.owns(*id) && shared.lock().presentable());
        use control_flow::{control_flow_action, Action, ControlFlow as Policy};
        let flow = match self.window_target.p.control_flow() {
            ControlFlow::Wait => Policy::Wait,
            ControlFlow::WaitUntil(deadline) => Policy::WaitUntil(deadline),
            ControlFlow::Poll => Policy::Poll,
        };
        match control_flow_action(flow, self.wait_started, presentable.is_some()) {
            Action::Wait => self.timer.set_deadline(boost_deadline),
            Action::Deadline(deadline) => {
                let target = match boost_deadline {
                    Some(boost) => deadline.min(boost),
                    None => deadline,
                };
                self.timer.set_deadline(Some(target));
            },
            Action::Wake => {
                self.timer.set_deadline(None);
                self.window_target.p.main_wake.notify();
            },
            Action::Frame => {
                self.timer.set_deadline(None);
                if let Some((_, shared)) = presentable {
                    let state = shared.lock();
                    if state.presentable() {
                        shared.frame.request_frame();
                    }
                }
            },
        }
    }

    fn handle_main_event<F>(&mut self, event: MainEvent<'_>, event_handler: &mut F)
    where
        F: FnMut(event::Event<T>, &event_loop::ActiveEventLoop) + ?Sized,
    {
        match event {
            MainEvent::SurfaceCreate => self.surface_created(event_handler),
            MainEvent::SurfaceDestroy => self.surface_destroyed(event_handler, false),
            MainEvent::WindowResize { size, .. } => {
                self.update_surface_size(physical_size(size.width, size.height), event_handler)
            },
            MainEvent::WindowRedraw(_) => {},
            MainEvent::ContentRectChange(content) => {
                let position = PhysicalPosition::new(content.rect.left, content.rect.top);
                let outer_size = physical_size(content.rect.width, content.rect.height);
                let (moved, resized) = {
                    let mut state = self.window_target.p.shared.lock();
                    let moved = state.position != position;
                    let resized = state.outer_size != outer_size;
                    state.position = position;
                    state.outer_size = outer_size;
                    if resized {
                        state.resize_settle.extend(Instant::now());
                    }
                    (moved, resized)
                };
                if moved && self.window_target.p.owns(self.current_window) {
                    if monitor::has_multiple() {
                        let shared = self.window_target.p.shared.clone();
                        let previous = shared.lock().display_id;
                        self.update_display(self.current_window, &shared, previous, event_handler);
                    }
                    let origin = self.window_target.p.shared.lock().parent_origin();
                    self.emit_window_event(
                        self.current_window,
                        event::WindowEvent::Moved(placement::relative(origin, position)),
                        event_handler,
                    );
                }
                if resized {
                    self.window_target.p.shared.request_redraw();
                }
            },
            MainEvent::AvoidAreaChange(info) => {
                self.request_window_redraw(WindowId::from_raw(info.window_id as usize))
            },
            MainEvent::KeyboardEvent(_) => self.request_window_redraw(GLOBAL_WINDOW),
            MainEvent::TextInputReadyChanged { window_id, ready } => {
                let id = WindowId::from_raw(window_id as usize);
                // User callbacks may reenter create_window and lock the registry.
                let shared = self.window_target.p.windows.lock().unwrap().get(&id).cloned();
                if let Some(shared) = shared {
                    if ready {
                        let attach = {
                            let state = shared.lock();
                            state.ime_enabled() && state.focused
                        };
                        if attach {
                            let attached = shared.show_ime(
                                &self.openharmony_app,
                                window_id,
                                "after TextInputReadyChanged",
                            );
                            shared.lock().ime_reattach_needed = !attached;
                        }
                    } else {
                        let (was_enabled, had_preedit) = {
                            let mut state = shared.lock();
                            let was_enabled = state.ime_allowed;
                            let had_preedit = state.ime_preedit_active;
                            if was_enabled {
                                state.ime_reattach_needed = true;
                            }
                            state.clear_ime_reset_state();
                            state.ime_edits.clear();
                            (was_enabled, had_preedit)
                        };
                        if had_preedit {
                            self.emit_window_event(
                                id,
                                event::WindowEvent::Ime(Ime::Preedit(String::new(), None)),
                                event_handler,
                            );
                        }
                        if was_enabled {
                            self.emit_window_event(
                                id,
                                event::WindowEvent::Ime(Ime::Disabled),
                                event_handler,
                            );
                        }
                    }
                }
            },
            MainEvent::WindowFocusChanged { focused, .. } => {
                self.update_focus(focused, event_handler)
            },
            MainEvent::GainedFocus { .. } => self.update_focus(true, event_handler),
            MainEvent::LostFocus { .. } => self.update_focus(false, event_handler),
            MainEvent::WindowCloseRequested { window_id } => {
                let id = WindowId::from_raw(window_id as usize);
                let alive =
                    self.window_target.p.windows.lock().unwrap().get(&id).cloned().is_some_and(
                        |shared| {
                            let state = shared.lock();
                            self.window_target.p.owns(id)
                                && !state.lifecycle.dropped_by_app
                                && !state.lifecycle.closed
                        },
                    );
                if alive {
                    self.emit_window_event(id, event::WindowEvent::CloseRequested, event_handler);
                }
            },
            MainEvent::WindowStatusChanged { window_id, status } => {
                let Some(status) = window_status::window_status(status) else {
                    warn!("Ignoring invalid OHOS window status: {status}");
                    return;
                };
                let id = WindowId::from_raw(window_id as usize);
                let shared = self.window_target.p.windows.lock().unwrap().get(&id).cloned();
                if let Some(shared) = shared {
                    let (changed, occluded, restored) = {
                        let mut state = shared.lock();
                        let old_occluded = state.occluded();
                        let restored = state.minimized && !status.minimized;
                        state.minimized = status.minimized;
                        state.maximized = status.maximized;
                        if status.fullscreen {
                            state.fullscreen.get_or_insert(Fullscreen::Borderless(None));
                        } else {
                            state.fullscreen = None;
                        }
                        shared.sync_active(&state);
                        (old_occluded != state.occluded(), state.occluded(), restored)
                    };
                    if changed && self.window_target.p.owns(id) {
                        self.emit_window_event(
                            id,
                            event::WindowEvent::Occluded(occluded),
                            event_handler,
                        );
                    }
                    if restored {
                        shared.request_redraw();
                    }
                }
            },
            MainEvent::ConfigChanged(configuration) => {
                self.update_configuration(&configuration, event_handler)
            },
            MainEvent::LowMemory => {
                event_handler(event::Event::MemoryWarning, &self.window_target);
            },
            MainEvent::Start => self.update_visibility(true, event_handler),
            MainEvent::Resume(_) => {
                self.update_visibility(true, event_handler);
                if self.surface_available {
                    self.ensure_resumed(event_handler);
                }
            },
            MainEvent::Pause => trace!("OHOS Ability paused"),
            MainEvent::Stop => {
                self.update_visibility(false, event_handler);
            },
            MainEvent::WindowDestroy { window_id } => {
                let id = WindowId::from_raw(window_id as usize);
                if id == GLOBAL_WINDOW {
                    if self.window_target.p.owns(GLOBAL_WINDOW) {
                        self.emit_window_event(
                            id,
                            event::WindowEvent::CloseRequested,
                            event_handler,
                        );
                    }
                } else {
                    self.close_window(id, event_handler);
                }
            },
            MainEvent::PrepareToTerminate { answer } => {
                let has_root = self.window_target.p.owns(GLOBAL_WINDOW)
                    && self.window_target.p.windows.lock().unwrap().contains_key(&GLOBAL_WINDOW);
                if has_root {
                    self.emit_window_event(
                        GLOBAL_WINDOW,
                        event::WindowEvent::CloseRequested,
                        event_handler,
                    );
                }
                let has_live_windows =
                    self.window_target.p.windows.lock().unwrap().iter().any(|(&id, shared)| {
                        self.window_target.p.owns(id) && !shared.lock().lifecycle.dropped_by_app
                    });
                if !self.window_target.p.exiting() && (has_root || has_live_windows) {
                    answer.prevent();
                }
            },
            MainEvent::Destroy => self.window_target.p.exit(),
            MainEvent::Input(input_event) => {
                if self.window_target.p.owns(GLOBAL_WINDOW) {
                    self.handle_input_event(&input_event, event_handler);
                }
            },
            MainEvent::Create | MainEvent::WindowCreate | MainEvent::SaveState(_) => {},
            MainEvent::UserEvent => {},
            MainEvent::SubWindowSurfaceCreate(sub_id) => {
                if self.window_target.p.shared.lock().lifecycle.dropped_by_app {
                    return;
                }
                self.window_target.p.shared.frame.attach_surface(
                    self.openharmony_app.native_window_for(sub_id).map(|w| w.raw()),
                );
                {
                    let mut state = self.window_target.p.shared.lock();
                    state.lifecycle.surface_available = true;
                    state.resize_settle.extend(Instant::now());
                    state.invalidate_cursor();
                    self.window_target.p.shared.sync_active(&state);
                }
                self.sync_frame_delivery();
                self.synchronize_window_state();
                if self.resumed {
                    event_handler(event::Event::Resumed, &self.window_target);
                }
                let size = self.window_target.p.shared.lock().surface_size;
                self.emit_window_event(
                    self.current_window,
                    event::WindowEvent::Resized(size),
                    event_handler,
                );
                self.window_target.p.shared.request_redraw();
            },
            MainEvent::SubWindowInput { event, .. } => {
                self.handle_input_event(&event, event_handler)
            },
            MainEvent::SubWindowRedraw { .. } => {},
            MainEvent::SubWindowSurfaceDestroy(_) => {
                let id = self.current_window;
                let shared = self.window_target.p.shared.clone();
                let dropped = {
                    let mut state = shared.lock();
                    state.lifecycle.surface_available = false;
                    state.surface_size = PhysicalSize::new(0, 0);
                    state.dragging = None;
                    state.move_request.cancel();
                    state.clear_ime_reset_state();
                    shared.sync_active(&state);
                    state.lifecycle.dropped_by_app
                };
                shared.geometry.cancel();
                drag_drop::cancel_outgoing(Some(crate::window::WindowId(id)));
                self.window_target
                    .p
                    .drag_drop
                    .lock()
                    .unwrap()
                    .discard_window(crate::window::WindowId(id));
                self.clear_window_input(id, event_handler);
                if dropped {
                    self.close_window(id, event_handler);
                } else {
                    shared.frame.detach_surface();
                }
            },
            MainEvent::SubWindowClosed(_) => self.close_window(self.current_window, event_handler),
            MainEvent::NewWant { uri } => {
                events::emit(events::PlatformEvent::Want {
                    uri,
                    parameters: self.openharmony_app.take_want_parameters(),
                });
                self.request_window_redraw(GLOBAL_WINDOW);
            },
        }
    }

    fn surface_created<F>(&mut self, event_handler: &mut F)
    where
        F: FnMut(event::Event<T>, &event_loop::ActiveEventLoop) + ?Sized,
    {
        let uri = self.openharmony_app.take_initial_want_uri();
        let parameters = self.openharmony_app.take_want_parameters();
        self.window_target.p.shared.frame.attach_surface(
            self.openharmony_app
                .native_window_for(self.current_window.into_raw() as i64)
                .map(|w| w.raw()),
        );
        {
            let mut state = self.window_target.p.shared.lock();
            state.lifecycle.surface_available = true;
            state.resize_settle.extend(Instant::now());
            state.invalidate_cursor();
            self.window_target.p.shared.sync_active(&state);
        }
        self.sync_frame_delivery();
        self.openharmony_app.set_frame_rate(60, 120, 120);
        self.synchronize_window_state();
        let newly_available = !self.surface_available;
        self.surface_available = true;
        self.ensure_resumed(event_handler);
        self.sync_claimed_root_focus(event_handler);
        if newly_available && self.window_target.p.owns(self.current_window) {
            let size = self.window_target.p.shared.lock().surface_size;
            self.emit_window_event(
                self.current_window,
                event::WindowEvent::Resized(size),
                event_handler,
            );
        }
        self.window_target.p.shared.request_redraw();
        if !uri.is_empty() || !parameters.is_empty() {
            events::emit(events::PlatformEvent::Want { uri, parameters });
        }
    }

    fn synchronize_window_state(&self) {
        let content_rect =
            self.openharmony_app.content_rect_for(self.current_window.into_raw() as i64);
        let window_rect =
            self.openharmony_app.window_rect_for(self.current_window.into_raw() as i64);
        let surface_size = physical_size(content_rect.width, content_rect.height);
        let outer_size = physical_size(window_rect.width, window_rect.height);
        let requested = {
            let mut state = self.window_target.p.shared.lock();
            state.surface_size = surface_size;
            state.surface_position = PhysicalPosition::new(content_rect.left, content_rect.top);
            state.outer_size = nonzero_size_or(outer_size, surface_size);
            state.position = PhysicalPosition::new(window_rect.left, window_rect.top);
            state.scale_factor =
                display_scale(&self.openharmony_app, monitor::current(state.display_id).as_ref());
            let next_theme = theme(self.openharmony_app.config().color_mode);
            state.theme = next_theme;
            state.theme_sync.sync_os_theme(next_theme);
            state.pending_surface_size.take()
        };
        if let Some(size) = requested {
            self.window_target.p.shared.request_size(
                &self.openharmony_app,
                self.current_window,
                size,
            );
        }
    }

    fn shutdown<F>(&mut self, event_handler: &mut F)
    where
        F: FnMut(event::Event<T>, &event_loop::ActiveEventLoop) + ?Sized,
    {
        if self.shutdown_complete {
            return;
        }
        self.shutdown_complete = true;
        self.window_target.p.close_handlers.borrow_mut().clear();
        self.qos.set(false);
        self.timer.set_deadline(None);
        self.surface_destroyed(event_handler, true);
        let mut windows = self.registered_windows();
        windows.sort_by_key(|(id, _)| (*id == GLOBAL_WINDOW, id.into_raw()));
        for (id, shared) in windows {
            let (notify, dropped_tasks) = {
                let mut state = shared.lock();
                let notify = !state.lifecycle.closed
                    && (self.window_target.p.owns(id) || state.lifecycle.dropped_by_app);
                state.lifecycle.closed = true;
                state.deferred_dropped = false;
                let dropped_tasks = state.deferred_tasks.take();
                (notify, dropped_tasks)
            };
            drop(dropped_tasks);
            if notify {
                self.emit_window_event(id, event::WindowEvent::Destroyed, event_handler);
            }
            self.window_target.p.windows.lock().unwrap().remove(&id);
        }
        event_handler(event::Event::LoopExiting, &self.window_target);
    }

    fn surface_destroyed<F>(&mut self, event_handler: &mut F, all: bool)
    where
        F: FnMut(event::Event<T>, &event_loop::ActiveEventLoop) + ?Sized,
    {
        drag_drop::cancel_outgoing(if all {
            None
        } else {
            Some(crate::window::WindowId(GLOBAL_WINDOW))
        });
        if self.surface_available
            || (all
                && self
                    .registered_windows()
                    .iter()
                    .any(|(_, shared)| shared.lock().lifecycle.surface_available))
        {
            self.surface_available = false;
        }
        for (id, shared) in self.registered_windows() {
            if !all && id != GLOBAL_WINDOW {
                continue;
            }
            let mut state = shared.lock();
            state.lifecycle.surface_available = false;
            state.surface_size = PhysicalSize::new(0, 0);
            state.dragging = None;
            state.move_request.cancel();
            state.clear_ime_reset_state();
            shared.sync_active(&state);
            shared.geometry.cancel();
            drop(state);
            shared.frame.detach_surface();
            self.clear_window_input(id, event_handler);
        }
        self.qos.set(false);
        self.suspend(event_handler);
    }

    fn ensure_resumed<F>(&mut self, event_handler: &mut F)
    where
        F: FnMut(event::Event<T>, &event_loop::ActiveEventLoop) + ?Sized,
    {
        if !self.resumed {
            self.resumed = true;
            event_handler(event::Event::Resumed, &self.window_target);
            self.sync_claimed_root_focus(event_handler);
        }
    }

    fn sync_claimed_root_focus<F>(&self, event_handler: &mut F)
    where
        F: FnMut(event::Event<T>, &event_loop::ActiveEventLoop) + ?Sized,
    {
        if self.window_target.p.exiting()
            || !self.window_target.p.root_claimed.load(Ordering::Acquire)
        {
            return;
        }
        let Some(shared) =
            self.window_target.p.windows.lock().unwrap().get(&GLOBAL_WINDOW).cloned()
        else {
            return;
        };
        let should_emit = {
            let mut state = shared.lock();
            if state.focused && !state.focus_emitted {
                state.focus_emitted = true;
                true
            } else {
                false
            }
        };
        if should_emit {
            self.emit_window_event(GLOBAL_WINDOW, event::WindowEvent::Focused(true), event_handler);
        }
    }

    fn suspend<F>(&mut self, event_handler: &mut F)
    where
        F: FnMut(event::Event<T>, &event_loop::ActiveEventLoop) + ?Sized,
    {
        if self.resumed {
            self.resumed = false;
            event_handler(event::Event::Suspended, &self.window_target);
        }
    }

    fn update_focus<F>(&mut self, focused: bool, event_handler: &mut F)
    where
        F: FnMut(event::Event<T>, &event_loop::ActiveEventLoop) + ?Sized,
    {
        let mut changes = Vec::new();
        for (id, shared) in self.registered_windows() {
            if !focused && id != self.current_window {
                continue;
            }
            let next = focused && id == self.current_window;
            let claimed = self.resumed && self.window_target.p.owns(id);
            let (changed, emit) = {
                let mut state = shared.lock();
                let changed = state.focused != next;
                state.focused = next;
                if !next {
                    state.pending_enter = None;
                }
                let emit = if claimed {
                    if changed || (next && !state.focus_emitted) {
                        state.focus_emitted = next;
                        true
                    } else {
                        false
                    }
                } else {
                    state.focus_emitted = false;
                    false
                };
                (changed, emit)
            };
            changes.push((id, next, changed, emit));
        }
        changes.sort_by_key(|(_, focused, ..)| *focused);
        for (id, focused, changed, emit) in changes {
            let window_id = id.into_raw() as i64;
            if focused {
                if emit {
                    self.emit_window_event(id, event::WindowEvent::Focused(true), event_handler);
                }
                let shared = self.window_target.p.windows.lock().unwrap().get(&id).cloned();
                if let Some(shared) = shared {
                    shared.restore_cursor_grab();
                    let should_attach = {
                        let state = shared.lock();
                        state.ime_enabled() && (changed || state.ime_reattach_needed)
                    };
                    if should_attach && self.openharmony_app.is_text_input_ready_for(window_id) {
                        let attached =
                            shared.show_ime(&self.openharmony_app, window_id, "after focus gained");
                        shared.lock().ime_reattach_needed = !attached;
                    }
                }
            } else {
                let release = {
                    let input = if id == self.current_window {
                        Some(&mut self.input)
                    } else {
                        self.input_states.get_mut(&id)
                    };
                    input.map(|input| {
                        input.pressed_keys.clear();
                        let delivered = std::mem::take(&mut input.delivered_keys);
                        let pointers = ReleasedPointers::take_from(input);
                        input.axis_pinch_scale = None;
                        let had_modifiers =
                            !input.modifiers.is_empty() || !input.modifier_keys.is_empty();
                        input.modifiers = ModifiersState::empty();
                        input.modifier_keys = ModifiersKeys::empty();
                        (delivered, pointers, had_modifiers)
                    })
                };
                let shared = self.window_target.p.windows.lock().unwrap().get(&id).cloned();
                if let Some(shared) = shared {
                    shared.release_cursor_grab();
                }
                if emit && self.window_target.p.owns(id) {
                    if let Some((delivered, pointers, had_modifiers)) = release {
                        self.emit_released_pointers(id, pointers, event_handler);
                        for (keycode, logical_key) in delivered {
                            self.emit_window_event(
                                id,
                                event::WindowEvent::KeyboardInput {
                                    device_id: crate::event::DeviceId(DeviceId::dummy()),
                                    event: KeyEvent {
                                        state: ElementState::Released,
                                        physical_key: keycodes::to_physical_key(keycode),
                                        logical_key,
                                        location: keycodes::to_location(keycode),
                                        repeat: false,
                                        text: None,
                                        platform_specific: KeyEventExtra {
                                            text_with_all_modifiers: None,
                                            key_without_modifiers: keycodes::to_logical(keycode),
                                        },
                                    },
                                    is_synthetic: true,
                                },
                                event_handler,
                            );
                        }
                        if had_modifiers {
                            self.emit_window_event(
                                id,
                                event::WindowEvent::ModifiersChanged(Modifiers::default()),
                                event_handler,
                            );
                        }
                    }
                    self.emit_window_event(id, event::WindowEvent::Focused(false), event_handler);
                }
                if changed {
                    let shared = self.window_target.p.windows.lock().unwrap().get(&id).cloned();
                    if let Some(shared) = shared.as_ref() {
                        let mut state = shared.lock();
                        if state.ime_allowed {
                            state.ime_reattach_needed = true;
                        }
                    }
                    self.openharmony_app.hide_keyboard_for(window_id);
                }
            }
        }
    }

    fn update_visibility<F>(&self, visible: bool, event_handler: &mut F)
    where
        F: FnMut(event::Event<T>, &event_loop::ActiveEventLoop) + ?Sized,
    {
        self.window_target.p.visible.set(visible);
        for (id, shared) in self.registered_windows() {
            let (changed, occluded) = {
                let mut state = shared.lock();
                if id != GLOBAL_WINDOW && state.independent {
                    continue;
                }
                let old = state.occluded();
                state.visible = visible;
                shared.sync_active(&state);
                (old != state.occluded(), state.occluded())
            };
            if changed && self.window_target.p.owns(id) {
                self.emit_window_event(id, event::WindowEvent::Occluded(occluded), event_handler);
            }
            if visible {
                shared.request_redraw();
            }
        }
    }

    fn update_surface_size<F>(&self, size: PhysicalSize<u32>, event_handler: &mut F)
    where
        F: FnMut(event::Event<T>, &event_loop::ActiveEventLoop) + ?Sized,
    {
        let content_rect =
            self.openharmony_app.content_rect_for(self.current_window.into_raw() as i64);
        let size = nonzero_size_or(physical_size(content_rect.width, content_rect.height), size);
        let changed = {
            let mut state = self.window_target.p.shared.lock();
            let changed = state.surface_size != size;
            state.surface_size = size;
            state.surface_position = PhysicalPosition::new(content_rect.left, content_rect.top);
            if changed {
                state.resize_settle.extend(Instant::now());
            }
            if state.outer_size == PhysicalSize::new(0, 0) {
                state.outer_size = size;
            }
            changed
        };
        if changed && self.window_target.p.owns(self.current_window) {
            self.emit_window_event(
                self.current_window,
                event::WindowEvent::Resized(size),
                event_handler,
            );
        }
        self.window_target.p.shared.request_redraw();
    }

    fn update_display<F>(
        &self,
        id: WindowId,
        shared: &Arc<SharedWindowState>,
        fallback: Option<u64>,
        event_handler: &mut F,
    ) where
        F: FnMut(event::Event<T>, &event_loop::ActiveEventLoop) + ?Sized,
    {
        let real_id = shared.lock().real_window_id;
        let display = real_id.and_then(window_display).or(fallback);
        let scale_factor = display_scale(&self.openharmony_app, monitor::current(display).as_ref());
        let current_size = {
            let mut state = shared.lock();
            state.display_id = display;
            if (scale_factor - state.scale_factor).abs() <= f64::EPSILON {
                return;
            }
            state.scale_factor = scale_factor;
            state.surface_size
        };
        if !self.window_target.p.owns(id) {
            return;
        }
        let requested_size = Arc::new(Mutex::new(current_size));
        self.emit_window_event(
            id,
            event::WindowEvent::ScaleFactorChanged {
                inner_size_writer: InnerSizeWriter::new(Arc::downgrade(&requested_size)),
                scale_factor,
            },
            event_handler,
        );
        let requested = *requested_size.lock().unwrap();
        if requested != current_size && self.window_target.p.owns(id) {
            shared.request_size(&self.openharmony_app, id, requested);
        }
        shared.request_redraw();
    }

    fn update_configuration<F>(&self, configuration: &Configuration, event_handler: &mut F)
    where
        F: FnMut(event::Event<T>, &event_loop::ActiveEventLoop) + ?Sized,
    {
        monitor::invalidate();
        let theme = theme(configuration.color_mode);
        let config_display_id = u64::try_from(configuration.display_id).ok();
        for (id, shared) in self.registered_windows() {
            let old_theme = {
                let mut state = shared.lock();
                state.theme_sync.sync_os_theme(theme);
                std::mem::replace(&mut state.theme, theme)
            };
            self.update_display(id, &shared, config_display_id, event_handler);
            if !self.window_target.p.owns(id) {
                continue;
            }
            if theme != old_theme {
                if let Some(theme) = theme {
                    self.emit_window_event(
                        id,
                        event::WindowEvent::ThemeChanged(theme),
                        event_handler,
                    );
                }
            }
            shared.request_redraw();
        }
    }
}
pub struct EventLoopProxy<T: 'static> {
    user_events_sender: mpsc::Sender<T>,
    main_wake: Arc<main_wake::MainWake>,
}

impl<T: 'static> Clone for EventLoopProxy<T> {
    fn clone(&self) -> Self {
        Self {
            user_events_sender: self.user_events_sender.clone(),
            main_wake: self.main_wake.clone(),
        }
    }
}

impl<T: 'static> EventLoopProxy<T> {
    pub fn send_event(&self, event: T) -> Result<(), event_loop::EventLoopClosed<T>> {
        self.user_events_sender.send(event).map_err(|err| event_loop::EventLoopClosed(err.0))?;
        self.main_wake.notify();
        Ok(())
    }
}

pub struct ActiveEventLoop {
    // WindowCloseSubscription is UI-thread-local. Window itself is Send + Sync.
    close_handlers: RefCell<HashMap<WindowId, plugins::window::WindowCloseSubscription>>,
    pub(crate) app: OpenHarmonyApp,
    main_wake: Arc<main_wake::MainWake>,
    visible: Cell<bool>,
    control_flow: Cell<ControlFlow>,
    exit: Cell<bool>,
    shared: Arc<SharedWindowState>,
    windows: Mutex<HashMap<WindowId, Arc<SharedWindowState>>>,
    drag_drop: Arc<Mutex<drag_drop::DragDrop>>,
    device_events: Cell<DeviceEvents>,
    root_claimed: Arc<AtomicBool>,
}

impl ActiveEventLoop {
    fn owns(&self, id: WindowId) -> bool {
        id != GLOBAL_WINDOW || self.root_claimed.load(Ordering::Acquire)
    }

    pub fn create_custom_cursor(&self, source: CustomCursorSource) -> CustomCursor {
        CustomCursor { inner: PlatformCustomCursor(Arc::new(source.inner.0)) }
    }

    pub fn available_monitors(&self) -> VecDeque<MonitorHandle> {
        monitor::all()
    }

    pub fn primary_monitor(&self) -> Option<MonitorHandle> {
        monitor::primary()
    }

    #[cfg(feature = "rwh_05")]
    #[inline]
    pub fn raw_display_handle_rwh_05(&self) -> rwh_05::RawDisplayHandle {
        unreachable!("rwh_05 is not supported on OpenHarmony");
    }

    pub fn system_theme(&self) -> Option<Theme> {
        self.shared.lock().theme
    }

    pub fn listen_device_events(&self, allowed: DeviceEvents) {
        self.device_events.set(allowed);
    }

    pub fn set_control_flow(&self, control_flow: ControlFlow) {
        self.control_flow.set(control_flow)
    }

    pub fn control_flow(&self) -> ControlFlow {
        self.control_flow.get()
    }

    pub fn exit(&self) {
        self.exit.set(true)
    }

    pub fn clear_exit(&self) {
        self.exit.set(false)
    }

    pub fn exiting(&self) -> bool {
        self.exit.get()
    }

    pub(crate) fn owned_display_handle(&self) -> OwnedDisplayHandle {
        OwnedDisplayHandle
    }

    #[cfg(feature = "rwh_06")]
    #[inline]
    pub fn raw_display_handle_rwh_06(
        &self,
    ) -> Result<rwh_06::RawDisplayHandle, rwh_06::HandleError> {
        Ok(rwh_06::RawDisplayHandle::Ohos(rwh_06::OhosDisplayHandle::new()))
    }
}

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct OwnedDisplayHandle;

impl OwnedDisplayHandle {
    #[cfg(feature = "rwh_05")]
    #[inline]
    pub fn raw_display_handle_rwh_05(&self) -> rwh_05::RawDisplayHandle {
        unreachable!("rwh_05 is not supported on OpenHarmony");
    }

    #[cfg(feature = "rwh_06")]
    #[inline]
    pub fn raw_display_handle_rwh_06(
        &self,
    ) -> Result<rwh_06::RawDisplayHandle, rwh_06::HandleError> {
        Ok(rwh_06::OhosDisplayHandle::new().into())
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct PlatformSpecificWindowAttributes {
    pub(crate) independent: Option<bool>,
    pub(crate) background_color: Option<u32>,
}

pub struct Window {
    app: OpenHarmonyApp,
    main_wake: Arc<main_wake::MainWake>,
    // WindowHandle borrows this Window, while the renderer may detach sooner.
    #[cfg(feature = "rwh_06")]
    borrowed_windows: Mutex<Vec<ohos_native_window_binding::NativeWindow>>,
    shared: Arc<SharedWindowState>,
    id: WindowId,
    root_claimed: Arc<AtomicBool>,
    drag_drop: Arc<Mutex<drag_drop::DragDrop>>,
}

impl Window {
    pub(crate) fn new(
        el: &ActiveEventLoop,
        attrs: window::WindowAttributes,
    ) -> Result<Self, error::OsError> {
        #[cfg(feature = "rwh_06")]
        let (parent_id, parent) = match attrs.parent_window() {
            Some(rwh_06::RawWindowHandle::OhosNdk(handle)) => {
                let found = el
                    .windows
                    .lock()
                    .unwrap()
                    .iter()
                    .find(|(wid, _)| {
                        el.app
                            .native_window_for(wid.into_raw() as i64)
                            .is_some_and(|nw| nw.raw() == handle.native_window.as_ptr())
                    })
                    .map(|(wid, shared)| (*wid, shared.clone()));
                match found {
                    Some((wid, shared)) => (Some(wid.into_raw() as i64), Some(shared)),
                    None => {
                        return Err(os_error!(OsError::from_msg(
                            "Expected an active OHOS window from this event loop as parent",
                        )));
                    },
                }
            },
            Some(_) => {
                return Err(os_error!(OsError::from_msg(
                    "Expected an OHOS NDK window handle as parent",
                )));
            },
            None => (None, None),
        };
        #[cfg(not(feature = "rwh_06"))]
        let (parent_id, parent): (Option<i64>, Option<Arc<SharedWindowState>>) = (None, None);

        let ohos_attrs = attrs.platform_specific;
        if ohos_attrs.independent == Some(true) && parent.is_some() {
            return Err(os_error!(OsError::from_msg(
                "Independent OHOS windows cannot specify a parent window",
            )));
        }

        let root = parent.is_none() && !el.root_claimed.swap(true, Ordering::AcqRel);
        let origin = parent.as_ref().map(|p| p.lock().content_origin()).unwrap_or_default();
        let target_display = match &attrs.fullscreen {
            Some(window::Fullscreen::Borderless(Some(monitor))) if !root && parent.is_none() => {
                Some(monitor.inner.native_id())
            },
            Some(window::Fullscreen::Exclusive(mode)) if !root && parent.is_none() => {
                Some(mode.video_mode.monitor().native_id())
            },
            _ => None,
        };
        let display_id = target_display
            .or_else(|| parent.as_ref().and_then(|p| p.lock().display_id))
            .or_else(|| u64::try_from(el.app.config().display_id).ok());
        let monitor = monitor::current(display_id);
        let scale = display_scale(&el.app, monitor.as_ref());

        let (id, initial_show, independent) = if root {
            (GLOBAL_WINDOW, attrs.visible, false)
        } else {
            let create_size = attrs
                .inner_size
                .map(|s| s.to_physical::<u32>(scale))
                .filter(|s| s.width > 0 && s.height > 0)
                .map(|s| openharmony_ability::Size {
                    width: i32::try_from(s.width).unwrap_or(i32::MAX),
                    height: i32::try_from(s.height).unwrap_or(i32::MAX),
                });
            let create_position = attrs
                .position
                .map(|p| placement::absolute(origin, p.to_physical(scale)))
                .or_else(|| parent.as_ref().map(|_| origin))
                .map(|p| openharmony_ability::WindowPosition { x: p.x, y: p.y });
            let independent = ohos_attrs.independent.unwrap_or(parent.is_none());
            let initial_show = attrs.visible && (!attrs.content_protected || independent);
            let id = el
                .app
                .create_os_window(openharmony_ability::window::WindowCreateParams {
                    name: attrs.title.clone(),
                    native_module_name: el.app.module_name(),
                    display_id: target_display.and_then(|id| i64::try_from(id).ok()),
                    size: create_size,
                    position: create_position,
                    show: initial_show,
                    focus: attrs.active,
                    decorations: attrs.decorations,
                    independent,
                    transparent: attrs.transparent,
                    background_color: (!attrs.transparent)
                        .then_some(ohos_attrs.background_color)
                        .flatten(),
                    parent_window_id: parent_id,
                    ..Default::default()
                })
                .map_err(|err| os_error!(OsError::from_msg(err.to_string())))?;
            (WindowId::from_raw(id as usize), initial_show, independent)
        };
        let shared = if root {
            let existing = el.windows.lock().unwrap().get(&GLOBAL_WINDOW).cloned();
            if let Some(shared) = existing {
                let mut state = shared.lock();
                if state.lifecycle.dropped_by_app {
                    // Preserve platform facts only. Old tasks still refer to the old Arc.
                    let fresh = Arc::new(SharedWindowState::new(&el.app, 0, el.visible.get()));
                    {
                        let mut next = fresh.lock();
                        next.focused = state.focused;
                        next.scale_factor = state.scale_factor;
                        next.lifecycle.surface_available = state.lifecycle.surface_available;
                        if next.lifecycle.surface_available {
                            fresh
                                .frame
                                .attach_surface(el.app.native_window_for(0).map(|w| w.raw()));
                            next.redraw_pending = true;
                        }
                    }
                    drop(state);
                    el.windows.lock().unwrap().insert(GLOBAL_WINDOW, fresh.clone());
                    fresh
                } else {
                    state.focus_emitted = false;
                    drop(state);
                    shared
                }
            } else {
                let fresh = Arc::new(SharedWindowState::new(&el.app, 0, el.visible.get()));
                fresh.frame.sync_delivery(&el.app, 0, false);
                el.windows.lock().unwrap().insert(GLOBAL_WINDOW, fresh.clone());
                fresh
            }
        } else {
            let shared = Arc::new(SharedWindowState::new(
                &el.app,
                id.into_raw() as i64,
                independent || el.visible.get(),
            ));
            shared.frame.sync_delivery(&el.app, id.into_raw() as i64, false);
            {
                let mut state = shared.lock();
                state.parent = parent.as_ref().map(Arc::downgrade);
                state.display_id = display_id;
                state.scale_factor = scale;
                state.independent = independent;
            }
            el.windows.lock().unwrap().insert(id, shared.clone());
            shared
        };
        let window = Self {
            app: el.app.clone(),
            main_wake: el.main_wake.clone(),
            #[cfg(feature = "rwh_06")]
            borrowed_windows: Mutex::default(),
            shared,
            id,
            root_claimed: el.root_claimed.clone(),
            drag_drop: el.drag_drop.clone(),
        };
        // The host reuses the root surface, but each winit owner has a new close handler.
        let weak = Arc::downgrade(&window.shared);
        let wake = el.main_wake.clone();
        let subscription =
            plugins::window::on_window_close_requested(id.into_raw() as i64, move || {
                weak.upgrade().is_some_and(|shared| shared.request_close(&wake))
            });
        el.close_handlers.borrow_mut().insert(id, subscription);
        if !root && !attrs.visible {
            let mut state = window.shared.lock();
            state.deferred_tasks = Some(Vec::new());
            state.host_materialized = false;
        }
        window.configure(attrs, ohos_attrs, initial_show);
        Ok(window)
    }

    pub(crate) fn maybe_queue_on_main(&self, f: impl FnOnce(&Self) + Send + 'static) {
        f(self)
    }

    pub(crate) fn maybe_wait_on_main<R: Send>(&self, f: impl FnOnce(&Self) -> R + Send) -> R {
        f(self)
    }

    fn configure(
        &self,
        attrs: WindowAttributes,
        ohos_attrs: PlatformSpecificWindowAttributes,
        initial_show: bool,
    ) {
        let window = self;
        {
            let mut state = self.shared.lock();
            state.shown = attrs.visible;
            state.privacy_pending = attrs.content_protected;
            state.resizable = attrs.resizable;
            state.enabled_buttons = attrs.enabled_buttons;
            state.background_color = ohos_attrs.background_color;
            state.min_size = attrs.min_inner_size.map(|size| size.to_physical(state.scale_factor));
            state.max_size = attrs.max_inner_size.map(|size| size.to_physical(state.scale_factor));
            state.resize_increments =
                attrs.resize_increments.map(|size| size.to_physical(state.scale_factor));
            self.shared.sync_active(&state);
        }
        if attrs.content_protected {
            let show_after_privacy = self.id != GLOBAL_WINDOW && attrs.visible && !initial_show;
            let wake = self.main_wake.clone();
            window.command("protect initial content", move |client, state, id| async move {
                let res = client.set_window_privacy_mode(id, true).await;
                {
                    let mut locked = state.lock();
                    locked.privacy_pending = false;
                    state.sync_active(&locked);
                }
                wake.notify();
                if show_after_privacy {
                    client.show_window(id).await?;
                }
                res?;
                Ok(())
            });
        }
        // This bridge operation awaits WindowManager registration. The following
        // title, limits and button operations require an already registered ID.
        window.set_decorations(attrs.decorations);
        window.set_title(&attrs.title);
        window.apply_buttons(!attrs.resizable);
        window.apply_limits();
        if self.id == GLOBAL_WINDOW {
            // OHOS color mode belongs to the Ability, including its children.
            if attrs.preferred_theme.is_some() {
                window.set_theme(attrs.preferred_theme);
            }
            if !attrs.visible {
                window.set_visible(false);
            }
        }
        if attrs.window_level != WindowLevel::Normal {
            window.set_window_level(attrs.window_level);
        }
        if attrs.cursor != Cursor::default() {
            window.set_cursor(attrs.cursor);
        }
        if attrs.window_icon.is_some() {
            window.set_window_icon(attrs.window_icon.clone());
        }
        if attrs.transparent {
            window.set_transparent(true);
        } else if self.id == GLOBAL_WINDOW {
            if let Some(color) = ohos_attrs.background_color {
                window.command("window background", move |client, _, id| async move {
                    client.set_window_background_color(id, color).await
                });
            }
        }
        if attrs.blur {
            window.set_blur(true);
        }
        if attrs.maximized {
            window.set_maximized(true);
        }
        if let Some(fullscreen) = attrs.fullscreen {
            window.set_fullscreen(Some(fullscreen.into()));
        }
        let geometry_policy = window_policy::InitialGeometryPolicy::for_window(
            self.id == GLOBAL_WINDOW,
            attrs.inner_size.is_some(),
            attrs.position.is_some(),
        );
        if geometry_policy.apply_inner_size {
            if let Some(size) = attrs.inner_size {
                let _ = window.request_inner_size(size);
            }
        }
        if geometry_policy.apply_position {
            if let Some(position) = attrs.position {
                window.set_outer_position(position);
            }
        }
        window.command("resolve window id", |client, state, id| async move {
            let id = client.get_real_window_id(id).await?;
            let real_id = i32::try_from(id).ok();
            let display_id = real_id.and_then(window_display);
            let mut locked = state.lock();
            locked.real_window_id = real_id;
            if display_id.is_some() {
                locked.display_id = display_id;
            }
            Ok(())
        });
    }

    fn command<F, Fut>(&self, name: &'static str, operation: F)
    where
        F: FnOnce(plugins::window::WindowClient, Arc<SharedWindowState>, i64) -> Fut
            + Send
            + 'static,
        Fut: std::future::Future<Output = openharmony_ability::napi_ohos::Result<()>>
            + Send
            + 'static,
    {
        let client = plugins::window::WindowClient::new(&self.app);
        let state = self.shared.clone();
        let id = self.id.into_raw() as i64;
        self.shared.enqueue(async move {
            {
                let locked = state.lock();
                if locked.lifecycle.dropped_by_app || locked.lifecycle.closed {
                    return;
                }
            }
            let result = match client {
                Ok(client) => operation(client, state, id).await,
                Err(error) => Err(error),
            };
            if let Err(error) = result {
                warn!("OHOS {name}: {error}");
            }
        });
    }

    fn ensure_materialized(&self) -> bool {
        let mut state = self.shared.lock();
        self.ensure_materialized_locked(&mut state).0
    }

    fn ensure_materialized_locked(&self, state: &mut WindowState) -> (bool, bool) {
        let Some(pending) = state.deferred_tasks.take() else {
            return (false, false);
        };
        let had_deferred_minimized = std::mem::replace(&mut state.deferred_minimized, false);
        state.shown = true;
        state.redraw_pending = true;
        self.shared.sync_active(state);
        let client = plugins::window::WindowClient::new(&self.app);
        let shared = self.shared.clone();
        let id = self.id.into_raw() as i64;
        self.shared.commands.push(async move {
            {
                let locked = shared.lock();
                if locked.lifecycle.dropped_by_app || locked.lifecycle.closed {
                    return;
                }
            }
            let result = match client {
                Ok(client) => client.show_window(id).await,
                Err(error) => Err(error),
            };
            match result {
                Ok(()) => {
                    let mut locked = shared.lock();
                    locked.host_materialized = true;
                    locked.minimized = false;
                    shared.sync_active(&locked);
                },
                Err(error) => warn!("OHOS show window: {error}"),
            }
        });
        for task in pending {
            self.shared.commands.push(task);
        }
        (true, had_deferred_minimized)
    }

    fn apply_limits(&self) {
        let state = self.shared.lock();
        let min = state.min_size.unwrap_or_default();
        let max = state.max_size.unwrap_or_default();
        drop(state);
        self.command("window size limits", move |client, _, id| async move {
            client
                .set_window_limits(
                    id,
                    min.width.into(),
                    min.height.into(),
                    max.width.into(),
                    max.height.into(),
                )
                .await
        });
    }

    fn apply_buttons(&self, apply_root_resizable: bool) {
        if self.id == GLOBAL_WINDOW {
            if apply_root_resizable {
                self.command("window controls", |client, state, id| async move {
                    let resizable = state.lock().resizable;
                    let _ = client.set_resize_by_drag(id, resizable).await;
                    Ok(())
                });
            }
            return;
        }
        self.command("window controls", |client, state, id| async move {
            let (buttons, resizable) = {
                let locked = state.lock();
                (locked.enabled_buttons, locked.resizable)
            };
            let flags = i32::from(buttons.contains(WindowButtons::CLOSE))
                | (i32::from(buttons.contains(WindowButtons::MAXIMIZE)) << 1)
                | (i32::from(buttons.contains(WindowButtons::MINIMIZE)) << 2)
                | (i32::from(resizable) << 3);
            let _ = client.set_window_decoration_flags(id, flags).await;
            client.set_resize_by_drag(id, resizable).await
        });
    }

    pub fn id(&self) -> WindowId {
        self.id
    }

    pub fn primary_monitor(&self) -> Option<MonitorHandle> {
        monitor::primary()
    }

    pub fn available_monitors(&self) -> VecDeque<MonitorHandle> {
        monitor::all()
    }

    pub fn current_monitor(&self) -> Option<MonitorHandle> {
        let id = {
            let mut state = self.shared.lock();
            if state.display_id.is_none() {
                state.display_id = state.real_window_id.and_then(window_display);
            }
            state.display_id
        };
        monitor::current(id)
    }

    pub fn scale_factor(&self) -> f64 {
        self.shared.lock().scale_factor
    }

    pub fn request_redraw(&self) {
        self.shared.request_redraw();
    }

    pub fn pre_present_notify(&self) {}

    pub fn inner_position(&self) -> Result<PhysicalPosition<i32>, error::NotSupportedError> {
        Ok(self.shared.lock().surface_position)
    }

    pub fn outer_position(&self) -> Result<PhysicalPosition<i32>, error::NotSupportedError> {
        let state = self.shared.lock();
        Ok(placement::relative(state.parent_origin(), state.position))
    }

    pub fn set_outer_position(&self, position: Position) {
        let position = {
            let state = self.shared.lock();
            let offset = position.to_physical(state.scale_factor);
            placement::absolute(state.parent_origin(), offset)
        };
        self.command("move window", move |client, _, id| async move {
            client.move_window_to(id, position.x.into(), position.y.into()).await
        });
    }

    pub fn inner_size(&self) -> PhysicalSize<u32> {
        self.shared.lock().surface_size
    }

    pub fn request_inner_size(&self, size: Size) -> Option<PhysicalSize<u32>> {
        let size = size.to_physical::<u32>(self.scale_factor());
        self.shared.request_size(&self.app, self.id, size);
        None
    }

    pub fn outer_size(&self) -> PhysicalSize<u32> {
        self.shared.lock().outer_size
    }

    pub fn safe_area(&self) -> SafeAreaInsets {
        let window_id = self.id.into_raw() as i64;
        let content = self.app.content_rect_for(window_id);
        let rect = |r: Rect| (r.left, r.top, r.width, r.height);
        safe_area::compute_safe_area(
            rect(content),
            self.app.avoid_areas_for(window_id).into_iter().map(|(area_type, area)| {
                safe_area::RawAvoidArea {
                    visible: area.visible,
                    is_cutout: matches!(area_type, AvoidAreaType::Cutout),
                    is_keyboard: matches!(area_type, AvoidAreaType::Keyboard),
                    top: rect(area.top_rect),
                    left: rect(area.left_rect),
                    bottom: rect(area.bottom_rect),
                    right: rect(area.right_rect),
                }
            }),
        )
    }

    pub fn set_min_inner_size(&self, size: Option<Size>) {
        let size = size.map(|size| size.to_physical(self.scale_factor()));
        self.shared.lock().min_size = size;
        self.apply_limits();
    }

    pub fn set_max_inner_size(&self, size: Option<Size>) {
        let size = size.map(|size| size.to_physical(self.scale_factor()));
        self.shared.lock().max_size = size;
        self.apply_limits();
    }

    pub fn resize_increments(&self) -> Option<PhysicalSize<u32>> {
        self.shared.lock().resize_increments
    }

    pub fn set_resize_increments(&self, increments: Option<Size>) {
        let increments = increments.map(|size| size.to_physical(self.scale_factor()));
        self.shared.lock().resize_increments = increments;
    }

    pub fn set_title(&self, title: &str) {
        let Some(generation) = self.shared.lock().title_sync.begin(title) else {
            return;
        };
        let title = title.to_owned();
        let client = plugins::window::WindowClient::new(&self.app);
        let state = self.shared.clone();
        let id = self.id.into_raw() as i64;
        self.shared.enqueue(async move {
            {
                let locked = state.lock();
                if locked.lifecycle.dropped_by_app || locked.lifecycle.closed {
                    return;
                }
            }
            let result = match client {
                Ok(client) => client.set_window_title(id, title.clone()).await,
                Err(error) => Err(error),
            };
            let mut locked = state.lock();
            match result {
                Ok(()) => {
                    locked.title_sync.finish_ok(generation, title.clone());
                    locked.title = title;
                },
                Err(error) => {
                    locked.title_sync.finish_err(generation);
                    warn!("OHOS window title: {error}");
                },
            }
        });
    }

    pub fn set_transparent(&self, transparent: bool) {
        let color =
            if transparent { 0 } else { self.shared.lock().background_color.unwrap_or(0xff000000) };
        self.command("window background", move |client, _, id| async move {
            client.set_window_background_color(id, color).await
        });
    }

    pub fn set_background_color(&self, color: u32) {
        self.shared.lock().background_color = Some(color);
        self.command("window background", move |client, _, id| async move {
            client.set_window_background_color(id, color).await
        });
    }

    pub fn set_blur(&self, blur: bool) {
        self.command("window blur", move |client, _, id| async move {
            client.set_window_blur(id, if blur { 30.0 } else { 0.0 }).await
        });
    }

    pub fn set_visible(&self, visible: bool) {
        {
            let mut state = self.shared.lock();
            state.shown = visible;
            state.redraw_pending |= visible;
            self.shared.sync_active(&state);
            if visible {
                let (materialized, had_deferred_minimized) =
                    self.ensure_materialized_locked(&mut state);
                if materialized && !had_deferred_minimized {
                    return;
                }
            } else if state.deferred_tasks.is_some() {
                return;
            }
        }
        self.command("window visibility", move |client, state, id| async move {
            if visible {
                client.show_window(id).await?;
                let mut locked = state.lock();
                locked.minimized = false;
                state.sync_active(&locked);
                Ok(())
            } else {
                client.minimize_window(id).await
            }
        });
    }

    pub fn is_visible(&self) -> Option<bool> {
        let state = self.shared.lock();
        Some(state.visible && state.shown)
    }

    pub fn set_resizable(&self, resizable: bool) {
        self.shared.lock().resizable = resizable;
        self.apply_buttons(true);
    }

    pub fn is_resizable(&self) -> bool {
        self.shared.lock().resizable
    }

    pub fn set_enabled_buttons(&self, buttons: WindowButtons) {
        self.shared.lock().enabled_buttons = buttons;
        self.apply_buttons(false);
    }

    pub fn enabled_buttons(&self) -> WindowButtons {
        self.shared.lock().enabled_buttons
    }

    pub fn set_minimized(&self, minimized: bool) {
        {
            let mut state = self.shared.lock();
            if minimized {
                if state.deferred_tasks.is_some() {
                    state.deferred_minimized = true;
                }
            } else {
                let (materialized, had_deferred_minimized) =
                    self.ensure_materialized_locked(&mut state);
                if materialized && !had_deferred_minimized {
                    return;
                }
            }
        }
        self.command("minimize window", move |client, state, id| async move {
            if minimized {
                client.minimize_window(id).await?;
            } else {
                client.show_window(id).await?;
                let mut locked = state.lock();
                locked.minimized = false;
                state.sync_active(&locked);
            }
            Ok(())
        });
    }

    pub fn is_minimized(&self) -> Option<bool> {
        Some(self.shared.lock().minimized)
    }

    pub fn set_maximized(&self, maximized: bool) {
        self.command("maximize window", move |client, state, id| async move {
            if maximized {
                client.maximize_window(id).await?;
            } else {
                client.recover_window(id).await?;
            }
            state.lock().maximized = maximized;
            Ok(())
        });
    }

    pub fn is_maximized(&self) -> bool {
        self.shared.lock().maximized
    }

    pub fn set_fullscreen(&self, fullscreen: Option<Fullscreen>) {
        let wake = self.main_wake.clone();
        self.command("fullscreen", move |client, state, id| async move {
            let target_monitor = match &fullscreen {
                Some(Fullscreen::Borderless(Some(monitor))) => Some(monitor.clone()),
                Some(Fullscreen::Exclusive(mode)) => Some(mode.monitor()),
                _ => None,
            };
            if let Some(monitor) = target_monitor {
                let target_id = monitor.native_id();
                let (current_display, was_fullscreen, was_maximized, outer_size, surface_size) = {
                    let locked = state.lock();
                    (
                        locked.display_id,
                        locked.fullscreen.is_some(),
                        locked.maximized,
                        locked.outer_size,
                        locked.surface_size,
                    )
                };
                if current_display != Some(target_id) {
                    let size = monitor.size();
                    if let (Ok(display_id), true) =
                        (i64::try_from(target_id), size.width > 0 && size.height > 0)
                    {
                        if was_fullscreen {
                            let _ = client.set_fullscreen(id, false).await;
                        }
                        if was_maximized || client.is_window_maximized(id).await.unwrap_or(false) {
                            let _ = client.recover_window(id).await;
                        }
                        let live_bounds = client
                            .get_geometry_on_display(id)
                            .await
                            .ok()
                            .and_then(|g| {
                                u32::try_from(g.bounds.width)
                                    .ok()
                                    .zip(u32::try_from(g.bounds.height).ok())
                            })
                            .map(|(w, h)| PhysicalSize::new(w, h))
                            .unwrap_or_default();
                        let fallback = nonzero_size_or(outer_size, surface_size);
                        let existing = nonzero_size_or(live_bounds, fallback);
                        let bounds = nonzero_size_or(existing, size);
                        let width = i64::from(bounds.width.clamp(1, size.width));
                        let height = i64::from(bounds.height.clamp(1, size.height));
                        let request = plugins::window::WindowDisplayBoundsRequest {
                            window_id: id,
                            display_id,
                            x: 0,
                            y: 0,
                            width,
                            height,
                        };
                        match client.set_bounds_on_display(request).await {
                            Ok(()) => {
                                if client
                                    .get_geometry_on_display(id)
                                    .await
                                    .is_ok_and(|g| g.display_id == display_id)
                                {
                                    {
                                        let mut locked = state.lock();
                                        if locked.display_id != Some(target_id) {
                                            locked.display_id = Some(target_id);
                                            locked.display_dirty = true;
                                        }
                                    }
                                    wake.notify();
                                }
                            },
                            Err(error) => {
                                warn!("OHOS fullscreen move to display {target_id}: {error}");
                            },
                        }
                    }
                }
            }
            client.set_fullscreen(id, fullscreen.is_some()).await?;
            let mut locked = state.lock();
            locked.fullscreen = fullscreen.map(|requested| {
                let monitor = match requested {
                    Fullscreen::Borderless(Some(m)) if Some(m.native_id()) == locked.display_id => {
                        Some(m)
                    },
                    Fullscreen::Exclusive(mode)
                        if Some(mode.monitor().native_id()) == locked.display_id =>
                    {
                        Some(mode.monitor())
                    },
                    _ => None,
                };
                Fullscreen::Borderless(monitor)
            });
            Ok(())
        });
    }

    pub fn fullscreen(&self) -> Option<Fullscreen> {
        self.shared.lock().fullscreen.clone()
    }

    pub fn set_decorations(&self, decorations: bool) {
        self.command("decorations", move |client, state, id| async move {
            client.set_window_decorations(id, decorations).await?;
            state.lock().decorations = decorations;
            Ok(())
        });
    }

    pub fn is_decorated(&self) -> bool {
        self.shared.lock().decorations
    }

    pub fn set_window_level(&self, level: WindowLevel) {
        self.command("window level", move |client, _, id| async move {
            client.set_window_topmost(id, level == WindowLevel::AlwaysOnTop).await
        });
    }

    pub fn set_window_icon(&self, window_icon: Option<crate::icon::Icon>) {
        if self.id != GLOBAL_WINDOW && !self.shared.lock().independent {
            warn!("OHOS child windows share their Ability icon");
            return;
        }
        let (size, rgba) = if let Some(icon) = window_icon {
            let icon = &icon.inner;
            let size = icon.width.max(icon.height);
            if size > 1024 {
                warn!("OHOS window icon exceeds 1024 pixels");
                return;
            }
            let mut rgba = vec![0; (size * size * 4) as usize];
            let offset_x = (size - icon.width) / 2;
            let offset_y = (size - icon.height) / 2;
            for y in 0..icon.height {
                let start = ((y + offset_y) * size + offset_x) as usize * 4;
                let source = (y * icon.width) as usize * 4;
                rgba[start..start + icon.width as usize * 4]
                    .copy_from_slice(&icon.rgba[source..source + icon.width as usize * 4]);
            }
            (size, rgba)
        } else {
            (0, Vec::new())
        };
        self.command("window icon", move |client, _, id| async move {
            client
                .set_window_icon(plugins::window::WindowIconRequest { window_id: id, size, rgba })
                .await
        });
    }

    pub fn set_ime_cursor_area(&self, position: Position, size: Size) {
        use openharmony_ability::ime::Rect as ImeRect;
        let state = self.shared.lock();
        let pos = position.to_physical::<f64>(state.scale_factor);
        let sz = size.to_physical::<f64>(state.scale_factor);
        let rect = ImeRect {
            left: f64::from(state.position.x + state.surface_position.x) + pos.x,
            top: f64::from(state.position.y + state.surface_position.y) + pos.y,
            width: sz.width,
            height: sz.height,
        };
        drop(state);
        self.shared.lock().ime_cursor_area = Some((position, size));
        let window_id = self.id.into_raw() as i64;
        match self.app.with_ime_for(window_id, |ime| ime.try_update_cursor(rect)) {
            Ok(Ok(())) => {},
            Ok(Err(error)) => {
                warn!("Cannot position OHOS IME: {error}");
                if is_stale_ime_error(error.code()) {
                    self.recover_stale_ime(window_id, "on set_ime_cursor_area");
                }
            },
            Err(error) => warn!("Cannot position OHOS IME: {error}"),
        }
    }

    pub fn set_ime_allowed(&self, allowed: bool) {
        {
            let mut state = self.shared.lock();
            state.ime_allowed = allowed;
            state.ime_reattach_needed = false;
            if !allowed {
                state.clear_ime_reset_state();
            }
        }
        let window_id = self.id.into_raw() as i64;
        if allowed {
            let attached = self.shared.show_ime(&self.app, window_id, "on set_ime_allowed");
            if !attached {
                let mut state = self.shared.lock();
                if state.ime_allowed {
                    state.ime_reattach_needed = true;
                }
            }
        } else {
            hide_ime_for(&self.app, window_id);
        }
    }

    pub fn set_ime_purpose(&self, purpose: ImePurpose) {
        {
            let mut state = self.shared.lock();
            let previous = std::mem::replace(&mut state.ime_purpose, purpose);
            if ime_input_type(previous) == ime_input_type(purpose) {
                return;
            }
            state.pending_enter = None;
            if !state.ime_enabled() || !state.focused || state.ime_reattach_needed {
                return;
            }
        }
        // Changing between normal and password input can replace the system keyboard.
        // A live configuration update can leave the old editor detached on phones.
        let window_id = self.id.into_raw() as i64;
        if let Err(error) = self.app.try_detach_ime_for(window_id) {
            warn!("Cannot detach OHOS IME on purpose change: {error}");
            self.shared.lock().ime_reattach_needed = true;
            return;
        }
        let attached = self.shared.show_ime(&self.app, window_id, "on purpose change");
        self.shared.lock().ime_reattach_needed = !attached;
    }

    pub fn reset_ime(&self) {
        let _ = self.reset_ime_inner(None);
    }

    pub fn reset_ime_with_request(&self, request_id: u64) {
        let _ = self.reset_ime_inner(Some(request_id));
    }

    fn reset_ime_inner(&self, request_id: Option<u64>) -> bool {
        let (allowed, cursor_area, surrounding) = {
            let state = self.shared.lock();
            (state.can_reset_ime(), state.ime_cursor_area, state.ime_surrounding_text.clone())
        };
        if !allowed {
            return false;
        }
        let window_id = self.id.into_raw() as i64;
        if let Err(error) = self.app.reset_ime_for(window_id) {
            warn!("Cannot reset OHOS IME: {error}");
            return false;
        }
        if !self.shared.configure_ime(&self.app, window_id) {
            return false;
        }
        if let Some((position, size)) = cursor_area {
            self.set_ime_cursor_area(position, size);
        }
        if let Some((text, cursor, anchor)) = surrounding {
            self.set_ime_surrounding_text(text, cursor, anchor);
        }
        let queued = {
            let mut state = self.shared.lock();
            if !state.can_reset_ime() {
                return false;
            }
            let had_preedit = state.ime_preedit_active;
            state.update_preedit(false);
            if had_preedit {
                state
                    .pending_ime_events
                    .push_back(event::WindowEvent::Ime(Ime::Preedit(String::new(), None)));
            }
            if let Some(request_id) = request_id {
                state
                    .pending_ime_events
                    .push_back(event::WindowEvent::ImeResetCompleted { request_id });
            }
            had_preedit || request_id.is_some()
        };
        if queued {
            frame::main_wake(&self.app).notify();
        }
        true
    }

    pub fn set_ime_surrounding_text(&self, text: String, cursor: usize, anchor: usize) {
        let end_cursor = cursor.min(text.len());
        let end_anchor = anchor.min(text.len());
        let cursor_u16 = text[..end_cursor].encode_utf16().count();
        let anchor_u16 = text[..end_anchor].encode_utf16().count();
        self.shared.lock().ime_surrounding_text = Some((text.clone(), cursor, anchor));
        let window_id = self.id.into_raw() as i64;
        let text_state = openharmony_ability::ime::TextState {
            text,
            offset: 0,
            selection: cursor_u16.min(anchor_u16)..cursor_u16.max(anchor_u16),
            reversed: cursor_u16 < anchor_u16,
        };
        if let Ok(Err(error)) =
            self.app.with_ime_for(window_id, |ime| ime.try_update_text_state(text_state))
        {
            warn!("Cannot update OHOS IME text state: {error}");
            if is_stale_ime_error(error.code()) {
                self.recover_stale_ime(window_id, "on set_ime_surrounding_text");
            }
        }
    }

    fn recover_stale_ime(&self, window_id: i64, context: &str) {
        let should_attach = {
            let mut state = self.shared.lock();
            if state.ime_allowed {
                state.ime_reattach_needed = true;
            }
            state.can_reset_ime() && state.focused
        };
        if !should_attach || !self.app.is_text_input_ready_for(window_id) {
            return;
        }
        let attached = self.shared.attach_ime(&self.app, window_id, context);
        self.shared.lock().ime_reattach_needed = !attached;
    }

    pub fn focus_window(&self) {
        let materialized = self.ensure_materialized();
        self.command("focus window", move |client, state, id| async move {
            client.focus_window(id).await?;
            if materialized {
                let mut locked = state.lock();
                locked.minimized = false;
                state.sync_active(&locked);
            }
            Ok(())
        });
    }

    pub fn request_user_attention(&self, request_type: Option<window::UserAttentionType>) {
        if request_type.is_some() {
            self.command("request attention", |client, _, id| async move {
                client.request_user_attention(id).await
            });
        }
    }

    pub fn set_cursor(&self, cursor: Cursor) {
        let key = match &cursor {
            Cursor::Icon(icon) => CursorKey::Icon(cursor::style(*icon)),
            Cursor::Custom(custom) => {
                if custom.inner.0.width > 256 || custom.inner.0.height > 256 {
                    return;
                }
                CursorKey::Custom(custom.clone())
            },
        };
        let generation = {
            let mut state = self.shared.lock();
            if state.cursor_pending.as_ref() == Some(&key)
                || (state.cursor_pending.is_none() && state.cursor_key.as_ref() == Some(&key))
            {
                return;
            }
            state.cursor_pending = Some(key.clone());
            state.cursor_generation
        };
        let client = plugins::window::WindowClient::new(&self.app);
        let shared = self.shared.clone();
        let id = self.id.into_raw() as i64;
        self.shared.enqueue(async move {
            {
                let locked = shared.lock();
                if locked.lifecycle.dropped_by_app || locked.lifecycle.closed {
                    return;
                }
            }
            let result = async {
                let client = client?;
                match cursor {
                    Cursor::Icon(icon) => {
                        let style = cursor::style(icon);
                        #[cfg(feature = "api-23")]
                        if features::ApiCapabilities::current().api23 {
                            let real_window_id =
                                shared.lock().real_window_id.filter(|&rid| rid > 0);
                            if let Some(real_id) = real_window_id {
                                if client.set_cursor_icon_sync(i64::from(real_id), style).is_ok() {
                                    return Ok(());
                                }
                            }
                        }
                        client.set_cursor_icon(id, style).await
                    },
                    Cursor::Custom(custom) => {
                        let image = &custom.inner.0;
                        client
                            .set_custom_cursor(plugins::window::CustomCursorRequest {
                                window_id: id,
                                rgba: image.rgba.clone(),
                                width: u32::from(image.width),
                                height: u32::from(image.height),
                                hotspot_x: u32::from(image.hotspot_x),
                                hotspot_y: u32::from(image.hotspot_y),
                            })
                            .await
                    },
                }
            }
            .await;
            let mut state = shared.lock();
            match result {
                Ok(()) if state.cursor_generation == generation => {
                    state.cursor_key = Some(key.clone());
                    if state.cursor_pending.as_ref() == Some(&key) {
                        state.cursor_pending = None;
                    }
                },
                Err(error) => {
                    state.invalidate_cursor();
                    warn!("OHOS cursor: {error}");
                },
                _ => {},
            }
        });
    }

    pub fn set_cursor_position(&self, _: Position) -> Result<(), error::ExternalError> {
        Err(error::ExternalError::NotSupported(error::NotSupportedError::new()))
    }

    pub fn set_cursor_grab(&self, mode: CursorGrabMode) -> Result<(), error::ExternalError> {
        #[cfg(feature = "api-23")]
        {
            if !features::ApiCapabilities::current().api23 {
                return Err(error::ExternalError::NotSupported(error::NotSupportedError::new()));
            }
            let id = self.shared.lock().real_window_id.ok_or_else(|| {
                error::ExternalError::NotSupported(error::NotSupportedError::new())
            })?;
            let window = ohos_window_manager_binding::Window::from_id(id);
            let result = match mode {
                CursorGrabMode::None => window.unlock_cursor(),
                CursorGrabMode::Confined => window.lock_cursor(true),
                CursorGrabMode::Locked => window.lock_cursor(false),
            };
            if result.is_ok() {
                let mut state = self.shared.lock();
                state.cursor_grab = match mode {
                    CursorGrabMode::None => None,
                    CursorGrabMode::Confined => Some(true),
                    CursorGrabMode::Locked => Some(false),
                };
                state.cursor_grab_active = state.cursor_grab.is_some();
            }
            result.map_err(|error| {
                error::ExternalError::Os(os_error!(OsError::from_msg(error.to_string())))
            })
        }
        #[cfg(not(feature = "api-23"))]
        {
            let _ = mode;
            Err(error::ExternalError::NotSupported(error::NotSupportedError::new()))
        }
    }

    pub fn set_cursor_visible(&self, visible: bool) {
        self.command("cursor visibility", move |client, _, _id| async move {
            client.set_cursor_visible(visible).await
        });
    }

    pub fn drag_window(&self) -> Result<(), error::ExternalError> {
        let mut state = self.shared.lock();
        if state.lifecycle.closed || state.lifecycle.dropped_by_app {
            return Ok(());
        }
        state.dragging = Some(WindowDrag {
            direction: None,
            pointer: PhysicalPosition::new(
                state.pointer_position.x + f64::from(state.position.x),
                state.pointer_position.y + f64::from(state.position.y),
            ),
            position: state.position,
            size: state.surface_size,
            moved: false,
        });
        if openharmony_ability::sdk_api_version() >= 14 {
            state.move_request.request();
        }
        Ok(())
    }

    pub fn drag_resize_window(
        &self,
        direction: ResizeDirection,
    ) -> Result<(), error::ExternalError> {
        if !self.is_resizable() {
            return Err(error::ExternalError::NotSupported(error::NotSupportedError::new()));
        }
        let mut state = self.shared.lock();
        if state.lifecycle.closed || state.lifecycle.dropped_by_app {
            return Ok(());
        }
        state.move_request.cancel();
        state.dragging = Some(WindowDrag {
            direction: Some(direction),
            pointer: PhysicalPosition::new(
                state.pointer_position.x + f64::from(state.position.x),
                state.pointer_position.y + f64::from(state.position.y),
            ),
            position: state.position,
            size: state.surface_size,
            moved: false,
        });
        Ok(())
    }

    #[inline]
    pub fn show_window_menu(&self, position: Position) {
        use plugins::window::{WindowClient, WindowPromptRequest};
        let (scale_factor, maximized, fullscreen) = {
            let state = self.shared.lock();
            if state.lifecycle.closed || state.lifecycle.dropped_by_app {
                return;
            }
            (state.scale_factor, state.maximized, state.fullscreen.is_some())
        };
        let app = self.app.clone();
        let id = self.id.into_raw() as i64;
        let content = self.app.content_rect_for(id);
        let (x, y) = window_menu_anchor(
            position,
            PhysicalPosition::new(content.left, content.top),
            scale_factor,
        );
        let shared = Arc::downgrade(&self.shared);
        task::spawn(async move {
            let result = async {
                let client = WindowClient::new(&app)?;
                let selected = client
                    .show_prompt(WindowPromptRequest {
                        window_id: id,
                        message: "Window".into(),
                        detail: None,
                        buttons: vec![
                            "Minimize".into(),
                            if maximized { "Restore" } else { "Maximize" }.into(),
                            if fullscreen { "Leave fullscreen" } else { "Fullscreen" }.into(),
                            "Close".into(),
                            "Cancel".into(),
                        ],
                        cancel_index: Some(4),
                        cancel_on_touch_outside: true,
                        x,
                        y,
                    })
                    .await?;
                let Some(shared) = shared.upgrade() else {
                    return Ok::<_, openharmony_ability::napi_ohos::Error>(());
                };
                match selected {
                    0..=2 => {
                        let state = shared.clone();
                        shared.enqueue(async move {
                            {
                                let locked = state.lock();
                                if locked.lifecycle.dropped_by_app || locked.lifecycle.closed {
                                    return;
                                }
                            }
                            let result = match selected {
                                0 => client.minimize_window(id).await,
                                1 if maximized => client.recover_window(id).await,
                                1 => client.maximize_window(id).await,
                                2 => client.set_fullscreen(id, !fullscreen).await,
                                _ => Ok(()),
                            };
                            match result {
                                Ok(()) => {
                                    let mut locked = state.lock();
                                    match selected {
                                        1 => locked.maximized = !maximized,
                                        2 => {
                                            locked.fullscreen = (!fullscreen)
                                                .then_some(Fullscreen::Borderless(None));
                                        },
                                        _ => {},
                                    }
                                },
                                Err(error) => warn!("OHOS window menu: {error}"),
                            }
                        });
                    },
                    3 => {
                        shared.request_close(&frame::main_wake(&app));
                    },
                    _ => {},
                }
                Ok::<_, openharmony_ability::napi_ohos::Error>(())
            }
            .await;
            if let Err(error) = result {
                warn!("OHOS window menu: {error}");
            }
        });
    }

    pub fn set_cursor_hittest(&self, hittest: bool) -> Result<(), error::ExternalError> {
        self.command("cursor hit test", move |client, _, id| async move {
            client.set_window_touchable(id, hittest).await
        });
        Ok(())
    }

    pub fn set_theme(&self, theme: Option<Theme>) {
        use plugins::app_control::{
            AppControlBridgePlugin, SetColorModeRequest, SetColorModeResponse,
        };
        let Some(generation) = self.shared.lock().theme_sync.begin(theme) else {
            return;
        };
        let bridge = self.app.bridge();
        let state = self.shared.clone();
        let color_mode = match theme {
            Some(Theme::Dark) => 0,
            Some(Theme::Light) => 1,
            None => 2,
        };
        self.shared.enqueue(async move {
            {
                let locked = state.lock();
                if locked.lifecycle.dropped_by_app || locked.lifecycle.closed {
                    return;
                }
            }
            let result = async {
                let response = bridge?
                    .call_sync_from_worker::<
                        AppControlBridgePlugin,
                        SetColorModeRequest,
                        SetColorModeResponse,
                    >(
                        "set-color-mode",
                        SetColorModeRequest { color_mode, request_id: None },
                    )
                    .await?;
                if !response.accepted {
                    return Err(openharmony_ability::napi_ohos::Error::from_reason(
                        "App-control plugin rejected color mode change",
                    ));
                }
                Ok::<_, openharmony_ability::napi_ohos::Error>(())
            }
            .await;
            let mut locked = state.lock();
            match result {
                Ok(()) => locked.theme_sync.finish_ok(generation, theme),
                Err(error) => {
                    locked.theme_sync.finish_err(generation);
                    warn!("OHOS color mode: {error}");
                },
            }
        });
    }

    pub fn theme(&self) -> Option<Theme> {
        self.shared.lock().theme
    }

    pub fn set_content_protected(&self, protected: bool) {
        self.command("content protection", move |client, _, id| async move {
            let id = client.get_real_window_id(id).await?;
            ohos_window_manager_binding::Window::from_id(id as i32)
                .set_privacy_mode(protected)
                .map_err(|error| {
                    openharmony_ability::napi_ohos::Error::from_reason(error.to_string())
                })
        });
    }

    pub fn has_focus(&self) -> bool {
        self.shared.lock().focused
    }

    pub fn title(&self) -> String {
        self.shared.lock().title.clone()
    }

    pub fn reset_dead_keys(&self) {}

    pub fn take_ime_edits(&self) -> Vec<ImeEdit> {
        std::mem::take(&mut self.shared.lock().ime_edits)
    }

    pub fn config(&self) -> Configuration {
        self.app.config()
    }

    pub fn content_rect(&self) -> Rect {
        self.app.content_rect_for(self.id.into_raw() as i64)
    }

    pub fn openharmony_app(&self) -> &OpenHarmonyApp {
        &self.app
    }

    pub fn real_window_id(&self) -> Option<i32> {
        self.shared.lock().real_window_id
    }

    #[cfg(feature = "rwh_04")]
    pub fn raw_window_handle_rwh_04(&self) -> rwh_04::RawWindowHandle {
        unreachable!("rwh_04 is not supported on OpenHarmony");
    }

    #[cfg(feature = "rwh_05")]
    pub fn raw_window_handle_rwh_05(&self) -> rwh_05::RawWindowHandle {
        unreachable!("rwh_05 is not supported on OpenHarmony");
    }

    #[cfg(feature = "rwh_05")]
    pub fn raw_display_handle_rwh_05(&self) -> rwh_05::RawDisplayHandle {
        unreachable!("rwh_05 is not supported on OpenHarmony");
    }

    #[cfg(feature = "rwh_06")]
    pub fn raw_window_handle_rwh_06(&self) -> Result<rwh_06::RawWindowHandle, rwh_06::HandleError> {
        let state = self.shared.lock();
        if !state.lifecycle.surface_available || state.lifecycle.closed {
            return Err(rwh_06::HandleError::Unavailable);
        }
        let ptr = self
            .app
            .native_window_for(self.id.into_raw() as i64)
            .and_then(|window| std::ptr::NonNull::new(window.raw()))
            .ok_or(rwh_06::HandleError::Unavailable)?;
        if !self.shared.frame.retain_handle(ptr, &mut self.borrowed_windows.lock().unwrap()) {
            return Err(rwh_06::HandleError::Unavailable);
        }
        Ok(rwh_06::OhosNdkWindowHandle::new(ptr).into())
    }

    #[cfg(feature = "rwh_06")]
    pub fn raw_display_handle_rwh_06(
        &self,
    ) -> Result<rwh_06::RawDisplayHandle, rwh_06::HandleError> {
        Ok(rwh_06::RawDisplayHandle::Ohos(rwh_06::OhosDisplayHandle::new()))
    }
}

impl Drop for Window {
    fn drop(&mut self) {
        let (never_materialized, dropped_tasks) = {
            let mut state = self.shared.lock();
            if state.lifecycle.closed {
                return;
            }
            state.lifecycle.dropped_by_app = true;
            let dropped_tasks = state.deferred_tasks.take();
            let never_materialized = self.id != GLOBAL_WINDOW && dropped_tasks.is_some();
            if never_materialized {
                state.deferred_dropped = true;
            }
            state.redraw_pending = false;
            state.dragging = None;
            state.move_request.cancel();
            state.clear_ime_reset_state();
            self.shared.sync_active(&state);
            self.shared.geometry.cancel();
            (never_materialized, dropped_tasks)
        };
        drop(dropped_tasks);
        let window_id = crate::window::WindowId(self.id);
        self.drag_drop.lock().unwrap().discard_window(window_id);
        if self.app.is_main_thread() {
            drag_drop::cancel_outgoing(Some(window_id));
        } else if let Ok(scheduler) = self.app.main_thread() {
            let _ = scheduler.dispatch(move || drag_drop::cancel_outgoing(Some(window_id)));
        }
        if self.id == GLOBAL_WINDOW {
            // The host keeps its root XComponent. Only the winit owner goes away.
            self.root_claimed.store(false, Ordering::Release);
            self.main_wake.notify();
        } else {
            let client = plugins::window::WindowClient::new(&self.app);
            let shared = self.shared.clone();
            let wake = self.main_wake.clone();
            let id = self.id.into_raw() as i64;
            self.shared.commands.push(async move {
                let result = match client {
                    Ok(client) => client.destroy_window(id).await,
                    Err(error) => Err(error),
                };
                if let Err(error) = result {
                    warn!("OHOS destroy window: {error}");
                }
                let notify = {
                    let mut locked = shared.lock();
                    if !locked.host_materialized && !locked.lifecycle.closed {
                        locked.deferred_dropped = true;
                        true
                    } else {
                        false
                    }
                };
                if notify {
                    wake.notify();
                }
            });
            if never_materialized {
                self.main_wake.notify();
            }
        }
    }
}

fn window_display(id: i32) -> Option<u64> {
    ohos_window_manager_binding::Window::from_id(id)
        .properties()
        .ok()
        .map(|p| u64::from(p.display_id))
}

fn display_scale(app: &OpenHarmonyApp, monitor: Option<&MonitorHandle>) -> f64 {
    monitor.map_or_else(|| scale_factor(app), MonitorHandle::scale_factor)
}

fn is_stale_ime_error(code: u32) -> bool {
    // 12800009 = IME_ERR_DETACHED, 12800016 = IME_ERR_CLIENT_NOT_EDITABLE
    matches!(code, 12_800_009 | 12_800_016)
}

fn ime_input_type(purpose: ImePurpose) -> InputType {
    match purpose {
        ImePurpose::Password => InputType::VisiblePassword,
        _ => InputType::Text,
    }
}

fn hide_ime_for(app: &OpenHarmonyApp, window_id: i64) {
    let _ = app.set_text_input_active_for(window_id, false);
    app.hide_keyboard_for(window_id);
    if let Err(error) = app.try_detach_ime_for(window_id) {
        warn!("Cannot detach OHOS IME for window {window_id}: {error}");
    }
}

fn scale_factor(app: &OpenHarmonyApp) -> f64 {
    sanitize_scale_factor(app.scale() as f64)
}

fn touch_phase_from_arkui(action: UIInputAction) -> TouchPhase {
    match action {
        UIInputAction::Down => TouchPhase::Started,
        UIInputAction::Move => TouchPhase::Moved,
        UIInputAction::Up => TouchPhase::Ended,
        UIInputAction::Cancel => TouchPhase::Cancelled,
    }
}

fn touch_phase_from_gesture(phase: OhosGesturePhase) -> TouchPhase {
    match phase {
        OhosGesturePhase::Start => TouchPhase::Started,
        OhosGesturePhase::Update => TouchPhase::Moved,
        OhosGesturePhase::End => TouchPhase::Ended,
        OhosGesturePhase::Cancel => TouchPhase::Cancelled,
    }
}

fn theme(color_mode: ColorMode) -> Option<Theme> {
    match color_mode {
        ColorMode::Dark => Some(Theme::Dark),
        ColorMode::Light => Some(Theme::Light),
        ColorMode::NoSet => None,
    }
}

fn map_mouse_button(button: OhosMouseButton) -> MouseButton {
    match button {
        OhosMouseButton::LeftButton => MouseButton::Left,
        OhosMouseButton::RightButton => MouseButton::Right,
        OhosMouseButton::MiddleButton => MouseButton::Middle,
        OhosMouseButton::BackButton => MouseButton::Back,
        OhosMouseButton::ForwardButton => MouseButton::Forward,
        OhosMouseButton::NoneButton => MouseButton::Other(0),
    }
}

fn is_mouse_axis_pointer(pointer: &openharmony_ability::PointerInputData) -> bool {
    pointer.event_type == UIInputEvent::Mouse
        || pointer.tool_type == UIInputToolType::Mouse
        || (pointer.source_type == UIInputSourceType::Mouse
            && !matches!(
                pointer.tool_type,
                UIInputToolType::Touchpad | UIInputToolType::Finger | UIInputToolType::Pen
            ))
}

fn start_cause(control_flow: ControlFlow, start: Instant) -> StartCause {
    let now = Instant::now();
    match control_flow {
        ControlFlow::Poll => StartCause::Poll,
        ControlFlow::Wait => StartCause::WaitCancelled { start, requested_resume: None },
        ControlFlow::WaitUntil(deadline) if now >= deadline => {
            StartCause::ResumeTimeReached { start, requested_resume: deadline }
        },
        ControlFlow::WaitUntil(deadline) => {
            StartCause::WaitCancelled { start, requested_resume: Some(deadline) }
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn callback_panics_preserve_input_queue_and_close_decisions() {
        use event::{Event, WindowEvent};

        struct Payload;
        impl Drop for Payload {
            fn drop(&mut self) {
                panic!("dropping panic payload");
            }
        }

        let mut el = EventLoop::new(&PlatformSpecificEventLoopAttributes {
            openharmony_app: Some(OpenHarmonyApp::new()),
            ..Default::default()
        })
        .unwrap();
        el.resumed = true;
        el.window_target.p.root_claimed.store(true, Ordering::Release);
        el.window_target.p.shared.lock().ime_allowed = true;
        el.user_events_sender.send(1).unwrap();
        el.user_events_sender.send(2).unwrap();

        let select_all = ImeEvent::ExtendActionEvent(ImeAction::SelectAll);
        let mut keys = Vec::new();
        let mut delivered = Vec::new();
        el.single_iteration(MainEvent::Input(InputEvent::Ime(select_all)), &mut |event, _| {
            match event {
                Event::WindowEvent { event: WindowEvent::KeyboardInput { event, .. }, .. } => {
                    keys.push(event.state);
                    if event.state.is_pressed() {
                        panic!("synthetic key press");
                    }
                },
                Event::UserEvent(1) => std::panic::panic_any(Payload),
                Event::UserEvent(_) | Event::AboutToWait => delivered.push(event),
                _ => {},
            }
        });
        assert_eq!(keys, [ElementState::Pressed, ElementState::Released]);
        assert!(el.input.modifiers.is_empty());
        assert_eq!(delivered, [Event::UserEvent(2), Event::AboutToWait]);

        let answer = openharmony_ability::TerminateAnswer::new();
        let mut close_requested = false;
        el.single_iteration(MainEvent::PrepareToTerminate { answer: &answer }, &mut |event, _| {
            if matches!(event, Event::WindowEvent { event: WindowEvent::CloseRequested, .. }) {
                close_requested = true;
                panic!("close requested");
            }
        });
        assert!(close_requested && answer.is_prevented());
    }

    #[test]
    fn physical_sizes_do_not_wrap_negative_values() {
        assert_eq!(physical_size(-1, 20), PhysicalSize::new(0, 20));
    }

    #[test]
    fn invalid_scale_factors_fall_back_to_one() {
        assert_eq!(sanitize_scale_factor(0.0), 1.0);
        assert_eq!(sanitize_scale_factor(f64::NAN), 1.0);
        assert_eq!(sanitize_scale_factor(2.5), 2.5);
    }

    #[test]
    fn touch_force_is_finite_and_normalized() {
        assert_eq!(normalized_force(f32::NAN), 0.0);
        assert_eq!(normalized_force(-1.0), 0.0);
        assert_eq!(normalized_force(2.0), 1.0);
    }

    #[test]
    fn arkui_input_phases_map_to_winit_phases() {
        assert_eq!(touch_phase_from_arkui(UIInputAction::Down), TouchPhase::Started);
        assert_eq!(touch_phase_from_arkui(UIInputAction::Move), TouchPhase::Moved);
        assert_eq!(touch_phase_from_arkui(UIInputAction::Up), TouchPhase::Ended);
        assert_eq!(touch_phase_from_arkui(UIInputAction::Cancel), TouchPhase::Cancelled);
    }

    #[test]
    fn arkui_gesture_phases_map_to_winit_phases() {
        assert_eq!(touch_phase_from_gesture(OhosGesturePhase::Start), TouchPhase::Started);
        assert_eq!(touch_phase_from_gesture(OhosGesturePhase::Update), TouchPhase::Moved);
        assert_eq!(touch_phase_from_gesture(OhosGesturePhase::End), TouchPhase::Ended);
        assert_eq!(touch_phase_from_gesture(OhosGesturePhase::Cancel), TouchPhase::Cancelled);
    }

    #[test]
    fn color_mode_maps_to_winit_theme() {
        assert_eq!(theme(ColorMode::Dark), Some(Theme::Dark));
        assert_eq!(theme(ColorMode::Light), Some(Theme::Light));
        assert_eq!(theme(ColorMode::NoSet), None);
    }

    #[test]
    fn ime_confirmation_and_hardware_keys_have_one_owner() {
        use event::{Event, WindowEvent};
        use openharmony_ability::TextInputEventData;
        use Action::{Down, Up};
        use ElementState::{Pressed, Released};

        let mut el = EventLoop::<()>::from_app(&OpenHarmonyApp::new());
        el.resumed = true;
        el.window_target.p.shared.lock().ime_allowed = true;

        let key = |code, action, ime_consumed| {
            InputEvent::ArkUi(ArkUiInputEvent::Key(KeyboardEventData {
                code,
                action,
                ime_consumed,
                device_id: 1,
                source: EventSource::Keyboard,
                timestamp: 0,
                unicode: 0,
                pressed_keys: None,
                caps_lock: None,
                num_lock: None,
                response: Default::default(),
            }))
        };
        let enter = |action, consumed| key(Keycode::Enter, action, consumed);
        let confirm = || InputEvent::Ime(ImeEvent::EnterEvent(u32::from(EnterKey::Done) as i32));
        let commit = |text: &str| {
            InputEvent::Ime(ImeEvent::TextInputEvent(TextInputEventData { text: text.into() }))
        };
        let mut dispatch = |events: Vec<InputEvent>| {
            let mut keys = Vec::new();
            let mut commits = Vec::new();
            for input in events {
                el.handle_input_event(&input, &mut |event, _| {
                    if let Event::WindowEvent { event, .. } = event {
                        match event {
                            WindowEvent::KeyboardInput { event, is_synthetic, .. } => {
                                assert!(!is_synthetic);
                                keys.push((event.state, event.repeat, event.text));
                            },
                            WindowEvent::Ime(Ime::Commit(text)) => commits.push(text),
                            _ => {},
                        }
                    }
                });
            }
            (keys, commits)
        };

        // Desktop consumes the press. A phone may consume only the release.
        for events in [
            vec![enter(Down, true), confirm(), enter(Up, false)],
            vec![enter(Down, true), enter(Up, false), confirm()],
            vec![enter(Down, false), enter(Up, true), confirm()],
            vec![enter(Down, false), confirm(), enter(Up, false)],
            vec![enter(Down, false), enter(Up, false)],
        ] {
            let (keys, commits) = dispatch(events);
            assert_eq!(keys, [(Pressed, false, Some("\r".into())), (Released, false, None)]);
            assert!(commits.is_empty());
        }
        // Accepting a candidate only inserts text. It must not submit the form.
        let (keys, commits) = dispatch(vec![
            enter(Down, true),
            commit("a"),
            enter(Up, false),
            key(Keycode::Comma, Down, true),
            key(Keycode::Comma, Up, false),
            commit("，"),
        ]);
        assert!(keys.is_empty());
        assert_eq!(commits, ["a", "，"]);

        let (keys, commits) = dispatch(vec![
            key(Keycode::A, Down, false),
            key(Keycode::A, Down, false),
            key(Keycode::A, Up, false),
        ]);
        assert_eq!(keys, [
            (Pressed, false, Some("a".into())),
            (Pressed, true, Some("a".into())),
            (Released, false, None)
        ]);
        assert!(commits.is_empty());

        let (keys, commits) = dispatch(vec![
            enter(Down, false),
            InputEvent::Ime(ImeEvent::ImeStatusEvent(KeyboardStatus::Hide)),
            enter(Up, false),
        ]);
        assert!(keys.is_empty() && commits.is_empty());
    }

    #[test]
    fn root_close_subscription_follows_the_current_owner() {
        let mut el = EventLoop::<()>::from_app(&OpenHarmonyApp::new());
        let first = Window::new(&el.window_target.p, WindowAttributes::default()).unwrap();
        assert!(el.window_target.p.close_handlers.borrow().contains_key(&GLOBAL_WINDOW));
        drop(first);
        el.single_iteration(MainEvent::UserEvent, &mut |_, _| {});
        assert!(!el.window_target.p.close_handlers.borrow().contains_key(&GLOBAL_WINDOW));
        let _second = Window::new(&el.window_target.p, WindowAttributes::default()).unwrap();
        assert!(el.window_target.p.close_handlers.borrow().contains_key(&GLOBAL_WINDOW));
    }
}
