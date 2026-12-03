The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/).

The sections should follow the order `Added`, `Changed`, `Deprecated`,
`Removed`, and `Fixed`.

Platform specific changed should be added to the end of the section and grouped
by platform name. Common API additions should have `, implemented` at the end
for platforms where the API was initially implemented. See the following example
on how to add them:

```md
### Added

- Add `Window::turbo()`, implemented on X11, Wayland, and Web.
- On X11, add `Window::some_rare_api`.
- On X11, add `Window::even_more_rare_api`.
- On Wayland, add `Window::common_api`.
- On Windows, add `Window::some_rare_api`.
```

When the change requires non-trivial amount of work for users to comply
with it, the migration guide should be added below the entry, like:

```md
- Deprecate `Window` creation outside of `EventLoop::run`

  This was done to simply migration in the future. Consider the
  following code:

  // Code snippet.

  To migrate it we should do X, Y, and then Z, for example:

  // Code snippet.

```

The migration guide could reference other migration examples in the current
changelog entry.

## Unreleased

### Added

- On Wayland, add `WindowExtWayland::activate_with_token`, which activates an existing window
  with an activation token obtained elsewhere (e.g. the launcher's), consuming it.
- On Wayland, report `HoveredFile`, `HoveredFileCancelled` and `DroppedFile` for files dragged
  onto a window, through a `wl_data_device` bound for each seat.
- On Wayland, add `ActiveEventLoopExtWayland::clipboard` and `platform::wayland::Clipboard`, which
  read and write text on the clipboard through winit's data device, so toolkits don't need to bind
  a second one.
- On Wayland, report two-finger touchpad `PinchGesture` and `RotationGesture` on compositors that
  support the pointer gestures protocol.

### Changed

- On Wayland, window blur needs the new `wayland-kde-blur` feature, which is off by default and not
  part of `wayland`. Without it, `Window::set_blur` and `WindowAttributes::with_blur` do nothing on
  Wayland. The implicit `wayland-protocols-plasma` feature has been removed; enable
  `wayland-kde-blur` instead.

### Fixed

- On Wayland, a window whose frame callback never arrives no longer stops redrawing for good: once
  the callback has been pending for a second on a window that had input, focus or a configure
  since, `RedrawRequested` goes ahead without it. A window that is hidden or suspended keeps
  waiting.
