# aw-limiter dashboard in ActivityWatch

Status: superseded on 2026-12-07. The user redirected implementation to a
standalone local dashboard instead of an ActivityWatch custom visualization.
See `2026-12-07-aw-limiter-standalone-dashboard-design.md` for the current
design.

## Intent

Add an interactive aw-limiter dashboard to ActivityWatch's Activity view so the
user can select Focus applications, set daily time limits, and see whether the
daemon is applying those policies. This makes the existing TOML policies
manageable from the ActivityWatch page while ActivityWatch remains the source
of usage history.

## Goals

- Provide a usable panel inside ActivityWatch through its custom-visualization
  mechanism.
- Toggle Focus mode and edit daily limits for app profiles already declared in
  aw-limiter's TOML config.
- Show daemon/backend health, Focus state, budget-monitor health, blocked apps,
  and whether dashboard settings are synchronized.
- Keep aliases, desktop selection, strategy, and ActivityWatch connection
  settings in aw-limiter's TOML config.
- Retain TOML policy values as defaults until the dashboard has saved a policy.
- Keep the panel and daemon local; add no public listener or graphical toolkit.
- Support one aw-limiter daemon per local ActivityWatch server for this first
  version.

## Non-goals

- Modify or fork the ActivityWatch `aw-webui` Vue application.
- Add new application profiles or edit match aliases in the dashboard. Those
  remain in `[apps.<name>]` so the identity used by enforcement is explicit.
- Add budgets, usage data, or application restrictions to ActivityWatch buckets.
- Change the existing AW active-time semantics, which exclude AFK periods.
- Add user accounts, cloud sync, or remote access.

## Approaches considered

1. **ActivityWatch custom visualization — selected.** Ship static HTML, CSS, and
   JavaScript under `integrations/activitywatch/`. Map it through AW's
   `custom_static` setting, then add it from Activity → Edit view → Add
   visualization. AW documents custom visualizations as an experimental
   extension path and exposes a settings key-value API that the panel and
   daemon can share. This avoids maintaining an AW web UI fork. The panel is a
   visualization in an Activity view rather than a new top-level AW route.
2. **First-class AW web UI page.** Patch/build the AW Vue application and add a
   dedicated navigation route. It provides more native navigation but requires
   replacing or maintaining a custom AW UI build and still needs a daemon
   control bridge.
3. **Standalone aw-limiter web app.** Serve a separate management page. It
   doesn't meet the requested placement inside ActivityWatch and would add a
   local HTTP management server.

## Proposed screen

```text
┌──────────────────── aw-limiter ────────────────────┐
│ Daemon: running · i3 healthy · AW budgets healthy  │
│ Focus mode                                      [●] │
│                                                    │
│ Application      Focus       Daily limit          │
│ Firefox          [  ✓  ]     [ 120 minutes ]       │
│ Telegram         [     ]     [ no limit       ]    │
│                                                    │
│ Blocked by Focus: Firefox                         │
│ Settings: synced                                  │
│                                [Save settings]     │
└────────────────────────────────────────────────────┘
```

The app list is populated from the effective aw-limiter config published by
the daemon. Focus selection and daily limits are editable. A save is validated
before it is written. The Focus switch changes runtime Focus state immediately
after daemon synchronization. The panel reports saved, pending, or failed sync
states instead of implying a restriction is active before the daemon confirms
it.

## Settings and daemon bridge

- The visualization uses ActivityWatch's same-origin `/api/0/settings/` API;
  it does not open a second management server.
- Use separate versioned setting keys for persistent dashboard policy,
  one-shot Focus control changes, and daemon status. This avoids the browser
  overwriting daemon health or runtime Focus state while saving app policy.
- Dashboard policy contains only Focus app keys and daily-limit values. Match
  aliases and backend configuration remain in TOML.
- Use namespaced, versioned settings keys such as
  `aw-limiter-v1-policy`, `aw-limiter-v1-control`, and `aw-limiter-v1-status`.
  Do not use DELETE or falsy-value reset semantics because AW server
  implementations differ there.
- The daemon polls for dashboard policy/control changes on a short bounded
  interval (initial target: two seconds). AW budget usage remains on the
  existing 60-second monitor. The panel polls the status key at a similarly
  modest interval.
- A Focus control write contains a unique command ID and the desired enabled
  state. The daemon acknowledges each ID once and publishes the acknowledged
  state. At daemon startup, it treats the currently stored ID as already seen
  and starts Focus off, so an old `on` command is not replayed. CLI Focus
  commands update the same runtime state; dashboard status follows that state
  rather than reapplying a previously acknowledged command.
- The daemon validates remote app keys and limits against its loaded app
  profiles before applying an update. Invalid or unavailable settings retain
  the last valid policy and are reported in status.
- A dashboard policy overrides TOML Focus-app and daily-limit values once saved;
  absent dashboard policy falls back to TOML. A daemon restart resets runtime
  Focus to off, preserving the existing Focus-mode behavior.
- CLI Focus commands and dashboard Focus changes use the same controller. The
  daemon publishes status changes so both interfaces converge on the active
  runtime state.
- ActivityWatch remains required for dashboard sync. If AW is unavailable, the
  daemon keeps its last valid policy, marks sync unhealthy, and resumes sync
  when AW returns.
- The dashboard supports the default unauthenticated local AW server in v1.
  It does not embed an API key in browser assets; API-key-protected AW
  web-server configurations need a later secure browser authentication path.
- Settings are server-global. Multiple aw-limiter daemons pointed at the same
  AW server are unsupported in v1 because they would share policy, control,
  and status keys.

## Installation

Ship the visualization files in the repository. Document both supported AW
server config layouts: `[server.custom_static]` for aw-server-python and
top-level `[custom_static]` for aw-server-rust. The user maps the `aw-limiter`
name to the shipped directory, restarts ActivityWatch, then adds `aw-limiter`
as a custom visualization in an Activity view.

## Testing

- Rust tests cover settings serialization, validation, unknown app keys,
  policy updates, unique Focus command acknowledgement and restart behavior,
  fallback behavior, malformed AW settings, and AW outages retaining
  last-known state.
- Frontend tests or a dependency-free browser smoke script cover rendering,
  form validation, read/write errors, sync status, and same-origin AW API calls.
- Runtime validation uses the local AW server and a synthetic app alias so no
  real window is restricted. It verifies the custom visualization can load,
  save policy, toggle Focus, and display daemon status.
- Manual user test verifies a configured real app only after the user chooses
  to test enforcement with that app.

## Settled implementation choices

- Persistent policy writes use a versioned schema. Focus control writes use a
  unique command ID plus desired state; the daemon baselines the stored ID on
  startup, then acknowledges each new ID once. This prevents a persisted `on`
  value from replaying after restart.
- The daemon publishes status when contents change and sends a small heartbeat
  every four seconds. The panel marks status stale if that heartbeat is older
  than ten seconds.
- A dashboard policy with an empty Focus app set turns Focus off if it was
  enabled, avoiding an active mode with no configured targets.
- Sync errors are visible in dashboard status and do not fail CLI or manual
  enforcement operations.
- Policy synchronization uses a bounded update channel and retries AW errors
  with exponential backoff capped at thirty seconds.

## References

- [ActivityWatch custom visualizations](https://docs.activitywatch.net/en/latest/watchers.html)
- [ActivityWatch server custom static configuration](https://docs.activitywatch.net/en/latest/configuration.html)
- [ActivityWatch REST API settings endpoints](https://docs.activitywatch.net/en/latest/api/rest.html)
- [ActivityWatch API security and authentication](https://docs.activitywatch.net/en/latest/security.html)
