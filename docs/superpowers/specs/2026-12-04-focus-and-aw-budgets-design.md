# Focus Mode and ActivityWatch Budgets

**Status:** Approved by user for implementation

**Implementation update (2026-12-11):** This early design predates later
product decisions. The explicit `aw-limiter focus on/off` switch remains
runtime-only, while Pomodoro and Focus Mode timer sessions persist and resume
with fresh enforcement reconciliation after daemon restart. Manual and timed
Focus use normal window-manager close requests; they do not send process
signals. Manual app blocks and daily budgets continue to use reversible
hide/minimize receipts. These decisions supersede the earlier assumptions below
that every restriction uses hide/minimize and that all Focus state is
session-local. Independent budget reasons still compose as described here.

## Intent

Add two ways to restrict configured applications through the existing desktop
enforcement controller:

- **Focus mode** is explicitly enabled and blocks the configured Focus app list
  for as long as it remains enabled.
- **ActivityWatch budgets** are always monitored while the daemon runs. An app is
  blocked when its ActivityWatch window usage reaches its configured daily limit.

These are independent reasons for blocking. Turning Focus mode off must not
release an app whose budget is still exceeded. Removing a manual block must not
release an app still blocked by Focus mode or its budget.

## Goals

- Add `aw-limiter focus on`, `off`, and `status` commands.
- Apply configured daily app limits automatically while the daemon runs, even
  when Focus mode is off.
- Use the existing local ActivityWatch REST client and desktop backend.
- Keep restrictions continuous for new matching windows and preserve existing
  restore receipts.
- Report Focus state and ActivityWatch monitor health explicitly.
- Keep the explicit manual Focus toggle and per-session restriction state local
  to the daemon.

## Non-goals

- Weekly, rolling-window, shared, or scheduled budgets.
- Pausing or resuming budgets during Focus mode.
- Writing usage data to ActivityWatch, reading window titles for matching, or
  changing ActivityWatch watchers.
- Process termination, security enforcement, or new desktop backends.

## Approaches considered

1. **One daemon policy engine (selected).** The daemon owns manual, Focus, and
   budget reasons. A bounded background task reads AW usage periodically and
   sends updates to the daemon; the controller applies the union of active
   reasons. This keeps policy state in one process and prevents one policy from
   undoing another.
2. **A separate budget timer service.** A second process could query AW and send
   block/unblock requests. This adds lifecycle and configuration work, and the
   current block/unblock API cannot safely distinguish the timer's action from a
   Focus or manual action.
3. **An AW-side push integration.** A watcher or extension could push usage
   changes. This adds another component and is not supported by the current AW
   REST client interface; periodic reads fit the current architecture.

## Proposed behavior

### Application configuration

Use the existing application keys and aliases for both window matching and AW
`data.app` matching. Add an optional integer `daily_limit_seconds` to each app.
For example:

```toml
[activitywatch]
base_url = "http://localhost:5600/"
window_bucket = "auto"

[focus]
apps = ["chat", "games"]

[apps.chat]
match = ["org.example.chat", "Chat"]
daily_limit_seconds = 5400

[apps.games]
match = ["steam_app_123", "Game"]
```

Focus entries must reference configured app keys. A daily limit is optional;
apps without one are not budget-blocked. Budget matching uses exact,
case-insensitive aliases and AW app identifiers. Window titles are never used.

### Budget clock and AW reads

- Limits use the local calendar day, from local midnight through the current
  time. The daemon reads the current day's app totals on startup and every 60
  seconds.
- Budgets count active time only, excluding periods marked AFK by ActivityWatch.
  This follows AW's canonical app-usage query, which combines window events with
  the AFK bucket before grouping by app. This is the design default because it
  matches AW's processed usage view; raw window time including AFK remains an
  alternative if the user requests it.
- A limit activates when usage is equal to or greater than the configured
  number of seconds. At the next local midnight, a fresh interval is queried and
  an app is released if its usage is then below its limit.
- AW reads use the existing read-only `/api/0` client, discovered window and
  AFK buckets, and the query endpoint. No AW writes are made.
- If no app has a daily limit, the daemon does not run the budget monitor.
- If the window or AFK bucket cannot be discovered, budget monitoring is
  unhealthy; the daemon does not silently count raw window time instead.
- If AW becomes unavailable, retain the last known budget block reasons and mark
  the monitor unhealthy. At startup with AW unavailable, report the budget
  monitor as unhealthy rather than claiming budget protection is active. Focus
  and manual restrictions continue to work.

### Restriction reasons

Replace the controller's single blocked-app set with per-app active reasons:

- `manual`: existing `desktop block` and `desktop unblock` commands.
- `focus`: configured Focus apps while Focus mode is enabled.
- `budget`: configured apps whose AW total has reached their daily limit.

An app is effectively blocked while it has at least one active reason. Only the
transition from zero reasons to one applies restrictions to current windows;
only the transition from one reason to zero restores windows. Existing window
events, reconnect reconciliation, idempotency, and scratchpad ownership checks
continue to operate against this effective set.

### Focus commands and status

Add `focus on`, `focus off`, and `focus status`. Focus state begins off after a
daemon restart and is changed through versioned Unix-socket commands. When
enabled, it immediately applies the Focus reason to the configured apps and
continues applying it to newly opened or focused windows. When disabled, it
removes only the Focus reason.

`status` reports whether Focus mode is on, the effective blocked applications,
and whether budget monitoring is enabled and healthy. `focus status` reports
Focus state and its configured app list.

## Failure handling

- Invalid app references, empty aliases, invalid URLs, and zero/negative limits
  fail configuration validation before enforcement begins.
- Backend errors remain explicit; unsupported enforcement never reports an app
  as protected.
- AW errors do not clear existing budget reasons. The monitor retries on its
  normal interval, with no busy loop.
- Graceful daemon shutdown uses current receipts to restore affected windows as
  configured. Focus state and budget reasons are recomputed after restart.

## Tests

- Validate Focus app references and positive daily limits.
- Match AW app identifiers exactly and case-insensitively.
- Verify budget blocks use AW's AFK-filtered query on startup and after a
  periodic usage update.
- Verify Focus immediately blocks configured apps and applies to new windows.
- Verify Focus-off and manual-unblock preserve other active reasons.
- Verify an app restores only after its final reason is removed.
- Verify daily rollover clears only expired budget reasons.
- Verify AW failure preserves last-known budget blocks and reports unhealthy.
- Verify AW unavailable at startup does not claim budget protection.
- Verify daemon IPC and CLI commands for Focus state.

## Scope and compatibility

The monitor uses the existing ActivityWatch local REST API. The daemon and
controller remain desktop-independent. Current real window enforcement is
implemented for i3/Sway; other listed desktop adapters remain unimplemented.
Usage budgets are voluntary productivity controls, not security boundaries.
