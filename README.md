# aw-limiter

[![standard-readme compliant](https://img.shields.io/badge/readme%20style-standard-brightgreen.svg?style=flat-square)](https://github.com/RichardLitt/standard-readme)

Cross-desktop application window limiter for Linux

`aw-limiter` is a voluntary focus and application-limiting tool for Linux desktop sessions. It combines desktop window enforcement with ActivityWatch usage history and provides a standalone local web dashboard for timers, application rules, and website rules.

The daemon owns the focus session and restrictions. The CLI and dashboard communicate with it over a per-user Unix socket and loopback HTTP. ActivityWatch remains the source of active application and browser usage; aw-limiter does not modify ActivityWatch data.

## Table of Contents

- [Security](#security)
- [Background](#background)
- [Install](#install)
  - [Dependencies](#dependencies)
  - [Build](#build)
  - [Brave website extension](#brave-website-extension)
- [Usage](#usage)
  - [CLI](#cli)
  - [Dashboard](#dashboard)
  - [Focus and application limits](#focus-and-application-limits)
- [Compatibility](#compatibility)
- [Configuration](#configuration)
- [Troubleshooting](#troubleshooting)
- [Development](#development)
- [Thanks](#thanks)
- [Contributing](#contributing)
- [License](#license)

## Security

aw-limiter is a voluntary productivity tool, not a security sandbox. It does not prevent a user from stopping the daemon, using another browser, or moving windows manually.

The daemon requires no root privileges. Its control socket is scoped to the current user, stored under `$XDG_RUNTIME_DIR/aw-limiter/control.sock`, and created with owner-only permissions. If `XDG_RUNTIME_DIR` is unavailable, aw-limiter uses a UID-scoped directory under `/tmp`. The dashboard binds to loopback on an ephemeral port and requires a same-origin session cookie for changes.

The Brave extension receives hostnames and restriction reasons over Chromium Native Messaging; it does not send page URLs or titles to the daemon. To redirect arbitrary configured domains, the extension requests access to all sites. Focus and daily-limit rules only affect top-level navigations in Brave profiles where the extension is enabled.

## Background

ActivityWatch provides historical active-time data. aw-limiter separately applies restrictions at the desktop or browser level. This repository currently implements the i3/Sway window-management path and a Brave-first browser extension. It does not yet provide generic X11, KDE, GNOME, or Hyprland enforcement adapters.

The timer, application selection, daily limits, and website selection live in aw-limiter's own web app; they are not configured in the ActivityWatch dashboard. ActivityWatch is accessed through its read-only HTTP API, which defaults to `http://localhost:5600/`.

## Install

### Dependencies

- Linux and Rust 1.85 or newer, with Cargo.
- An i3 or Sway session for window discovery and enforcement.
- ActivityWatch for application daily limits and site usage limits.
- Brave for website enforcement.
- ActivityWatch's browser extension and the aw-limiter extension for website time limits and blocking.

The daemon has no graphical-toolkit dependency. The dashboard is served locally by the daemon.

### Build

From a checkout of this repository:

```bash
cargo build --release --bins
install -Dm755 target/release/aw-limiter ~/.local/bin/aw-limiter
install -Dm755 target/release/aw-limiter-native-host ~/.local/bin/aw-limiter-native-host
```

Ensure `~/.local/bin` is on `PATH`. No configuration file is required. Start the daemon from the desktop session so it inherits the active compositor IPC environment:

```bash
aw-limiter daemon
```

An optional user service unit is available at [`integrations/systemd/aw-limiter.service`](integrations/systemd/aw-limiter.service). Before enabling it, ensure the user service manager receives the session's `I3SOCK` or `SWAYSOCK` environment.

### Brave website extension

1. Open `brave://extensions`, enable **Developer mode**, and select **Load unpacked**.
2. Choose this checkout's `extensions/brave` directory and copy the extension ID shown by Brave.
3. Register the user-level native messaging host:

   ```bash
   aw-limiter browser install EXTENSION_ID
   ```

4. Restart Brave so it discovers the native host manifest.
5. Install and enable ActivityWatch's `aw-watcher-web` extension in Brave to provide site-usage data.

The native host manifest is placed under `~/.config/BraveSoftware/Brave-Browser/NativeMessagingHosts/`. Website blocking works without ActivityWatch history; daily website limits require a local Brave web bucket and a matching AFK bucket. Generic Chrome buckets are not used for Brave limits, so aw-limiter will not charge Chrome browsing to Brave.

## Usage

### CLI

Start the daemon in one terminal:

```bash
aw-limiter daemon
```

Use the CLI from another terminal:

```bash
aw-limiter desktop detect --json
aw-limiter desktop windows
aw-limiter desktop focused
aw-limiter desktop watch

aw-limiter focus on
aw-limiter focus status
aw-limiter focus off

aw-limiter status
aw-limiter doctor --json
aw-limiter stop
```

For temporary command-line restriction, use `aw-limiter desktop block APP` and `aw-limiter desktop unblock APP`. The daemon also supports `aw-limiter desktop blocked`. `desktop detect --backend i3` overrides automatic detection for that diagnostic command; the daemon detects the active desktop automatically.

ActivityWatch access can be checked and queried from the CLI:

```bash
aw-limiter aw status --json
aw-limiter aw usage \
  --start 2026-12-04T00:00:00Z \
  --end 2026-12-05T00:00:00Z
```

Usage queries intersect window events with ActivityWatch's `not-afk` periods and omit window titles. The dashboard Settings page controls the ActivityWatch URL, bucket IDs, and optional API key.

### Dashboard

Open the dashboard URL printed by the daemon, or ask the CLI to open it:

```bash
aw-limiter dashboard
```

The dashboard has four views:

- **Focus:** Pomodoro timer and breaks, plus Focus Mode in elapsed Timer or configurable Countdown mode.
- **Distractions:** choose applications or websites for Focus and set daily usage limits.
- **Activity:** view available ActivityWatch usage.
- **Settings:** configure timers, ActivityWatch, enforcement behavior, and diagnostics.

The daemon keeps the timer running when the dashboard is closed. Session timer state is persisted; restriction state is session-local and is not preserved across daemon restarts.

### Focus and application limits

The Pomodoro timer defaults to 25 minutes of Focus, a 5-minute Short Break, and a 15-minute Long Break. Focus Mode can count up or run a configurable countdown; either mode restricts the selected applications and websites until it is paused, reset, ended, or its countdown completes. Focus Mode and break timers can run together, while two active focus timers cannot overlap. Daily-limit restrictions run independently and remain active when Focus ends. Focus sessions, including Focus Mode elapsed time, contribute to daily and weekly focus totals.

Application daily limits use ActivityWatch active time for the local calendar day, excluding time marked AFK. The daemon checks budgets at startup and every 60 seconds. If ActivityWatch is unavailable, it retains known budget blocks and reports the monitor state in the dashboard.

Website Focus rules apply during Pomodoro Focus and Focus Mode. Daily site limits use foreground Brave time and exclude AFK periods. A configured domain includes its subdomains. aw-limiter stores hostnames and durations, not browsing paths, titles, or query strings.

i3/Sway manual and daily-limit restrictions move windows to the compositor scratchpad and restore windows that aw-limiter moved. Focus requests a normal window close so the application can save work or ask for confirmation. aw-limiter does not send process signals; an application may decline the close request or keep background processes running.

## Compatibility

An environment is marked runtime-tested only after being exercised in that desktop session. Build or unit-test success alone is not runtime verification.

| Environment | Implementation status | Runtime status |
|---|---|---|
| i3 / X11 | Implemented | Runtime-verified: window listing, focus, events, scratchpad hide and restore for tiled and floating windows |
| Sway / Wayland | Implemented using i3-compatible IPC | Runtime verification pending |
| Generic X11 (XFCE, Cinnamon, MATE, Openbox) | Not implemented | Not tested |
| KDE Plasma | Not implemented; KWin bridge planned | Not tested |
| GNOME | Not implemented; Shell extension planned | Not tested |
| Hyprland | Not implemented; native IPC adapter planned | Not tested |
| Brave website enforcement | MV3 extension and native host implemented | Live Brave blocking not verified |

See the [manual test matrix](docs/manual-test-matrix.md) for detailed verification status and remaining checks. Wayland has no universal window-management API, so desktop adapters require compositor-specific interfaces or extensions.

## Configuration

All user-facing settings are managed in the dashboard. No TOML file needs to be created or edited. The policy is stored at `$XDG_CONFIG_HOME/aw-limiter/dashboard-policy.json`, or `~/.config/aw-limiter/dashboard-policy.json` when `XDG_CONFIG_HOME` is unset. The policy file is owner-only. Timer preferences and session totals are stored in the XDG state directory.

The daemon uses `$XDG_RUNTIME_DIR/aw-limiter/control.sock` for local IPC and holds a per-user single-instance lock. The dashboard uses an ephemeral loopback-only port while the daemon is running; the port changes after restart.

## Troubleshooting

- **Backend unavailable:** run `aw-limiter desktop detect --json` and confirm `I3SOCK` or `SWAYSOCK` points to a live compositor IPC socket.
- **Daemon unavailable:** start `aw-limiter daemon` from the graphical session, then retry the CLI command.
- **Dashboard unavailable:** run `aw-limiter dashboard` to retrieve its current URL; the port changes when the daemon restarts.
- **An app is missing:** use **Refresh apps** in Distractions. The catalog combines installed desktop launchers with currently open application windows.
- **No matching windows:** compare the identifiers shown under the app name with `aw-limiter desktop windows --json`. Shared identifiers are excluded from matching.
- **Focus leaves an app open:** Focus sends one normal close request per matching window. The application may ignore it or show a save prompt. Unsupported clients are left untouched.
- **ActivityWatch limits are unhealthy:** run `aw-limiter aw status` and check that the configured window and AFK buckets are present.
- **No websites appear:** install and enable ActivityWatch's browser extension in Brave and verify that ActivityWatch has a local `web.tab.current` bucket.
- **Brave does not block a site:** confirm the aw-limiter extension is enabled, register its current extension ID with `aw-limiter browser install EXTENSION_ID`, restart Brave, and check the bridge state in **Distractions → Websites**.
- **A hidden app still uses memory:** hiding windows does not stop their processes. Focus requests a normal application close, but an app can keep background services alive or decline the request.

## Development

The project is a single Cargo package. The CLI, daemon, enforcement controller, common desktop interface, backends, ActivityWatch client, and dashboard server live under `src/`. The web UI is in `integrations/aw-limiter/dashboard/`; the Brave extension is in `extensions/brave/`.

Run the relevant checks before submitting changes:

```bash
cargo fmt --all -- --check
cargo clippy --all-targets --all-features -- -D warnings
cargo test --all-features
cargo build --release --bins
node --test integrations/aw-limiter/dashboard/dashboard-core.test.mjs integrations/aw-limiter/dashboard/timer.test.mjs
```

The complete desktop and website integration matrix requires the appropriate graphical session, ActivityWatch, and Brave. Consult [`ARCHITECTURE.md`](ARCHITECTURE.md) and [`docs/manual-test-matrix.md`](docs/manual-test-matrix.md) before changing backend behavior.

## Thanks

The project follows public interfaces and documentation from [ActivityWatch](https://github.com/ActivityWatch/activitywatch), [aw-server-rust](https://github.com/ActivityWatch/aw-server-rust), [awatcher](https://github.com/2e3s/awatcher), [i3](https://github.com/i3/i3), [Sway](https://github.com/swaywm/sway), [Hyprland](https://github.com/hyprwm/Hyprland), and [KWin](https://github.com/KDE/kwin). No upstream implementation code has been copied into this project.

## Contributing

Bug reports, questions, and pull requests are welcome through the issue tracker and contribution process of the repository hosting this checkout. Please include the desktop session, protocol, relevant `aw-limiter doctor` output, and steps to reproduce. Do not include ActivityWatch API keys, browsing URLs, or other private data in reports.

Keep compatibility claims tied to the [manual test matrix](docs/manual-test-matrix.md), run the relevant checks from [Development](#development), and document desktop-specific behavior when changing an adapter. Changes to restriction behavior should preserve user data and use normal close requests where possible.

## License

MPL-2.0 © aw-limiter contributors. See [LICENSE](LICENSE).
