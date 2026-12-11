# Changelog

All notable changes to aw-limiter are documented here. This project follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Added

- Generic X11 window discovery and events through EWMH, with ICCCM minimize, restore, and graceful-close requests when the window manager and client support them. The backend is compiled and unit-tested but still needs a live X11 window-manager test.
- X11 ownership markers and Hyprland per-instance recovery receipts restore only windows that can still be matched to an aw-limiter restriction after a daemon crash.
- Hyprland socket IPC, KWin script/session-D-Bus, and GNOME Shell/session-D-Bus adapters with bounded events, session-scoped identifiers, and reversible window operations. Runtime verification remains pending for these desktops.
- CI gates for the declared Rust floor, stable Clippy/format checks, dashboard and Brave tests, plus per-user install and removal scripts.
- Brave native-messaging and extension lifecycle regression coverage.

### Fixed

- ActivityWatch rejects remote cleartext HTTP and no longer follows redirects with bearer credentials.
- Persisted timer totals reject malformed dates and negative durations; timer state no longer falls back to a relative path.
- Repeated short compositor disconnects increase retry delay instead of retrying at a permanent one-second interval.
- Native-host framing rejects truncated headers and empty messages; Brave rule cleanup preserves rules outside aw-limiter's reserved ID range.

### Changed

- Minimum supported Rust version is 1.87 to support the selected zbus 5 release used by desktop bridges.
