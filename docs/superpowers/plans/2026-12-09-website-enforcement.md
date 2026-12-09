# Website Enforcement Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Add dashboard-managed website rules enforced in Brave and daily website limits from ActivityWatch.

**Architecture:** The daemon owns normalized site policy and publishes effective host rules. ActivityWatch supplies foreground, non-AFK site totals. A small MV3 extension consumes rule snapshots through a Brave native messaging host and applies browser-native session rules.

**Tech Stack:** Rust, Tokio, Axum, serde_json, vanilla ES modules, Chromium MV3.

**Spec:** `docs/superpowers/specs/2026-12-09-website-enforcement-design.md`

## Global Constraints
- No root privileges; local Unix socket only.
- Do not persist browsing URLs, titles, or query strings.
- Do not report missing ActivityWatch data as zero.
- Use session rules and clear them on bridge disconnect.
- Preserve existing application focus and budget behavior.

## Review Focus
- Missing browser bucket: report unavailable; test bucket discovery failure.
- Invalid or lookalike domains: reject malformed values and match exact host boundaries; test normalization and rule filters.
- Daemon disconnect: clear browser rules; test extension disconnect behavior.
- Focus off but daily budget active: keep only budget restrictions; test effective rule composition.
- Older saved policy: deserialize without site fields; test serde defaults.

---

### Task 1: Policy and domain model

**Files:** `src/dashboard.rs`, `integrations/aw-limiter/dashboard/dashboard-core.mjs`, related tests.

- [ ] Write tests for legacy policy defaults, valid domain canonicalization, and malformed domains.
- [ ] Run those tests and observe the expected failures.
- [ ] Add `focus_sites` and `daily_site_limits` policy fields and shared hostname normalization/validation.
- [ ] Run focused tests and existing dashboard core tests.

### Task 2: ActivityWatch website totals

**Files:** `src/activitywatch.rs`, its unit tests.

- [ ] Add failing tests for selecting local Brave `web.tab.current` buckets and generating a foreground/non-AFK site query.
- [ ] Run focused tests and observe failures.
- [ ] Query discovered browser buckets, intersect with Brave foreground and non-AFK periods, aggregate by normalized host.
- [ ] Run focused ActivityWatch tests.

### Task 3: Daemon rules and dashboard API

**Files:** `src/daemon.rs`, `src/daemon/budget_monitor.rs` or focused website monitor module, `src/dashboard_server.rs`, dashboard assets.

- [ ] Add tests for rule composition: Focus site rules and daily-budget rules remain independent.
- [ ] Run them and observe failures.
- [ ] Publish effective site rules and status through bounded/watch channels; expose recent sites and policy through the existing dashboard API.
- [ ] Add Distractions UI controls to select Focus sites and configure daily limits.
- [ ] Run Rust and JS focused tests.

### Task 4: Brave extension and native host

**Files:** `src/cli.rs`, IPC/server bridge, `extensions/brave/*`, extension tests/docs.

- [ ] Add failing tests for native-message framing, caller validation, and rule conversion.
- [ ] Run tests and observe failures.
- [ ] Implement user-level `browser install brave` / `browser native-host` commands and live rule subscription from daemon; ship MV3 extension using DNR session rules and a clear blocked page.
- [ ] Test malformed and oversized frames and daemon disconnect clearing behavior.

### Task 5: Integration verification and documentation

**Files:** `README.md`, `docs/*`, manual matrix.

- [ ] Document Brave extension load/install, native host registration, ActivityWatch watcher prerequisite, limitations, and diagnostics.
- [ ] Run `cargo fmt --all -- --check`, `cargo test --all-features`, `cargo clippy --all-targets --all-features -- -D warnings`, and `cargo build --release`.
- [ ] Record that browser runtime is unverified unless tested in a live Brave session.
