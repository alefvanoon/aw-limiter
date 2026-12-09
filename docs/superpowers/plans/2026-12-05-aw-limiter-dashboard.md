# ActivityWatch Dashboard Implementation Plan

Status: superseded on 2026-12-07. The user selected a standalone browser
dashboard served by aw-limiter instead. See the current plan at
`2026-12-07-aw-limiter-standalone-dashboard.md`.

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox syntax for tracking.

**Goal:** Add an interactive aw-limiter custom visualization to ActivityWatch Activity for Focus controls, daily limits, and daemon status.

**Architecture:** The dashboard is a dependency-free static custom visualization served by ActivityWatch. It reads and writes versioned AW settings; the daemon synchronizes policy/control settings every two seconds over its existing AW client and publishes changed status. TOML remains the fallback and supplies app profiles/aliases.

**Tech Stack:** Rust, Tokio, serde/serde_json, reqwest, vanilla ES modules, Node's built-in test runner.

**Spec:** `docs/superpowers/specs/2026-12-05-aw-limiter-aw-dashboard-design.md`

## Global Constraints

- Use same-origin AW settings keys `aw-limiter-v1-policy`, `aw-limiter-v1-control`, and `aw-limiter-v1-status`; do not use DELETE or falsy-value reset semantics.
- Poll dashboard settings at 2 seconds; keep ActivityWatch budget usage polling at 60 seconds.
- Focus starts off after daemon restart; stale control IDs must not replay.
- Dashboard edits Focus app keys and daily limits only; app profiles, aliases, backend, and AW connection remain TOML-owned.
- Support one aw-limiter daemon per local AW server; browser dashboard v1 supports unauthenticated localhost AW only.
- Do not add a TCP/HTTP management listener, GUI toolkit, or external frontend dependency.
- Keep restrictions voluntary and preserve separate Manual, Focus, and Budget reasons.

## Review Focus

- A persistent Focus command must not replay after daemon restart or override a newer CLI state; test startup baselining and acknowledged IDs.
- A dashboard policy with unknown apps, zero limits, or malformed versions must leave the last valid policy active; test validation and retention.
- AW outage during/after sync must preserve active reasons and show stale/unhealthy status; test outage and recovery.
- Dashboard save and status writes must not overwrite each other's AW settings keys; test key separation and read/write payloads.
- Same-origin UI must never embed an AW API key; test/API paths should reject or display 401/403 cleanly.

---

### Task 1: Versioned dashboard settings contract and AW settings client

**Files:**
- Create: `src/dashboard.rs`
- Modify: `src/lib.rs`
- Modify: `src/activitywatch.rs`
- Test: `tests/activitywatch.rs`
- Test: new `tests/dashboard.rs`

**Interfaces:**
- `DashboardPolicy { version: u16, focus_apps: BTreeSet<String>, daily_limits: BTreeMap<String, u64> }` (a missing limit means unlimited)
- `DashboardFocusCommand { version: u16, id: String, enabled: bool }`
- `DashboardAppProfile { key: String, aliases: Vec<String>, daily_limit_seconds: Option<u64> }`
- `DashboardStatus { version: u16, daemon_running: bool, backend: String, backend_healthy: bool, focus_enabled: bool, focus_apps: Vec<String>, app_profiles: Vec<DashboardAppProfile>, blocked_apps: Vec<String>, budget_monitor_enabled: bool, budget_monitor_healthy: bool, budget_blocked: Vec<String>, sync_healthy: bool, sync_error: Option<String>, acknowledged_control_id: Option<String>, updated_at: String }`
- `ActivityWatchClient::get_setting<T>(&self, key: &str) -> Result<Option<T>>`
- `ActivityWatchClient::set_setting<T: Serialize>(&self, key: &str, value: &T) -> Result<()>`
- `DashboardPolicy::validate_against(&self, app_keys: &BTreeSet<String>) -> Result<()>`

- [x] **Step 1: Write failing schema/validation tests** for version 1 round trips, unknown Focus/budget app keys, zero limits, and missing settings (`null`).
- [x] **Step 2: Run the dashboard tests and confirm they fail** because the schema and settings client methods are absent.
- [x] **Step 3: Implement typed versioned settings and validated app-key/limit constraints.** Add a bounded GET/POST implementation to the existing `ActivityWatchClient`; use separate namespaced keys and existing timeout/auth behavior.
- [x] **Step 4: Add local fake-server tests** for GET null/value, POST JSON payload, HTTP errors, malformed JSON, and API-key header behavior.
- [x] **Step 5: Run `cargo test --offline --test dashboard --test activitywatch` and confirm all pass.**

### Task 2: Daemon policy synchronization, Focus command acknowledgement, and status publication

**Files:**
- Modify: `src/daemon.rs`
- Modify: `src/enforcement/controller.rs`
- Modify: `src/enforcement/state.rs`
- Modify: `src/ipc/protocol.rs`
- Modify: `src/cli.rs`
- Test: `tests/enforcement.rs`
- Test: `tests/ipc.rs`
- Test: new `tests/dashboard_sync.rs`

**Interfaces:**
- A validated runtime dashboard policy shared by daemon budget evaluation and Focus commands.
- A bounded `DashboardUpdate` channel from the AW polling task to the daemon event loop.
- Startup captures the currently stored Focus command ID as acknowledged without applying it; runtime starts Focus off. If Focus is on and the configured Focus app set becomes empty, turn Focus off and report the policy state.
- New Focus command IDs are applied once; the daemon publishes actual controller state and acknowledged ID to the status key.
- TOML Focus/daily-limit values seed runtime policy when no AW dashboard policy exists.
- The budget monitor reads a watch channel containing the current dashboard/TOML daily-limit map; AW usage remains sampled every 60 seconds.
- AW dashboard sync retries with capped exponential backoff (2 seconds up to 30 seconds), and reports the latest sync error without interrupting CLI/manual enforcement.

- [x] **Step 1: Write failing tests** for policy validation, changing Focus apps while Focus is active, and startup/retry behavior for unique Focus command IDs.
- [x] **Step 2: Run those tests and confirm failures** in the missing daemon policy synchronization behavior.
- [x] **Step 3: Implement bounded settings polling and status publishing.** Apply updates on the daemon event loop; validate remote changes before changing controller/runtime policy. Publish status on data changes and send a four-second heartbeat.
- [ ] **Step 4: Fault-inject AW disconnect and malformed policy.** Code retains the last valid policy and active restrictions; deterministic runtime fault-injection coverage remains to be added.
- [x] **Step 5: Run the Rust dashboard, enforcement, and IPC tests; perform the local synthetic daemon/AW smoke test.**

### Task 3: ActivityWatch custom visualization

**Files:**
- Create: `integrations/activitywatch/aw-limiter/index.html`
- Create: `integrations/activitywatch/aw-limiter/styles.css`
- Create: `integrations/activitywatch/aw-limiter/dashboard.mjs`
- Create: `integrations/activitywatch/aw-limiter/dashboard-core.mjs`
- Test: `integrations/activitywatch/aw-limiter/dashboard-core.test.mjs`

**Interfaces:**
- The page uses only same-origin `/api/0/settings/` requests and never embeds API keys.
- It renders app profiles provided by daemon status; it edits Focus app selection and per-profile daily limits.
- Focus actions write a fresh unique command ID; policy save and control writes use separate settings keys.
- The panel shows backend/daemon health, AW monitor health, blocked apps, and pending/synced/error state.

- [x] **Step 1: Write failing Node tests** for policy normalization, positive-minute conversion, alias/profile validation, unknown keys, and Focus command ID payload shape.
- [x] **Step 2: Run `node --test integrations/activitywatch/aw-limiter/dashboard-core.test.mjs` and confirm the tests fail.**
- [x] **Step 3: Implement the no-dependency ES module helpers and ActivityWatch panel** with accessible controls, clear validation, same-origin API calls, and 3-second status refresh.
- [x] **Step 4: Run the Node tests and static asset checks.** The UI maps HTTP 401/403 and unavailable-server failures to actionable messages without embedding credentials.

### Task 4: Installation instructions and end-to-end verification

**Files:**
- Modify: `README.md`
- Modify: `ARCHITECTURE.md`
- Modify: `docs/manual-test-matrix.md`
- Create or update: `integrations/activitywatch/README.md`

- [x] **Step 1: Document custom static configuration** for aw-server-python (`[server.custom_static]`) and aw-server-rust (`[custom_static]`), server restart, and adding the `aw-limiter` visualization from Activity → Edit view.
- [x] **Step 2: Document dashboard/TOML precedence, local-only sync, API-key limitation, single-daemon scope, and Focus reset-on-restart behavior.**
- [x] **Step 3: Run `cargo fmt --all -- --check`, `cargo test --offline --all-features`, `cargo clippy --offline --all-targets --all-features -- -D warnings`, and `cargo build --offline --release`.**
- [ ] **Step 4: Load the custom visualization in the Activity view.** The local `custom_static` mapping is installed; the AW server must restart before the browser-side view can be verified.

## Completion Contract

- AW Activity can load the panel through `custom_static`.
- Dashboard policy and Focus actions reach the daemon through versioned AW settings without a new management listener.
- Existing CLI Focus, manual blocking, budget enforcement, and last-known-policy recovery remain correct.
- All Rust tests, Node tests, formatting, Clippy, release build, and the synthetic local AW/i3 smoke test pass.
