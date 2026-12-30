//! # OpenHarmony
//!
//! The OpenHarmony backend builds on (and exposes types from) the [`ohos-rs`](https://docs.rs/ohos-rs/) crate.
//!
//! Native OpenHarmony applications need some form of "glue" crate that is responsible
//! for defining the main entry point for your Rust application as well as tracking
//! various life-cycle events and synchronizing with the main thread.
//!
//! Winit uses the [openharmony-ability](https://docs.rs/openharmony-ability/) as a
//! glue crate.
//!
//! ## Cargo Features
//!
//! By default, the OpenHarmony backend targets the **API 20** (`HarmonyOS 6.0.0(20)`) baseline so
//! compiled libraries load on API 20+ devices without referencing higher-version NDK symbols.
//! Cumulative Cargo features opt into native higher-API enhancements and raise [`MIN_API`]:
//!
//! * `api-20` (default baseline, [`MIN_API`] `= 20`): explicit alias for the API 20 baseline
//!   covering window lifecycle, multi-window, NativeVSync, multi-monitor layout,
//!   keyboard/mouse/touch/stylus/drag, base IME, clipboard, and ArkTS cursor bridge.
//! * `api-23` ([`MIN_API`] `= 23`): implies `api-20` and enables native cursor grab
//!   (`Window::set_cursor_grab` via `OH_WindowManager_LockCursor` / `UnlockCursor`), native
//!   multimodal cursor style and visibility fast paths (`OH_Input_SetPointerStyle` /
//!   `OH_Input_SetPointerVisible`, with automatic ArkTS bridge fallback), and native ArkUI axis
//!   existence queries (`OH_ArkUI_AxisEvent_HasAxis`).
//! * `api-26` ([`MIN_API`] `= 26`): implies `api-23` and enables native IME hardware-key
//!   consumption configuration (`OH_TextConfig_SetConsumeKeyEvents`).
//! * `extended-plugins`: enables optional `openharmony-ability` bridge plugins for menus,
//!   notifications, system state, and accessibility.
//!
//! Call [`api_capabilities`] at runtime to inspect the compiled tier intersected with the running
//! device's SDK API level ([`ApiCapabilities`]).

use std::future::Future;
use std::pin::Pin;

use crate::error::OsError;
use crate::event_loop::{ActiveEventLoop, EventLoop, EventLoopBuilder};
use crate::window::{Window, WindowAttributes};

use self::ability::{Configuration, OpenHarmonyApp, Rect};

pub use crate::platform_impl::{
    api_capabilities, drag_drop, events, file_access, plugins, task, ApiCapabilities, ImeEdit,
    SafeAreaInsets, MIN_API,
};

/// Additional methods on [`WindowAttributes`] that are specific to OpenHarmony.
pub trait WindowAttributesExtOpenHarmony {
    /// Overrides whether a non-root top-level window requests an independent OS-level `UIAbility`
    /// window (`NativeWindowAbility`) instead of a `WindowStage` sub-window.
    ///
    /// By default, non-root parentless windows request an independent desktop window in PC/`2in1`
    /// mode and fall back to a `WindowStage` sub-window in Phone mode. Pass `false` to explicitly
    /// request an owned child sub-window; pass `true` to require an independent top-level window
    /// (rejecting parented windows).
    fn with_independent_window(self, independent: bool) -> Self;

    /// Sets the initial window background color in `0xAARRGGBB` format.
    ///
    /// Ignored while `transparent` is `true`, and restored when transparency is disabled.
    fn with_background_color(self, color: Option<u32>) -> Self;
}

impl WindowAttributesExtOpenHarmony for WindowAttributes {
    fn with_independent_window(mut self, independent: bool) -> Self {
        self.platform_specific.independent = Some(independent);
        self
    }

    fn with_background_color(mut self, color: Option<u32>) -> Self {
        self.platform_specific.background_color = color;
        self
    }
}

/// Additional methods on [`EventLoop`] that are specific to OpenHarmony.
pub trait EventLoopExtOpenHarmony {
    /// Get the [`OpenHarmonyApp`] which was used to create this event loop.
    fn openharmony_app(&self) -> &OpenHarmonyApp;
}

impl<T> EventLoopExtOpenHarmony for EventLoop<T> {
    fn openharmony_app(&self) -> &OpenHarmonyApp {
        &self.event_loop.openharmony_app
    }
}

/// Additional methods on [`ActiveEventLoop`] that are specific to OpenHarmony.
pub trait ActiveEventLoopExtOpenHarmony {
    /// Get the [`OpenHarmonyApp`] which was used to create this event loop.
    fn openharmony_app(&self) -> &OpenHarmonyApp;

    /// Requests one OHOS runtime permission for an explicit user action.
    ///
    /// Pass the full permission name, such as `ohos.permission.READ_PASTEBOARD`.
    /// The host must register `PermissionPlugin`, declare the permission in
    /// `module.json5`, and satisfy any signing requirements.
    ///
    /// Returns `Ok(true)` on grant, `Ok(false)` when access was not granted,
    /// and an error for an invalid request or a bridge failure.
    /// The future owns the request and may run on [`task::spawn`]. This method
    /// neither caches the grant nor accesses the protected resource.
    fn request_permission(
        &self,
        permission: &str,
    ) -> Pin<Box<dyn Future<Output = Result<bool, OsError>> + Send>> {
        use plugins::permission::PermissionExt;
        let request = self.openharmony_app().request_permission(permission);
        Box::pin(async move {
            let results = request.await.map_err(|error| {
                os_error!(crate::platform_impl::OsError::from_msg(error.reason.clone()))
            })?;
            let [result] = results.as_slice() else {
                return Err(os_error!(crate::platform_impl::OsError::from_msg(
                    "Expected one OHOS permission result",
                )));
            };
            let name = &result.permission;
            match result.code {
                0 => Ok(true),
                -1 => Ok(false),
                2 => Err(os_error!(crate::platform_impl::OsError::from_msg(format!(
                    "Invalid request for {name}. Check the permission name, module.json5 and \
                     signing requirements"
                )))),
                code => Err(os_error!(crate::platform_impl::OsError::from_msg(format!(
                    "Unexpected OHOS permission result {code} for {name}"
                )))),
            }
        })
    }
}

impl ActiveEventLoopExtOpenHarmony for ActiveEventLoop {
    fn openharmony_app(&self) -> &OpenHarmonyApp {
        &self.p.app
    }
}

/// Additional methods on [`Window`] that are specific to OpenHarmony.
pub trait WindowExtOpenHarmony {
    /// Get the [`OpenHarmonyApp`] that owns this window.
    fn openharmony_app(&self) -> &OpenHarmonyApp;

    /// Consume native IME edits accompanying an `Ime::Enabled` notification.
    /// Selection and deletion offsets use UTF-16, as required by the OHOS IME.
    fn take_ime_edits(&self) -> Vec<ImeEdit>;

    /// Update the surrounding text and UTF-8 byte selection/cursor offsets reported to the OHOS
    /// IME.
    fn set_ime_surrounding_text(&self, text: String, cursor: usize, anchor: usize);

    /// Get the content rectangle of this window.
    fn content_rect(&self) -> Rect;

    /// Get the current system configuration of the ability.
    fn config(&self) -> Configuration;

    /// Get the resolved native OpenHarmony window ID (`win.getWindowProperties().id`), if
    /// available.
    fn real_window_id(&self) -> Option<i32>;

    /// Sets the window background color in `0xAARRGGBB` format.
    fn set_background_color(&self, color: u32);

    /// Returns surface-relative safe-area insets in physical pixels.
    fn safe_area(&self) -> SafeAreaInsets;
}

impl WindowExtOpenHarmony for Window {
    fn openharmony_app(&self) -> &OpenHarmonyApp {
        self.window.openharmony_app()
    }

    fn take_ime_edits(&self) -> Vec<ImeEdit> {
        self.window.take_ime_edits()
    }

    fn set_ime_surrounding_text(&self, text: String, cursor: usize, anchor: usize) {
        self.window.set_ime_surrounding_text(text, cursor, anchor);
    }

    fn content_rect(&self) -> Rect {
        self.window.content_rect()
    }

    fn config(&self) -> Configuration {
        self.window.config()
    }

    fn real_window_id(&self) -> Option<i32> {
        self.window.real_window_id()
    }

    fn set_background_color(&self, color: u32) {
        self.window.set_background_color(color);
    }

    fn safe_area(&self) -> SafeAreaInsets {
        self.window.safe_area()
    }
}

/// Additional methods on [`EventLoopBuilder`] that are specific to OpenHarmony.
pub trait EventLoopBuilderExtOpenHarmony {
    /// Associates the [`OpenHarmonyApp`] that was passed to `openharmony-ability::ability` with the
    /// event loop.
    ///
    /// This must be called on OpenHarmony since the [`OpenHarmonyApp`] is not global state.
    fn with_openharmony_app(&mut self, app: OpenHarmonyApp) -> &mut Self;

    /// Select the native XComponent key stream instead of the default ArkUI pre/post-IME
    /// stream. Editors may use this when multiple key events arrive during a single frame.
    /// XComponent provides key codes without ArkUI's layout and lock-state metadata.
    fn with_raw_keyboard_input(&mut self, raw: bool) -> &mut Self;
}

impl<T> EventLoopBuilderExtOpenHarmony for EventLoopBuilder<T> {
    fn with_openharmony_app(&mut self, app: OpenHarmonyApp) -> &mut Self {
        self.platform_specific.openharmony_app = Some(app);
        self
    }

    fn with_raw_keyboard_input(&mut self, raw: bool) -> &mut Self {
        self.platform_specific.raw_keyboard_input = raw;
        self
    }
}

/// Re-export of the `openharmony-ability` API.
pub mod ability {
    #[doc(no_inline)]
    pub use openharmony_ability::*;

    #[doc(no_inline)]
    pub use openharmony_ability_derive::*;
}
