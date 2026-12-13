# aw-limiter

[![standard-readme compliant](https://img.shields.io/badge/readme%20style-standard-brightgreen.svg?style=flat-square)](https://github.com/RichardLitt/standard-readme)
[![CI](https://github.com/alefvanoon/aw-limiter/actions/workflows/ci.yml/badge.svg)](https://github.com/alefvanoon/aw-limiter/actions/workflows/ci.yml)
[![Latest release](https://img.shields.io/github/v/release/alefvanoon/aw-limiter)](https://github.com/alefvanoon/aw-limiter/releases/latest)
[![Downloads](https://img.shields.io/github/downloads/alefvanoon/aw-limiter/total)](https://github.com/alefvanoon/aw-limiter/releases)

**A Linux focus timer that closes distracting apps and blocks websites in Brave.**

[Download for Linux](https://github.com/alefvanoon/aw-limiter/releases/latest) · [Quick start](#quick-start) · [Check your desktop](#desktop-compatibility)

![Pomodoro timer set to 25 minutes in the aw-limiter dashboard](docs/screenshots/focus.png)

## Features

- **Choose your pace.** Run a Pomodoro, set a custom countdown, or count up until you're done.
- **Choose your distractions.** Select apps and websites once. Focus applies your rules even when you reopen an app.
- **Close the dashboard.** The background daemon keeps time, enforces restrictions, and saves session progress.
- **Set daily limits.** Connect [ActivityWatch](https://activitywatch.net/) to limit active time in apps and on websites. Focus works without it.

<details>
<summary>See app selection and settings</summary>

![Select distracting applications](docs/screenshots/distractions.png)

![Configure session lengths, ActivityWatch and window behavior](docs/screenshots/settings.png)

</details>

## Table of Contents

- [Install](#install)
- [Quick start](#quick-start)
- [How it works](#how-it-works)
- [Desktop compatibility](#desktop-compatibility)
- [ActivityWatch and Brave](#activitywatch-and-brave)
- [CLI reference](#cli-reference)
- [Troubleshooting](#troubleshooting)
- [Privacy and security](#privacy-and-security)
- [Documentation](#documentation)
- [Contributing](#contributing)
- [License](#license)

## Install

Choose one installation method. Run aw-limiter as your regular desktop user.

| Method | Instructions |
|---|---|
| Linux download | [Download the archive and SHA256SUMS](https://github.com/alefvanoon/aw-limiter/releases/latest) for x86_64 or aarch64 with glibc 2.35+. [Verify and extract](docs/install.md#install-a-prebuilt-linux-release), then run `./install.sh` inside the extracted directory. |
| Arch Linux | [Build the binary or source package](packaging/aur/README.md) with `makepkg`. Both repository recipes include the desktop launcher. |
| From source | Install Git and Rust 1.89+ with Cargo, then run the commands below. |

```sh
git clone https://github.com/alefvanoon/aw-limiter.git
cd aw-limiter
scripts/install.sh
```

For per-user installs, make sure `~/.local/bin` is on your `PATH`. The desktop launcher uses `xdg-open` from `xdg-utils`. For optional session notifications, install `notify-send` (provided by `libnotify` on Arch). [Login startup](docs/install.md#desktop-launcher-and-login-startup) is off by default.

## Quick start

1. **Open aw-limiter.** With the current source installer or repository Arch recipes, choose **aw-limiter** in your application menu or run `aw-limiter-launch`. With the original **v0.1.0 downloads**, run `aw-limiter daemon` in a graphical session, leave it running, and open the URL it prints.
2. **Select an app.** In **Distractions**, search for an app you're ready to close, turn on its Focus switch, and click **Save changes**. Save any open work first.
3. **Start a session.** Go to **Focus → Pomodoro**, select **Focus**, and press **Start**. The first session lasts 25 minutes.
4. **Take a break.** Pause or end the session to release its restrictions. You can reopen closed apps yourself.

To return later, run `aw-limiter dashboard` and open the printed URL in your browser. The URL can change when the daemon restarts. Configure everything in aw-limiter's dashboard without editing a config file.

## How it works

**Pomodoro** starts with 25 minutes of focus, a 5-minute short break, and a 15-minute long break. **Focus Mode** offers an open-ended **Timer** or a **Countdown**. Change durations in **Settings** and review today's sessions and weekly totals in **Activity**.

Focus asks matching windows to close normally. Apps can prompt you to save, decline the request, or keep background processes running. aw-limiter never kills processes. Pausing releases the timer's restrictions and resuming reapplies them.

**Manual Focus**, **timer sessions**, **manual app blocks**, and **daily limits** work independently. For example, ending a timer leaves an exhausted daily limit in effect. Manual app blocks and daily limits hide or minimize windows where supported. On i3 and Sway, aw-limiter uses the scratchpad and restores only windows it moved.

## Desktop compatibility

| Desktop | Verification |
|---|---|
| i3 · X11 | Tested in a live desktop session, including close, pause, resume, hide and restore |
| Sway · Wayland | Headless tests passed with XWayland windows. Native Wayland windows remain unverified. |
| Openbox · X11 | Discovery, events, minimize and restore passed under Xvfb |
| XFCE, Cinnamon, MATE · X11 | Generic X11 backend implemented. Individual sessions unverified. |
| Hyprland · Wayland | Native Wayland hide, restore and close passed in a VM. Interactive testing pending. |
| KDE Plasma 6 · Wayland and X11 | [KWin script](docs/install.md#kde-plasma-6-kwin-bridge) implemented. Live testing pending. |
| GNOME | Shell extension prototype only. Wayland unsupported. X11 fallback unverified. |

See the [desktop test matrix](docs/manual-test-matrix.md) for coverage and outstanding checks.

## ActivityWatch and Brave

### Daily limits

Start ActivityWatch with its window and AFK watchers. In **Settings**, check the server address (default `http://localhost:5600/`), buckets, and optional API key. Set limits in **Distractions** and review usage in **Activity**.

The daemon checks active time for the local calendar day at startup and every 60 seconds. It excludes AFK periods and retains known blocks if ActivityWatch becomes unavailable. Run `aw-limiter aw status` to check the connection.

### Block websites in Brave

1. Keep the unpacked extension in a permanent directory. Use `extensions/brave` in the release archive or source checkout, extract the standalone Brave ZIP, or use `/usr/share/aw-limiter/extensions/brave` with an Arch package.
2. Open `brave://extensions`, enable **Developer mode**, choose **Load unpacked**, and select that directory.
3. Copy the extension ID and run `aw-limiter browser install EXTENSION_ID`, replacing `EXTENSION_ID` with the copied value. Restart Brave.
4. In **Distractions → Websites**, add a domain, enable Focus, and click **Save website rules**. Rules include subdomains.

Focus covers matching open pages while preserving their contents and blocks new visits. Only profiles with the extension enabled are protected. If an open page cannot be covered, check the bridge status and refresh the tab after correcting the issue.

For **website history and daily limits**, also enable ActivityWatch's `aw-watcher-web` in Brave. These features require a local Brave web bucket and a matching AFK bucket. Chrome buckets are ignored.

Flatpak Brave and custom native-host directories are unsupported. Website blocking passed isolated profile tests. Normal sandboxed Brave operation still needs verification.

## CLI reference

Run commands in a second terminal while the daemon is running.

| Command | Purpose |
|---|---|
| `aw-limiter dashboard` | Print the dashboard URL |
| `aw-limiter status` | Check daemon and enforcement health |
| `aw-limiter doctor --json` | Diagnose configuration and desktop connectivity |
| `aw-limiter desktop detect --json` | Show the backend and capabilities |
| `aw-limiter desktop windows`<br>`aw-limiter desktop focused`<br>`aw-limiter desktop watch` | List windows, show the focused window, or stream events |
| `aw-limiter desktop block APP`<br>`aw-limiter desktop unblock APP`<br>`aw-limiter desktop blocked` | Manage temporary app blocks |
| `aw-limiter focus on`<br>`aw-limiter focus status`<br>`aw-limiter focus off` | Control Manual Focus independently of the timer |
| `aw-limiter aw status --json` | Check ActivityWatch and bucket selection |
| `aw-limiter stop` | Shut down gracefully |

For example, to check which apps are blocked and inspect Manual Focus, run

```sh
aw-limiter desktop blocked
aw-limiter focus status
```

Before running `aw-limiter focus on`, save at least one Focus app or website in **Distractions**. The command enables restrictions without starting a timer. Running `aw-limiter focus off` leaves an active timer's restrictions in place.

Desktop detection is automatic. To probe a specific backend before starting the daemon, run `aw-limiter desktop detect --backend i3`. To use it for the session, run `aw-limiter daemon --backend i3`. See `aw-limiter --help` for all commands.

## Troubleshooting

- **Daemon unavailable** — Start `aw-limiter daemon` from your graphical session. After upgrading, restart the daemon so it matches the CLI.
- **Backend unavailable** — Run `aw-limiter doctor`. On i3 or Sway, check that `I3SOCK` or `SWAYSOCK` points to the active session. On Plasma, check that the KWin script is enabled.
- **App missing** — Open the app and click **Refresh apps** in **Distractions**. Compare its identifiers with `aw-limiter desktop windows --json`.
- **App stays open** — Check for a save prompt. If the app declines a close request, focusing it again can trigger another request.
- **Restrictions persist after a session** — Check **Settings → Diagnostics → Manual Focus**, daily limits, and `aw-limiter desktop blocked`.

## Privacy and security

aw-limiter is a voluntary productivity tool. Anyone who can stop the daemon can bypass restrictions.

There are no accounts or telemetry. The daemon uses an owner-only Unix socket and serves the dashboard on loopback. ActivityWatch requests are read-only and require HTTPS for remote servers. Website usage is aggregated by hostname. The Brave bridge does not send page contents or full URLs to the daemon.

Read the [privacy and storage guide](docs/privacy.md) or [report a vulnerability privately](SECURITY.md).

## Documentation

- [Installation, upgrades and removal](docs/install.md)
- [Architecture and desktop backends](ARCHITECTURE.md)
- [Release process](RELEASING.md) and [changelog](CHANGELOG.md)
- [Dependency policy and third-party licenses](docs/dependencies.md)

## Contributing

See the [contributor guide](CONTRIBUTING.md) for development setup, tests, and pull requests. When [reporting a bug](https://github.com/alefvanoon/aw-limiter/issues), include your desktop, display protocol, reproduction steps, and redacted `aw-limiter doctor` output. Remove private URLs, window titles, and API keys.

### Acknowledgments

The project follows public interfaces and documentation from [ActivityWatch](https://github.com/ActivityWatch/activitywatch), [aw-server-rust](https://github.com/ActivityWatch/aw-server-rust), [awatcher](https://github.com/2e3s/awatcher), [i3](https://github.com/i3/i3), [Sway](https://github.com/swaywm/sway), [Hyprland](https://github.com/hyprwm/Hyprland), and [KWin](https://github.com/KDE/kwin). No upstream implementation code has been copied into this project.

## License

[MPL-2.0](LICENSE) © aw-limiter contributors.
