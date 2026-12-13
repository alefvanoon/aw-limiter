# Changelog

All notable changes to aw-limiter are documented here. This project follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Added

- Desktop launcher, scalable app icon and optional XDG login startup.
- Arch source and binary packaging recipes with desktop integration.

## [0.1.0] - 2026-12-13

Start a Pomodoro or an open-ended Focus session in the local dashboard. Choose distracting apps and Brave sites, or use ActivityWatch to enforce independent daily limits. The daemon keeps working when the dashboard closes.

Download the Linux archive for your CPU, verify it against `SHA256SUMS`, extract it and run `./install.sh`. Start `aw-limiter daemon` from your desktop session. Brave and KWin integrations are optional and also available separately.

i3 has live desktop coverage. KDE and Hyprland still need interactive testing, and GNOME remains a source-only prototype. See the installation guide for browser setup and limitations.

### Added

- Generic X11 window discovery and events through EWMH, with ICCCM minimize, restore, and graceful-close requests when the window manager and client support them. An Openbox/Xvfb runtime test now covers discovery, events, minimize, and restore; manual XFCE/Cinnamon/MATE checks remain pending.
- X11 ownership markers and Hyprland per-instance recovery receipts restore only windows that can still be matched to an aw-limiter restriction after a daemon crash.
- Hyprland socket IPC, KWin script/session-D-Bus, and GNOME Shell/session-D-Bus adapters with bounded events, session-scoped identifiers, and reversible window operations. Runtime verification remains pending for these desktops.
- CI gates for the declared Rust floor, stable Clippy/format checks, dashboard and Brave tests, Openbox/Xvfb, i3/Xvfb, headless Sway/XWayland and Hyprland/native-Wayland runtime checks, daemon recovery from corrupt timer state, and per-user install and removal scripts.
- JavaScript test files now run in separate, time-bounded Node processes.
- Timer and daily-budget date tests run in UTC, a DST-observing zone, and an extreme UTC offset.
- Brave native-messaging and extension lifecycle regression coverage.
- Brave now covers matching pages that were already open when a website rule starts, preserving the loaded page and its unsaved state.
- Release archives now include generated HTML containing the dependency license texts, alongside the crate/license inventory.
- `aw-limiter daemon --backend KIND` for forcing a supported backend during diagnosis; automatic detection remains the default.

### Changed

- Replaced the unmaintained `chrono` dependency with Jiff for time-zone-aware local-day boundaries.
- Updated `serde_json` to 1.0.157 and D-Bus integration to `zbus` 6. The minimum supported Rust version is now 1.89, matching the D-Bus stack.
- Updated the locked Serde crates to 1.0.230 to avoid the yanked 1.0.229 release.
- Release archives omit the GNOME Shell prototype until a specific Shell major has been runtime-tested.
- CI checks the Rust dependency advisory, license, source, and duplicate-version policy; release verification checks archive contents, ELF architecture, and the glibc 2.35 compatibility ceiling.
- Tagged releases use a fixed Rust toolchain, include compiler and source revision metadata, and require a completed dated changelog section.
- Architecture and design notes distinguish the runtime-only manual Focus switch from persisted timer sessions and accurately describe the isolated Brave/AW runtime checks.

### Fixed

- Brave website usage now counts only exact known Brave window identifiers, preventing unrelated app names containing “brave” from triggering site limits.
- Desktop health and doctor no longer report continuous enforcement as available when a backend supports only graceful-close requests.
- Daily-budget monitor resets no longer clear active restrictions on every same-day rule edit, and known blocks remain enforced when ActivityWatch is unavailable.
- Local calendar-day calculations now use Jiff's time-zone rules, including days whose midnight is skipped by a DST transition.
- Daemon-backed desktop inspection and event watching now use the daemon's selected backend, avoiding a second desktop bridge connection; event subscriptions are bounded and close cleanly with the CLI client.
- Daemon startup retries transient desktop IPC failures, serves stop requests while waiting for the compositor, and reports initialization to other CLI commands.
- Daemon IPC accept errors use bounded exponential backoff in both startup and the main loop without blocking other events, and fallible dashboard binding happens before persisted Focus restrictions are reapplied.
- KDE reconnect releases the previous session-bus endpoint before acquiring it for a replacement bridge connection.
- Shutdown restores owned windows with bounded concurrency, avoiding per-window waits for an unresponsive compositor bridge.
- The dashboard rejects cleartext remote ActivityWatch endpoints using the daemon's same loopback-only rule.
- The CLI explains when an older running daemon must be restarted before it can handle newer desktop inspection or event-watch commands.
- Uninstall requests graceful shutdown through the per-user CLI before deleting binaries, covering daemons started outside systemd.
- Release archives now include their referenced contributor guide and uninstaller, and CI verifies archive checksums and required contents before publishing.
- X11 event listeners now wait on the X socket without an uncancellable blocking thread, and report event support only when the required EWMH properties exist.
- Hyprland recovery retains a restricted-window receipt when a snapshot temporarily omits that window, while dropping receipts for changed identities or user-moved windows.
- After a desktop reconnect, the daemon recovers only positively identified owned restrictions and refreshes the window snapshot before reapplying active policy.
- Chromium Native Messaging frames use the browser protocol's native-endian length prefix.
- ActivityWatch rejects remote cleartext HTTP and no longer follows redirects with bearer credentials.
- Paused Pomodoro and Focus Mode sessions now release their focus restrictions; resuming reapplies them.
- When `XDG_RUNTIME_DIR` is unavailable, the daemon stores its control socket under the XDG state directory and rejects symlink or foreign-owned socket parents.
- Persisted timer totals reject malformed dates and negative durations; timer state no longer falls back to a relative path.
- Countdown completion coverage no longer depends on the local time of day or test host time zone.
- GNOME minimize receipts now use a bounded process-local expando on Shell's singleton `global`, allowing synchronous recovery across extension reloads without depending on Shell's asynchronous state-file writer. A new Shell process starts with no stale window IDs. GNOME remains a source prototype and is not runtime-verified.
- Repeated short compositor disconnects increase retry delay instead of retrying at a permanent one-second interval.
- Native-host framing rejects truncated headers and empty messages; Brave rule cleanup preserves rules outside aw-limiter's reserved ID range.
- Paused Focus Mode countdowns now report elapsed time correctly after persistence and resume.
- Focus close requests can be retried after the user leaves and refocuses a restricted application.
- Failed Brave rule replacements clear aw-limiter-owned stale session rules and report cleanup failures.
- Generic X11 snapshots now treat core `BadWindow` replies as normal close races, skipping vanished clients while preserving other property-read failures.
- Invalid persisted timer data is preserved under a unique quarantine filename so daemon startup and application enforcement can continue with a fresh timer state.
- i3/Sway tree parsing retains real window leaves with missing app identifiers while continuing to exclude structural containers and title-based matching.
- Daemon errors retain their typed kind over CLI IPC, so unsupported backend operations return the documented exit code instead of a generic protocol failure.
- ActivityWatch response bodies are size-limited before JSON decoding, and its requests bypass system proxy variables so localhost usage and bearer credentials stay local.
- Changing the configured restriction strategy now reconciles and safely migrates existing owned windows, including manual and daily-budget blocks.
- Website rules are disabled with an explicit reconnect message when daemon status is unavailable; save confirmation remains visible after refresh.
- Repeating the Focus Mode start command while a session is running or paused now returns an error without resetting its elapsed time.
