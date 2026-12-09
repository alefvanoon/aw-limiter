# ActivityWatch integration plan

**Goal:** Connect aw-limiter to the local ActivityWatch server through its REST API and expose privacy-preserving app-usage totals for the configured time range.

**Design:** Add a read-only async ActivityWatch client. Discover the window bucket from `/api/0/info` and `/api/0/buckets/`, preferring `client=aw-watcher-window`/`type=currentwindow` metadata whose hostname matches the server. Fetch window events with start/end RFC3339 parameters and aggregate `data.app` durations without returning titles. Keep desktop enforcement independent of AW reachability so a server outage does not disable manual restriction.

**Steps:**

1. Add pure tests for bucket discovery, explicit bucket selection, ambiguous buckets, and app-duration aggregation.
2. Implement the HTTP client, typed errors, and TOML settings (`base_url`, optional bucket override, optional bearer token).
3. Add `aw status` and `aw usage --start --end` CLI commands and diagnose the connection.
4. Update docs, then run formatting, clippy, tests, release build, and read-only checks against the local v0.14.3 server.

**Boundary:** No direct database access, AW writes, or desktop-specific logic in the AW client. Automatic budget enforcement is pending the user's scope choice; the current integration is read-only.
