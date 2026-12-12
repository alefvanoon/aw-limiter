# Architecture

## Current implementation boundary

The repository is one Rust package. The daemon owns the blocked application set and enforcement controller; backends own desktop-specific window operations. The common interface allows backend selection at runtime without putting desktop policy in the daemon. The daemon detects automatically by default; `aw-limiter daemon --backend KIND` can force a supported backend and keeps that choice through reconnection attempts.

```text
CLI ── bounded JSON over user Unix socket ── daemon event loop
                                                 │
                                      enforcement controller
                                                 │
                                        DesktopBackend trait
                                                 │
                                      i3 / Sway IPC adapter

Browser ── loopback HTTP app ───────────────────┘
           ├── bounded policy and timer commands through daemon event loop
           └── read-only ActivityWatch daily usage query

daemon event loop ◀── budget evaluations ── budget monitor ── ActivityWatch API
```

Control replies include a human-readable `error` and, on new daemons, a
machine-readable `error_code`. The optional code preserves typed failures such
as unsupported desktop operations so the CLI can return the correct exit status;
clients treat replies from older version-1 daemons without a code as remote
errors without mislabeling them as malformed replies.

The repository implements i3/Sway IPC, generic X11 EWMH/ICCCM, Hyprland IPC, a KWin script bridge, and a GNOME Shell source prototype. The Rust adapters compile and have protocol or unit tests; GNOME JavaScript has syntax checks and Node tests for receipt-state validation. The GNOME prototype is omitted from release archives because no Shell major has been runtime-verified. i3 is the only desktop environment fully runtime-verified here. The manual matrix records pending Sway, generic X11 window-manager, Plasma, GNOME, and Hyprland checks. Brave Focus blocking, unblock, daemon-disconnect cleanup, and an ActivityWatch daily-limit redirect were smoke-tested with an isolated profile and temporary native-host registration. The smoke required `--no-sandbox --no-zygote`; normal sandboxed and graphical Brave startup remain unverified. Environment detection must not mistake XWayland's `DISPLAY` for a generic X11 session when Wayland is active.

## Module responsibilities

- `desktop/model.rs`: opaque window IDs scoped by backend connection, normalized window metadata, and window events.
- `desktop/backend.rs`: object-safe async interface, capabilities, reversible restriction operations, graceful close requests, and restore receipts.
- `desktop/detection.rs`: environment hints, desktop priority, live i3/Sway IPC validation, and explicit unavailable results when a required desktop bridge cannot connect.
- `desktop/backends/i3_sway.rs`: bounded i3-compatible IPC framing, tree parsing, event subscription, reversible scratchpad movement, workspace and floating-state restoration, and protocol-checked close requests.
- `desktop/backends/x11.rs`: EWMH client discovery and focus, X property/event subscriptions, per-window ICCCM minimization checks, and receipt-based restoration.
- `desktop/backends/hyprland.rs`: short-lived command socket requests, bounded socket2 events, session-scoped client IDs, and reversible special-workspace restrictions.
- `desktop/backends/kde.rs`: KWin script D-Bus bridge with versioned snapshots/events, bounded command polling, identity checks, ownership-token restoration, and guarded ownership rebinding after script reloads.
- `desktop/backends/gnome.rs`: GNOME Shell D-Bus client with versioned normalized window events and per-window minimize/restore/close support checks.
- `desktop/backends/mock.rs`: in-memory backend for enforcement tests; never selected by the real detector.
- `enforcement/matcher.rs`: exact case-insensitive alias matching across app ID, desktop app ID, X11 class and instance; titles do not identify apps.
- `enforcement/controller.rs`: independent manual, Focus, and budget reasons; Focus close-request tracking, idempotent reversible receipts, event reaction, reconciliation, and restoration.
- `ipc/`: versioned newline-delimited JSON over a mode-0600 Unix socket. Request size and active client count are bounded; a file lock prevents concurrent daemons and stale sockets are only removed when no listener owns them. Daemon-backed desktop watches use a bounded broadcast stream with explicit lag reporting and disconnect cleanup.
- `daemon.rs` owns the current policy and enforcement controller. The event loop handles CLI commands, dashboard writes, desktop events, and budget evaluations. It publishes snapshots for the dashboard's read endpoints.
- `daemon/desktop_session.rs` forwards window events, retries disconnected sessions with capped backoff, and hands the event loop a subscribed backend with a fresh window snapshot. On reconnect, the daemon first recovers identifiable orphaned restrictions, then refreshes the snapshot and reapplies active policy.
- `daemon/policy.rs` prepares dashboard rules, merges discovered app identities, and builds the application matcher and catalog view.
- `daemon/budget_monitor.rs` queries ActivityWatch and sends an evaluation tagged with the revision of the rules it used. It has no access to the controller or desktop. Existing budget blocks survive query failures and are reset only at startup or a local-day boundary, not on ordinary same-day policy edits.
- `cli.rs`: CLI parsing, daemon-backed desktop inspection and event streaming, direct-backend fallback when no daemon is available, daemon commands, JSON output, and diagnostics.
- `activitywatch.rs`: access to AW server info, bucket metadata, and read-only usage queries. It discovers this host's window and AFK watcher buckets, aggregates active durations by app without returning titles, bypasses environment proxies, rejects redirects, and caps each streamed response at 8 MiB before JSON decoding.
- `dashboard.rs`: versioned local Focus/daily-limit policy, atomic policy persistence, app-profile, and daemon-status schemas plus app-key validation.
- `dashboard_server.rs`: loopback-only Axum routes, embedded static assets, same-origin/session checks, body bounds, and bounded operations submitted to the daemon event loop.
- `timer.rs`: daemon-owned Pomodoro timer plus an untimed, count-up Focus Mode clock. Both states and the selected timer screen persist; older state files default to the Pomodoro screen. Jiff converts stored Unix-millisecond instants to local dates without relying on fixed-offset midnight arithmetic. Previously saved Focus Mode countdown sessions are kept until they finish; idle legacy countdown state migrates to the count-up timer. Invalid persisted timer data is moved to a unique quarantine file so it cannot prevent enforcement from starting; file access failures still stop startup visibly.
- `integrations/aw-limiter/dashboard/`: dependency-free HTML/CSS/JavaScript UI served from the daemon; browser code calls only same-origin aw-limiter routes.
- `enforcement/budget.rs`: compares AFK-filtered AW usage with per-app daily seconds and computes DST-aware local calendar-day intervals through Jiff.

The standalone web app has Focus, Distractions, Activity, and Settings views. Timer commands queue to the daemon event loop. The read-only daily ActivityWatch query runs independently so a slow local server cannot stall enforcement. App icon routes accept a known catalog key and read that launcher's resolved icon path.

## Backend decisions

### i3 and Sway

The adapter follows the compatible IPC framing, tree, event, and command interfaces documented by [i3](https://i3wm.org/docs/ipc.html) and [Sway](https://github.com/swaywm/sway/blob/master/sway/sway-ipc.7.scd). It uses separate command and event sockets. Window IDs include the backend name and a connection UUID so IDs from an old compositor session are not reused.

To hide a window, the backend adds an `aw-limiter` mark that encodes the original workspace and floating state, then moves the window to the compositor scratchpad. It does not move an unmarked window that is already in the user's scratchpad. On restoration it moves only its own marked window back, clears the compositor's scratchpad wrapper while preserving whether the window was originally floating, and removes the mark. If configured to restore on shutdown, startup also restores marked scratchpad windows left behind by a previous daemon process. The mark lets a fresh daemon connection identify those windows; the blocked application set itself is session-local and is not restored.

Focus uses a separate close operation. On i3 and Sway X11/XWayland windows, aw-limiter checks `WM_PROTOCOLS` and sends `WM_DELETE_WINDOW` only when advertised; unsupported clients are left untouched. Native Sway xdg-shell windows receive Sway's `kill` command, which sends the compositor's close request. A close request is tracked once per focused period and cleared when focus leaves the window, allowing a later focus attempt to send another close request. Closing the window or removing its Focus rule also clears the request. It has no restore receipt, so unblocking does not reopen an application. An application can ignore a request or present a confirmation, and aw-limiter never signals its process.

### Implemented adapters and runtime limits

- **Generic X11:** the x11rb adapter uses EWMH/ICCCM properties and events and reports minimize capability only when both the window manager and target window advertise support. The [EWMH specification](https://specifications.freedesktop.org/wm/latest/) does not make every operation mandatory. Runtime verification on non-i3 managers remains pending.
- **Hyprland:** the adapter uses the compositor's request and event sockets. Restrictions move a window to an aw-limiter-owned special workspace and restore only while the window remains there; minimize is explicitly unsupported. See [Hyprland IPC](https://wiki.hypr.land/ipc/).
- **KDE Plasma:** the Rust daemon exports a versioned session D-Bus bridge; the KWin script initiates registration, event delivery, command polling, and acknowledgments because scripts do not expose arbitrary methods. The implementation uses KWin's [scripting API](https://develop.kde.org/docs/plasma/kwin/api/); runtime verification remains pending.
- **GNOME:** the source prototype uses a GJS extension to expose Mutter window discovery and operations over session D-Bus. The version-sensitive [Meta.Window API](https://gnome.pages.gitlab.gnome.org/mutter/meta/class.Window.html) is accessed only through the extension. Minimize receipts live in a bounded expando on Shell's singleton `global`, using GJS's [expando support](https://github.com/GNOME/gnome-shell/blob/main/docs/js-coding-style.md), so extension reloads in the same Shell process reuse the receipt map synchronously. A process token scopes those receipts; a new Shell process starts with an empty map rather than restoring potentially reused window identifiers. This recovery path is covered by Node tests but has not been exercised in GNOME. The metadata lists no supported Shell major, so the prototype remains out of release archives.

The project researched [awatcher](https://github.com/2e3s/awatcher), ActivityWatch, aw-server-rust, i3, Sway, Hyprland and KWin. awatcher already observes windows on multiple desktops but is coupled to watcher/reporting behavior and does not provide the enforcement operations here. No upstream code was copied; integration choices are based on upstream protocol/API documentation. ActivityWatch metadata uses GET requests; usage uses a read-only POST to the documented [query endpoint](https://docs.activitywatch.net/en/latest/api/rest.html). The query intersects window events with `not-afk` intervals before aggregating by app.

## Event and enforcement behavior

The daemon event loop is the sole writer of the live policy and desktop enforcement state. The controller tracks windows changed by aw-limiter and reapplies restrictions when those windows become accessible again. Closing a window drops its receipt. A compositor disconnect disables enforcement. After subscribing to a new session, the loop installs the backend and refreshes the matcher before reconciling windows. The dashboard reflects the event stream's connection state, while CLI status can explicitly probe the backend.

`Auto` chooses hide when available, otherwise minimize. Manual and budget restrictions need list, events, a hide/minimize operation, and restore support. Focus separately needs list, events, and graceful-close support. Missing capabilities produce errors instead of claiming an app is protected. No strategy terminates processes.

## Policy and state

The daemon composes independent restriction reasons per application: manual CLI block, manual Focus, Pomodoro Focus, Focus Mode, and daily AW budget. Manual and timed Focus send normal close requests; manual block and budget restrictions hide and restore windows. Clearing one reason reconciles other active reasons. Policy changes serialize with window enforcement, and repeated budget updates retry any window operation that previously failed. Manual Focus is runtime-only. Pomodoro state and Focus Mode persist in the XDG state directory. Focus Mode counts up until ended; pausing a focus timer releases that session's restriction reason, and resuming reapplies it. Existing saved countdown sessions are allowed to reach their original deadline, while idle legacy countdown state migrates to the count-up timer. Focus Mode can overlap break timers without changing their state. The daemon schedules the earliest deadline, checks it after suspend or clock changes, and notifies when a countdown completes. Daily budget rules count AW active time excluding AFK intervals, query immediately on daemon start and every 60 seconds, and retain known budget blocks during AW failures.

## Application discovery

`desktop::app_catalog` reads `.desktop` launchers from XDG data directories, with user entries taking priority over system entries. It derives exact aliases from desktop-file IDs, `StartupWMClass`, `TryExec`/`Exec`, and the selected backend's app ID, class, and instance fields. It excludes hidden and non-application launchers, treats hidden user entries as masks for lower-priority copies, merges currently running windows, marks colliding aliases as ambiguous, and never reads titles as identity. The page can request a rescan with `POST /api/apps/refresh`; catalogs are not polled in the background. These rules follow the [Freedesktop Desktop Entry Specification](https://specifications.freedesktop.org/desktop-entry/latest-single/).

The dashboard policy stores selected app names and match aliases next to Focus selections, daily limits, ActivityWatch connection details, and enforcement preferences. The daemon saves a new policy before applying window operations. It then replaces the matcher and enforcement settings and wakes the budget monitor with the new rule revision. The event loop discards older evaluations and clears blocks for removed daily limits even if ActivityWatch is unavailable. Older JSON policies deserialize missing settings to local defaults. All user-facing settings are changed in the dashboard.

## Standalone browser dashboard

The daemon binds a random port on `127.0.0.1` and serves the static UI and same-origin JSON API. The `aw-limiter dashboard` CLI command asks the daemon for the current URL through the existing user Unix socket. The listener is session-scoped and stops with the daemon; its URL and cookie change on restart. The page can still load when ActivityWatch is down, while daily-limit health is shown as unavailable.

The browser reads `/api/status`, `/api/policy`, and `/api/timer`, writes validated policy with `PUT /api/policy`, toggles manual Focus with `POST /api/focus`, controls timer state with authenticated `POST /api/timer`, reads ActivityWatch app totals from `GET /api/usage`, and refreshes the app catalog with authenticated `POST /api/apps/refresh`. Timer commands queue to the daemon. The read-only usage handler queries ActivityWatch independently so a slow local server cannot stall enforcement. Status includes discovered apps for compact rows and Settings diagnostics. App icon routes accept a known catalog key and read that launcher's resolved icon path.

## Brave website restrictions

ActivityWatch foreground-window matching uses a case-insensitive, anchored allowlist of known Brave browser names and app IDs. This prevents unrelated applications whose identifiers merely contain “brave” from contributing to site limits.

Website policy uses canonical hostnames in `focus_sites` and `daily_site_limits`. Focus rules follow the same effective Focus state as application rules, while daily site budgets are evaluated independently so ending Focus never clears a budget block. ActivityWatch web buckets are discovered by metadata, and the query follows the AW web UI pattern: it intersects web-tab events with foreground Brave window events and non-AFK periods, then Rust aggregates by host. If the local web watcher or AFK bucket is missing, website totals are reported unavailable and existing site budget blocks are retained.

The dashboard's `GET /api/websites` returns host totals and whether a native browser connection is present. The separate `extensions/brave` Manifest V3 extension subscribes to effective host rules over Chromium Native Messaging. `aw-limiter-native-host` validates the extension origin, opens a persistent subscription over the mode-0600 Unix socket, and relays newline JSON snapshots as length-prefixed browser messages. The extension turns those snapshots into top-level-navigation `declarativeNetRequest` session redirects and removes all session rules on disconnect. The daemon sends only hostname/reason pairs to the extension, not full URLs or page titles. Focus and ActivityWatch daily-limit redirects were runtime-smoke-tested in an isolated headless profile. A normal graphical profile and Brave's sandboxed startup still require verification; see the [manual test matrix](docs/manual-test-matrix.md).

Mutating requests must present the exact loopback `Host`, same-origin `Origin`, and a per-daemon HttpOnly `SameSite=Strict` cookie. The server sends no CORS headers, rejects other Host values, and caps request bodies at 64 KiB. The listener binds only to IPv4 loopback. Saving ActivityWatch settings wakes the budget monitor to use the new connection immediately; saving daily limits also triggers an immediate evaluation. Normal checks remain one minute apart. The manual `focus on/off` switch is runtime-only and starts off after daemon restart. Saved Pomodoro or Focus Mode sessions load from XDG state; if still active, the daemon reconciles their Focus restrictions at startup.

## Configuration and state

User settings are configured in the dashboard and stored under absolute `$XDG_CONFIG_HOME/aw-limiter/dashboard-policy.json`, or `~/.config/aw-limiter/dashboard-policy.json` when `XDG_CONFIG_HOME` is unset or non-absolute and `HOME` is absolute. If neither root is absolute, startup reports a configuration error. Runtime IPC uses `$XDG_RUNTIME_DIR/aw-limiter/control.sock`; if `XDG_RUNTIME_DIR` is unset or non-absolute, it uses `$XDG_STATE_HOME/aw-limiter/runtime/control.sock` when `XDG_STATE_HOME` is absolute, otherwise `~/.local/state/aw-limiter/runtime/control.sock`. The socket directory is owner-checked and mode 0700, the socket is mode 0600, and binding rejects ancestors writable by other users unless they have the sticky bit. Manual CLI block state is session-local. Backend-specific recovery can reclaim only windows positively identified as aw-limiter-owned, after which the daemon reconciles persisted policy, daily limits, and running timer sessions. Paused timer sessions remain resumable but do not enforce restrictions. Ambiguous windows are left untouched. On graceful shutdown the daemon attempts to restore affected windows according to the saved setting.

## Security and limits

The daemon runs as the logged-in user. It exposes no LAN listener, does not execute commands from IPC, does not elevate privileges, and does not kill processes. The HTTP dashboard is restricted to loopback and the CLI uses a Unix socket. Users can stop the daemon or move windows themselves; this is a voluntary productivity tool, not a security sandbox.
