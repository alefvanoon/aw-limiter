# aw-limiter

[![standard-readme compliant](https://img.shields.io/badge/readme%20style-standard-brightgreen.svg?style=flat-square)](https://github.com/RichardLitt/standard-readme)
[![CI](https://github.com/alefvanoon/aw-limiter/actions/workflows/ci.yml/badge.svg)](https://github.com/alefvanoon/aw-limiter/actions/workflows/ci.yml)

[![Latest release](https://img.shields.io/github/v/release/alefvanoon/aw-limiter)](https://github.com/alefvanoon/aw-limiter/releases/latest)
[![Downloads](https://img.shields.io/github/downloads/alefvanoon/aw-limiter/total)](https://github.com/alefvanoon/aw-limiter/releases)

**A focus timer for Linux that can close or hide distracting apps and pause websites in Brave.**

[Download for Linux](https://github.com/alefvanoon/aw-limiter/releases/latest) · [Install and upgrade](docs/install.md) · [Desktop compatibility](#compatibility)

![Pomodoro timer set to 25 minutes in the aw-limiter dashboard](docs/screenshots/focus.png)

Choose a Pomodoro or an open-ended focus session. Close the dashboard whenever you like. The daemon keeps the timer and restrictions running. Connect ActivityWatch for daily limits based on active usage. Focus sessions work without it.

<details>
<summary>See app selection and settings</summary>

![Select distracting applications](docs/screenshots/distractions.png)

![Configure session lengths, ActivityWatch and window behavior](docs/screenshots/settings.png)

</details>

## Table of Contents

- [Security](#security)
- [Background](#background)
- [Install](#install)
  - [Dependencies](#dependencies)
  - [Build](#build)
  - [Brave website extension](#brave-website-extension)
  - [Desktop bridges](#desktop-bridges)
- [Usage](#usage)
  - [CLI](#cli)
  - [Dashboard](#dashboard)
  - [Focus and application limits](#focus-and-application-limits)
- [Privacy](#privacy)
- [Compatibility](#compatibility)
- [Configuration](#configuration)
- [Troubleshooting](#troubleshooting)
- [Development](#development)
- [Releases](#releases)
- [Changelog](#changelog)
- [Thanks](#thanks)
- [Contributing](#contributing)
- [License](#license)

## Security

aw-limiter is a voluntary productivity tool, not a security sandbox. It does not prevent a user from stopping the daemon, using another browser, or moving windows manually.

The daemon requires no root privileges. Its control socket is stored under `$XDG_RUNTIME_DIR/aw-limiter/control.sock` and created with owner-only permissions. If `XDG_RUNTIME_DIR` is unset or non-absolute, aw-limiter uses `$XDG_STATE_HOME/aw-limiter/runtime/control.sock` when `XDG_STATE_HOME` is absolute, otherwise `~/.local/state/aw-limiter/runtime/control.sock`. The dashboard binds to loopback on an ephemeral port and requires a same-origin session cookie for changes.

ActivityWatch API keys are sent to loopback endpoints over HTTP or to remote endpoints only over HTTPS. The client rejects remote HTTP endpoints and does not follow redirects.

The Brave extension receives restriction rules over Chromium Native Messaging. It checks open tab hostnames locally and sends only matching hostnames to its own content script; unblocked tabs receive only an unblock signal. Full page URLs, titles, and page contents are not sent to the daemon. The extension requests access to all sites and the scripting permission so it can cover matching pages that were already open when a rule starts. Focus and daily-limit rules apply only in Brave profiles where the extension is enabled. If a matching tab cannot be covered (for example, because Brave denies script injection), the daemon reports the failure while new top-level navigations remain blocked; close or refresh the affected tab after resolving the extension issue.

See [SECURITY.md](SECURITY.md) for private vulnerability reporting and [`docs/privacy.md`](docs/privacy.md) for the data flow.

## Background

ActivityWatch provides historical active time through its read-only API. The daemon handles desktop enforcement and serves the dashboard on the local machine. The CLI uses a per-user Unix socket. See the [architecture](ARCHITECTURE.md) for backend details.

Brave website Focus rules and a live ActivityWatch daily-limit redirect have been smoke-tested with isolated profiles. A normal sandboxed Brave launch failed here because this host rejected user namespace creation; normal sandboxed operation on a standard Linux desktop still needs verification. Website smoke tests used `--no-sandbox --no-zygote`. The GNOME prototype has no supported Shell major and is omitted from release archives; its receipt-state logic is unit-tested but still needs a live Shell test. i3 is the only desktop environment fully exercised end to end here.

The timer, application selection, daily limits, and website selection live in aw-limiter's own web app; they are not configured in the ActivityWatch dashboard. ActivityWatch is accessed through its read-only HTTP API, which defaults to `http://localhost:5600/`.

## Install

Download the [Linux release](https://github.com/alefvanoon/aw-limiter/releases)
for x86_64 or aarch64, [verify and extract the archive](docs/install.md#install-a-prebuilt-linux-release),
then run `./install.sh`. Start `aw-limiter daemon` in your desktop session.
Arch Linux users can [build either the source or binary package](packaging/aur/README.md).

The current source installer adds **aw-limiter** to your application menu. Select it to start or reuse the daemon and open the dashboard. [Login startup](docs/install.md#desktop-launcher-and-login-startup) is optional. The original v0.1.0 archives predate the launcher.

### Dependencies

- Linux. Source builds require Rust 1.89 or newer with Cargo.
- Node.js 22.13 or newer to run dashboard, Brave, and KWin bridge tests.
- i3/Sway, Hyprland, generic EWMH X11, or KDE Plasma with the KWin bridge for window discovery and enforcement. The GNOME Shell bridge is a source prototype and is not included in release archives; GNOME Wayland remains unsupported until a Shell major is runtime-verified and listed in its extension metadata.
- ActivityWatch for application daily limits and site usage limits.
- Brave for website enforcement.
- The aw-limiter Brave extension for website blocking. ActivityWatch's browser extension is needed only for website usage history and daily site limits.

The daemon has no graphical-toolkit dependency. The dashboard is served locally by the daemon.

### Build

From a checkout of this repository (use `--locked` to build the committed dependency graph):

```bash
cargo build --locked --release --bins
install -Dm755 target/release/aw-limiter ~/.local/bin/aw-limiter
install -Dm755 target/release/aw-limiter-native-host ~/.local/bin/aw-limiter-native-host
```

Prebuilt Linux x86_64 archives are attached to tagged releases. Install from an archive using [`docs/install.md`](docs/install.md).

On Arch Linux, install Rust and Git, then build from this checkout:

```bash
sudo pacman -S --needed rustup git
rustup default stable
cargo build --locked --release --bins
```

For a source checkout, see [`docs/install.md`](docs/install.md) and use the `scripts/install.sh` / `scripts/uninstall.sh` helpers. Prebuilt release archives use the manual install steps in that guide and include the uninstaller. Both flows install into the current user's home directory and do not require root.

Ensure `~/.local/bin` is on `PATH`. No configuration file is required. Start the daemon from the desktop session so it inherits the active compositor IPC environment:

```bash
aw-limiter daemon
```

An optional user service unit is available at [`integrations/systemd/aw-limiter.service`](integrations/systemd/aw-limiter.service). It follows `graphical-session.target`; before enabling it, ensure the user service manager receives the session's `I3SOCK`, `SWAYSOCK`, or compositor environment. Some standalone window managers do not activate that target, so start the service from their session startup or run the daemon directly.

### Brave website extension

1. Open `brave://extensions`, enable **Developer mode**, and select **Load unpacked**.
2. Choose this checkout's `extensions/brave` directory and copy the extension ID shown by Brave.
3. Register the user-level native messaging host:

   ```bash
   aw-limiter browser install EXTENSION_ID
   ```

4. Restart Brave so it discovers the native host manifest.
5. Install and enable ActivityWatch's `aw-watcher-web` extension in Brave to provide site-usage data.

### Desktop bridges

KDE Plasma uses a KWin script; install and enable it using the steps in
[`docs/install.md`](docs/install.md). The GNOME Shell integration is a source
prototype, is omitted from release archives, and lists no supported Shell major
until a real GNOME session has been tested. Other sessions use their native IPC
or generic X11 backend where available.

By default, the native host manifest is placed under `~/.config/BraveSoftware/Brave-Browser/NativeMessagingHosts/`; `XDG_CONFIG_HOME` can select another conventional config root. Flatpak Brave and Brave installations using a custom `--user-data-dir` or another native-host directory are unsupported. Website blocking works without ActivityWatch history; daily website limits require a local Brave web bucket and a matching AFK bucket. Generic Chrome buckets are not used for Brave limits, so aw-limiter will not charge Chrome browsing to Brave.

## Usage

### CLI

Start the daemon in one terminal:

```bash
aw-limiter daemon
```

Automatic detection is the default. To force a backend for a session, pass
`--backend` with `auto`, `i3`, `sway`, `x11`, `kde`, `gnome`, or `hyprland`:

```bash
aw-limiter daemon --backend i3
```

The selected backend is reused after compositor disconnects. An explicit
selection reports a connection error if that backend is unavailable. Use
`aw-limiter desktop detect --backend i3` to probe a backend without starting the
daemon.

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

For temporary command-line restriction, use `aw-limiter desktop block APP` and `aw-limiter desktop unblock APP`. The daemon also supports `aw-limiter desktop blocked`.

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

The daemon keeps the timer running when the dashboard is closed. Timer, policy, and limited backend recovery state are persisted. On startup, backends recover only restrictions they can positively identify as aw-limiter-owned, then the daemon reconciles the active policy and timer; a window with ambiguous ownership is left untouched.

### Focus and application limits

The Pomodoro timer defaults to 25 minutes of Focus, a 5-minute Short Break, and a 15-minute Long Break. Focus Mode can count up or run a configurable countdown; either mode restricts the selected applications and websites while running, until it is reset, ended, or its countdown completes. Pausing a focus timer stops progress and releases that session's restrictions; resuming reapplies them. Focus Mode and break timers can run together, while two active focus timers cannot overlap. Daily-limit restrictions run independently and remain active when Focus ends. Focus sessions, including Focus Mode elapsed time, contribute to daily and weekly focus totals.

Application daily limits use ActivityWatch active time for the local calendar day, excluding time marked AFK. The daemon checks budgets at startup and every 60 seconds. If ActivityWatch is unavailable, it retains known budget blocks and reports the monitor state in the dashboard.

Website Focus rules apply during Pomodoro Focus and Focus Mode. When a restriction starts, the Brave extension locally checks open tab hostnames and covers matching pages with a blocking overlay; the page stays loaded so in-progress work is preserved. Daily site limits use foreground Brave time and exclude AFK periods. A configured domain includes its subdomains. aw-limiter stores hostnames and durations, not browsing paths, titles, or query strings.

i3/Sway manual and daily-limit restrictions move windows to the compositor scratchpad and restore windows that aw-limiter moved. Focus requests a normal window close so the application can save work or ask for confirmation. aw-limiter does not send process signals; an application may decline the close request or keep background processes running.

## Privacy

aw-limiter has no account system or telemetry service. It reads usage data from the configured ActivityWatch server and stores settings and timer totals locally. The Brave bridge sends hostnames and restriction reasons, without page paths or titles. Read the [privacy notes](docs/privacy.md) before enabling broad site access for the extension.

## Compatibility

An environment is marked runtime-tested only after being exercised in that desktop session. Build or unit-test success alone is not runtime verification.

| Environment | Implementation status | Runtime status |
|---|---|---|
| i3 / X11 | Implemented | Runtime-verified: window listing, focus, events, graceful Focus close, and scratchpad hide/restore for tiled and floating windows. Automated tests cover pause releasing Focus enforcement and resume reapplying it; a live i3 test confirmed a matching window remains visible while paused and is closed gracefully after resume. |
| Sway / Wayland | Implemented using i3-compatible IPC | Sway/XWayland discovery, events and scratchpad hide/restore passed in headless CI. Native Wayland metadata and real-session verification remain pending. |
| Generic X11 (XFCE, Cinnamon, MATE, Openbox) | Implemented with EWMH discovery/events and ICCCM minimize/restore where supported | Openbox/Xvfb discovery, events, minimize and restore passed in CI. XFCE, Cinnamon and MATE need individual session tests. |
| KDE Plasma 6 (Wayland/X11) | KWin script and session D-Bus bridge implemented; compiled and protocol-tested | Script-reload ownership recovery has Rust and script-level regression tests; Plasma runtime verification is pending. Install the KWin script described in [`docs/install.md`](docs/install.md) |
| GNOME (Wayland/X11) | Source prototype and session D-Bus adapter; Rust protocol tests, JavaScript syntax check, and receipt-state unit tests | Runtime verification pending; no installable extension or supported Shell major is shipped |
| Hyprland | Native command and event sockets | Native Wayland discovery, focus, special workspace hide/restore and close passed in a NixOS VM with a VirtIO GPU. Interactive desktop testing remains pending. |
| ActivityWatch application limits | Implemented | A one-second daily limit blocked a disposable Xmessage window on i3 and graceful daemon shutdown restored its original workspace. Live AFK-exclusion, outage-retention, and day-rollover checks remain pending. |
| Brave website enforcement | MV3 extension and native host implemented | Focus block/unblock, daemon-disconnect cleanup, ActivityWatch daily-limit redirect, and an already-open-page overlay preserving form state were smoke-tested with isolated profiles. Ordinary sandboxed Brave startup remains unverified. |

See the [v0.1.0 CI results](https://github.com/alefvanoon/aw-limiter/actions/runs/49108528825) and [manual test matrix](docs/manual-test-matrix.md) for detailed verification status and remaining checks. Wayland has no universal window-management API, so KDE and GNOME use desktop-specific bridges, while Sway and Hyprland use their compositor IPC.

## Configuration

All user-facing settings are managed in the dashboard. No TOML file needs to be created or edited. The policy is stored at `$XDG_CONFIG_HOME/aw-limiter/dashboard-policy.json` when `XDG_CONFIG_HOME` is absolute, or `~/.config/aw-limiter/dashboard-policy.json` when `HOME` is absolute. Timer preferences and session totals are stored under absolute `$XDG_STATE_HOME/aw-limiter/`, or `~/.local/state/aw-limiter/` when `XDG_STATE_HOME` is unset or non-absolute. If neither an absolute XDG directory nor an absolute `HOME` is available for a required path, aw-limiter reports a configuration error rather than writing relative to the launch directory.

The daemon stores its local IPC socket and per-user single-instance lock at the socket path described above. The dashboard uses an ephemeral loopback-only port while the daemon is running; the port changes after restart.

## Troubleshooting

- **Backend unavailable:** run `aw-limiter desktop detect --json` and confirm `I3SOCK` or `SWAYSOCK` points to a live compositor IPC socket.
- **Daemon is initializing:** it retries transient compositor startup errors with backoff capped at 30 seconds. `aw-limiter stop` remains available during the wait; other commands report that initialization is in progress.
- **Daemon unavailable:** start `aw-limiter daemon` from the graphical session, then retry the CLI command.
- **The daemon cannot decode a desktop command:** stop the old daemon and restart `aw-limiter daemon` after upgrading the CLI.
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
cargo clippy --locked --all-targets --all-features -- -D warnings
cargo test --locked --all-targets --all-features
sh scripts/test-timezones.sh
cargo build --locked --release --all-features --bins
cargo deny --locked --all-features check
sh scripts/test-web.sh
sh scripts/test-install.sh
sh scripts/test-x11-runtime.sh
sh scripts/test-i3-runtime.sh
sh scripts/test-sway-runtime.sh
AQ_DRM_DEVICES=/dev/dri/cardN HYPRLAND_BINARY=/path/to/Hyprland AW_LIMITER_WAYLAND_TEST_CLIENT=/usr/bin/weston-simple-shm sh scripts/test-hyprland-runtime.sh
```

The headless X11 runtime test requires Xvfb, Openbox, and `x11-utils`; the i3 runtime test requires Xvfb and i3; the Sway runtime test requires Sway, XWayland, and a headless-capable wlroots build; the Hyprland runtime test requires a Hyprland build, Weston test client, D-Bus session, and a dedicated virtual DRM device (replace `cardN` with the VKMS card available to your seat). CI installs or fetches these dependencies. The Sway test covers compositor IPC and an XWayland window, not native Wayland application metadata. CI runs the Hyprland test inside a NixOS VM with a VirtIO GPU. Install `cargo-deny` using the steps in [`docs/dependencies.md`](docs/dependencies.md) before running the dependency policy check. The remaining desktop and website integration matrix requires the appropriate graphical session, ActivityWatch, and Brave. Consult [`ARCHITECTURE.md`](ARCHITECTURE.md) and [`docs/manual-test-matrix.md`](docs/manual-test-matrix.md) before changing backend behavior. CI checks the declared Rust 1.89 floor and stable; its passing checks are the release baseline.

## Releases

Tagged `vX.Y.Z` releases are built only after the Rust, browser/bridge, dependency, headless i3, Sway/XWayland, Hyprland/native-Wayland, and Openbox/X11 CI jobs pass. The release workflow checks that the tag matches `Cargo.toml`, then publishes x86_64 and aarch64 GNU/Linux archives, Brave and KWin bundles, an Arch recipe, SHA-256 checksums and signed build attestations. Source builds remain available for other architectures. Review [`RELEASING.md`](RELEASING.md) and the [manual desktop matrix](docs/manual-test-matrix.md) before tagging; a green build does not replace runtime verification in each advertised desktop session.

Rust dependency security and license checks run in CI. Release archives include a generated [third-party dependency inventory and license texts](docs/dependencies.md).

## Changelog

Release history follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and Semantic Versioning. See [CHANGELOG.md](CHANGELOG.md).

## Thanks

The project follows public interfaces and documentation from [ActivityWatch](https://github.com/ActivityWatch/activitywatch), [aw-server-rust](https://github.com/ActivityWatch/aw-server-rust), [awatcher](https://github.com/2e3s/awatcher), [i3](https://github.com/i3/i3), [Sway](https://github.com/swaywm/sway), [Hyprland](https://github.com/hyprwm/Hyprland), and [KWin](https://github.com/KDE/kwin). No upstream implementation code has been copied into this project.

## Contributing

Bug reports, questions, and pull requests are welcome through the [aw-limiter issue tracker](https://github.com/alefvanoon/aw-limiter/issues) and the contribution process in this repository. Please include the desktop session, protocol, relevant `aw-limiter doctor` output, and steps to reproduce. Do not include ActivityWatch API keys, browsing URLs, or other private data in reports.

Keep compatibility claims tied to the [manual test matrix](docs/manual-test-matrix.md), run the relevant checks from [Development](#development), and document desktop-specific behavior when changing an adapter. Changes to restriction behavior should preserve user data and use normal close requests where possible.

See [CONTRIBUTING.md](CONTRIBUTING.md) for the development and review checklist. Report security issues through the private route in [SECURITY.md](SECURITY.md).

## License

MPL-2.0 © aw-limiter contributors. See [LICENSE](LICENSE).
