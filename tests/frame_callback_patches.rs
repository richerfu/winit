//! Guard for W43, the Wayland frame callback that never arrives.
//!
//! The test checks that the fix is still in the source and fails if a rebase drops it. When a
//! winit release carries an equivalent fix, drop the patch together with this test.

use std::path::Path;

/// The source with `\n` line endings: a Windows checkout has `\r\n` (`* text=auto`).
fn source(path: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/platform_impl").join(path);
    std::fs::read_to_string(&path)
        .unwrap_or_else(|err| panic!("{}: {err}", path.display()))
        .replace("\r\n", "\n")
}

#[test]
fn wayland_redraws_resume_after_a_lost_frame_callback_but_not_while_hidden() {
    // Redraws wait for the frame callback of the last frame. A lost callback stopped the window
    // for good, so a callback pending for a second on a window in use no longer holds a redraw
    // back. Only signs that the compositor shows the window count as use: an event saying the
    // window is going away (focus or pointer leaving, occlusion) does not, and neither does
    // anything while the last configure says the window is suspended, so a hidden window is not
    // painted.
    let event_loop = source("linux/wayland/event_loop/mod.rs");
    assert!(
        event_loop.contains("window.frame_callback_overdue(Instant::now())?"),
        "a redraw waits only while the callback is not lost"
    );
    for leaving in [
        "WindowEvent::Focused(false)",
        "WindowEvent::CursorLeft { .. }",
        "WindowEvent::Occluded(true)",
    ] {
        assert!(event_loop.contains(leaving), "`{leaving}` is no sign of use");
    }
    let state = source("linux/wayland/window/state.rs");
    let note = state
        .split_once("pub fn note_activity")
        .map(|(_, rest)| &rest[..rest.len().min(400)])
        .expect("note_activity");
    assert!(note.contains("XdgWindowState::SUSPENDED"), "a suspended window is not in use");
}
