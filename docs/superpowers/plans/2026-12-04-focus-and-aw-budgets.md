# Implementation Plan: Focus Mode and ActivityWatch Budgets

## Objective

Implement daemon-owned Focus and AW daily-budget policies with independent
restriction reasons. AW budgets use local-day, AFK-filtered active time and are
checked every 60 seconds. Keep the existing desktop backend interface and CLI
socket architecture.

## Tasks

### 1. Add budget configuration and matching tests — complete

- Add `focus.apps` and optional positive `apps.<key>.daily_limit_seconds`.
- Validate Focus keys and budget entries against configured app keys/aliases.
- Add tests for default values, valid configuration, unknown Focus keys, and
  invalid limits.
- Extend the matcher with exact, case-insensitive AW app-identifier matching;
  test alias matching and non-substring behavior.

### 2. Read canonical active usage from ActivityWatch — complete

- Discover both the host's window watcher and AFK watcher buckets from metadata.
- Query AW's `/api/0/query/` endpoint for the requested interval, intersect
  window events with `not-afk` periods, then group by `app`.
- Keep output title-free and use bounded timeouts and explicit query errors.
- Add tests for query payload construction, bucket selection, and response
  decoding. Validate a query against the available local AW server.

### 3. Refactor enforcement state to compose block reasons — complete

- Replace the single blocked-app set with per-app `manual`, `focus`, and `budget`
  reasons and derive the effective blocked set.
- Preserve existing `block`/`unblock` behavior as edits to the manual reason.
- Restore receipts only when the final reason for an app clears.
- Add tests covering overlapping reasons, Focus-off, manual unblock, new
  matching windows, idempotency, reconnect, and final restoration.

### 4. Add Focus and policy-status IPC — complete

- Add bounded protocol commands for setting Focus state and querying policy
  status.
- Apply configured Focus reasons immediately when enabled and remove only those
  reasons when disabled.
- Extend status data with Focus state and budget-monitor enabled/healthy state.
- Add protocol round-trip and daemon request tests.

### 5. Run the AW budget monitor in the daemon — complete

- Perform an immediate active-usage query at startup, then query every 60 seconds
  while at least one daily limit is configured.
- Compute the current local-day interval and compare each app total with its
  configured threshold.
- Send bounded budget-state updates to the daemon event loop; do not block
  desktop events on HTTP requests.
- Preserve last-known budget reasons through AW failures and expose unhealthy
  monitor status; report unavailable at startup if no initial result is known.
- Test startup activation, threshold changes, rollover, recovery, and AW errors.

### 6. Add CLI commands and documentation — complete

- Add `aw-limiter focus on|off|status`.
- Show Focus state, effective restrictions, and budget-monitor health in status
  and doctor output.
- Update config example, README, and architecture documentation with setup,
  active-time semantics, polling interval, and limitations.

### 7. Verify — complete

- Run formatting, all tests, Clippy with warnings denied, and a release build.
- Query the local AW server with the active-time filter and run the i3 daemon
  status/Focus smoke test without moving or blocking a real app unless explicitly
  configured for manual verification.

## Review focus

- Ensure removing one reason never restores an app still blocked by another.
- Ensure AFK gaps are excluded and overlapping windows are not double-counted by
  the AW query.
- Ensure an AW outage never clears an already active budget reason or claims
  budget protection when no startup result is available.
- Ensure the 60-second monitor and HTTP work do not starve the bounded desktop
  event/control loop.
