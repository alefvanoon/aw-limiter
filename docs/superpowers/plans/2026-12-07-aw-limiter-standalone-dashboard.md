# Standalone aw-limiter Dashboard Plan

> **For agentic workers:** Implement the selected local browser dashboard. Keep each task bounded and update the checklist as work proceeds.

**Goal:** Replace the AW custom visualization with a conventional local dashboard served by the aw-limiter daemon.

**Architecture:** Axum runs inside the existing daemon on `127.0.0.1:0`. Same-origin JSON routes enqueue bounded operations to the daemon event loop. The UI never talks to ActivityWatch directly. Dashboard policy persists atomically to a versioned JSON file; AW remains the usage source.

**Tech Stack:** Rust, Tokio, Axum, serde/serde_json, vanilla HTML/CSS/ES modules, Node's built-in test runner.

**Spec:** `docs/superpowers/specs/2026-12-07-aw-limiter-standalone-dashboard-design.md`

## Constraints

- Preserve the Unix socket CLI and existing daemon-owned enforcement controller.
- Bind HTTP only to loopback; random port; no CORS; validate Host and Origin.
- Require a per-daemon HttpOnly SameSite session cookie for mutating routes.
- Limit request bodies to 64 KiB and use bounded channels.
- The explicit manual Focus switch remains runtime-only and starts off after
  daemon restart. Later Pomodoro and Focus Mode timer sessions persist
  separately; see the updated [design spec](../specs/2026-12-07-aw-limiter-standalone-dashboard-design.md)
  and [architecture](../../../ARCHITECTURE.md).
- Keep AW history queries and usage evaluation in Rust.
- Do not write to ActivityWatch settings or add custom-static requirements.

## Tasks

### 1. Policy persistence and HTTP contract

- [x] Add persistent dashboard policy loading/saving with atomic owner-only writes.
- [x] Add bounded Axum request/response types and routes.
- [x] Add host/origin/session validation and request-body limits.
- [x] Add route, HTTP security, and policy persistence tests.

### 2. Daemon integration and CLI

- [x] Replace AW settings polling/control/status bridge with daemon-owned dashboard operations.
- [x] Apply Focus and policy changes on the daemon event loop.
- [x] Wake the budget monitor when daily limits change.
- [x] Serve status and policy through watch channels; shut down the HTTP server gracefully.
- [x] Add `aw-limiter dashboard` to print the running dashboard URL through Unix IPC.

### 3. Standalone browser dashboard

- [x] Move the current UI assets under `integrations/aw-limiter/dashboard/`.
- [x] Replace AW settings requests with same-origin `/api/status`, `/api/policy`, and `/api/focus` calls.
- [x] Keep validation, accessible controls, pending/error states, aliases, limits, and blocked-app display.
- [x] Inject a secure HttpOnly cookie from the index response; do not embed credentials in JavaScript.
- [x] Add Node tests and static asset/syntax checks.

### 4. Remove AW embedding and document standalone workflow

- [x] Remove the prior custom-visualization assets and AW settings client methods/tests.
- [x] Revert the previously added local `custom_static` map from the user's AW server config.
- [x] Update README, architecture, example config, and installation guide for the standalone dashboard.
- [x] Run fmt, full Rust tests, Clippy, release build, and Node tests.
- [x] Live-smoke-test the dashboard with a synthetic app alias and confirm it never writes AW settings.

## Completion

The user can start the daemon, run `aw-limiter dashboard`, open the printed
local URL, change Focus and daily limits, and see the daemon apply the changes.
The dashboard cannot be reached from another machine and does not depend on AW
custom visualization configuration.
