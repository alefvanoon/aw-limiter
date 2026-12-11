# aw-limiter standalone dashboard

Status: implementation direction selected by the user on 2026-12-07. This
design replaces the ActivityWatch custom visualization proposal.

**Implementation update (2026-12-11):** The manual Focus switch remains
runtime-only and starts off after daemon restart. Pomodoro and Focus Mode
timer sessions are a separate feature; their timer state is persisted and an
active session is reconciled with the selected applications when the daemon
starts.

## Intent

Provide a conventional browser dashboard for aw-limiter, separate from the
ActivityWatch web interface. Users can select Focus applications, set daily
active-time limits for configured application profiles, and see daemon and
enforcement health. ActivityWatch remains the source of historical usage.

The daemon serves the dashboard and owns all policy changes. The browser does
not connect to ActivityWatch directly and does not receive an AW API key.

## Goals

- Start the dashboard with `aw-limiter dashboard` after the daemon is running.
- Serve the UI and JSON API from an ephemeral port bound only to `127.0.0.1`.
- Keep policy decisions and desktop operations inside the existing daemon.
- Persist dashboard Focus app selection and daily limits in a versioned JSON
  policy file under the aw-limiter config directory.
- Continue using TOML for application aliases, backend selection, and AW
  connection details; use TOML policy values until the dashboard saves a
  policy file.
- Keep the explicit manual Focus switch runtime-only and off after daemon
  restart.
- Reuse ActivityWatch's existing active-time budget monitor and health status.
- Keep the dashboard usable when ActivityWatch is unavailable, while reporting
  the budget monitor as unhealthy.
- Keep HTTP requests bounded and protect mutating routes against cross-site
  requests and DNS rebinding.

## Non-goals

- Modify ActivityWatch settings, `custom_static`, or its web UI.
- Add a public, LAN-accessible, TCP management service.
- Add user accounts, cloud sync, process killing, or security enforcement.
- Add a graphical toolkit or frontend build pipeline.
- Replace the existing Unix socket CLI protocol.

## Approaches considered

1. **AW custom visualization — no longer selected.** It embeds controls in the
   Activity view, but depends on ActivityWatch server configuration and restart
   behavior. The user said embedding is unnecessary.
2. **Standalone dashboard served by the daemon — selected.** Serve a small
   dependency-free HTML/CSS/ES-module UI and same-origin JSON routes from a
   loopback-only Axum server. This keeps policy changes in the existing daemon
   and does not require CORS or browser access to the AW API.
3. **Separate web process or desktop GUI — not selected.** A second service or
   graphical toolkit adds installation and lifecycle overhead without helping
   the daemon remain the policy owner.

## Architecture

```text
Browser
  │ same-origin local HTTP, random port on 127.0.0.1
  ▼
Axum dashboard server ── bounded DashboardOperation channel
                                  │
                                  ▼
                           daemon event loop
                           ├── enforcement controller
                           ├── policy JSON persistence
                           └── AW budget monitor ── ActivityWatch API
```

The daemon binds `127.0.0.1:0` and reports the resulting URL through the
`aw-limiter dashboard` CLI command. The UI and API share one origin. No CORS
headers are enabled. Mutating API requests require the exact `Origin`, `Host`,
and a per-daemon HttpOnly, SameSite cookie set by the dashboard page. Request
bodies are limited to 64 KiB.

The browser uses these endpoints:

- `GET /api/status`: backend, Focus, blocked apps, budget monitor, and app
  profiles.
- `GET /api/policy`: current effective Focus apps and daily limits.
- `PUT /api/policy`: validate, persist, and apply a new policy.
- `POST /api/focus`: toggle Focus immediately and return the resulting status.

HTTP handlers send bounded requests to the daemon's event loop and wait for an
acknowledgement. They do not operate the controller directly. The daemon
validates app keys and aliases before accepting the policy. Policy files are
written atomically and use owner-only permissions where supported.

## Policy and lifecycle

- Policy file: `$XDG_CONFIG_HOME/aw-limiter/dashboard-policy.json`, falling
  back to `~/.config/aw-limiter/dashboard-policy.json`.
- If no policy file exists, seed Focus apps and daily limits from TOML.
- After a dashboard save, the policy file overrides TOML Focus app and daily
  limit values. Match aliases remain TOML-owned.
- Daily-limit updates wake the budget monitor for an immediate usage refresh;
  normal history checks remain on the existing one-minute interval.
- Runtime Focus resets off on daemon start. A browser page cannot replay a
  stored command because Focus is an ordinary request, not persisted as a
  command value.
- The dashboard server shuts down with the daemon. A daemon restart yields a
  new URL/port and new session cookie.
- AW outage keeps the last valid policy and active restrictions. The UI remains
  available and reports the budget monitor's current health.

## UI

Reuse the existing app-selection and daily-limit table, status summary, and
blocked-app list. Replace AW settings calls with same-origin `/api/*` calls.
Show a pending state while an HTTP operation is being applied. Save daily
limits in whole minutes; convert to seconds for the Rust policy schema. Do not
allow starting Focus until the effective policy is applied; always permit
turning Focus off.

## Testing

- Unit-test schema versions, application/alias validation, policy persistence,
  and normalization.
- Test Axum routes for status/policy/focus, body size, invalid requests,
  cross-origin rejection, and session-cookie validation.
- Preserve existing enforcement and budget tests.
- Run a live smoke test against local ActivityWatch and i3 with a synthetic
  alias that cannot match a real window. Verify policy save, Focus on/off,
  status, and CLI convergence.
- Browser-side helper tests stay dependency-free under Node's built-in test
  runner.

## Calls left to the implementer

- Use a maintained Tokio-compatible web framework with minimal enabled
  features; Axum is the selected choice.
- Embed/serve static source assets without a Node build step.
- Choose precise response/error shapes and document them in the project.
