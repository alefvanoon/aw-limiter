# Changelog

All notable changes to aw-limiter are documented here. This project follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Added

- Generic X11 window discovery and events through EWMH, with ICCCM minimize, restore, and graceful-close requests when the window manager and client support them. The backend is compiled and unit-tested but still needs a live X11 window-manager test.
- X11 ownership markers and Hyprland per-instance recovery receipts restore only windows that can still be matched to an aw-limiter restriction after a daemon crash.
- Hyprland socket IPC, KWin script/session-D-Bus, and GNOME Shell/session-D-Bus adapters with bounded events, session-scoped identifiers, and reversible window operations. Runtime verification remains pending for these desktops.
- CI gates for the declared Rust floor, stable Clippy/format checks, dashboard and Brave tests, plus per-user install and removal scripts.
- Brave native-messaging and extension lifecycle regression coverage.
- `aw-limiter daemon --backend KIND` for forcing a supported backend during diagnosis; automatic detection remains the default.

### Fixed

- ActivityWatch rejects remote cleartext HTTP and no longer follows redirects with bearer credentials.
- Persisted timer totals reject malformed dates and negative durations; timer state no longer falls back to a relative path.
- Repeated short compositor disconnects increase retry delay instead of retrying at a permanent one-second interval.
- Native-host framing rejects truncated headers and empty messages; Brave rule cleanup preserves rules outside aw-limiter's reserved ID range.
- Paused Focus Mode countdowns now report elapsed time correctly after persistence and resume.
- Focus close requests can be retried after the user leaves and refocuses a restricted application.
- Failed Brave rule replacements clear aw-limiter-owned stale session rules and report cleanup failures.
- i3/Sway tree parsing retains real window leaves with missing app identifiers while continuing to exclude structural containers and title-based matching.
- Daemon errors retain their typed kind over CLI IPC, so unsupported backend operations return the documented exit code instead of a generic protocol failure.

### Changed

- Release archives omit the GNOME Shell prototype until a specific Shell major has been runtime-tested.
- Minimum supported Rust version is 1.87 to support the selected zbus 5 release used by desktop bridges.
