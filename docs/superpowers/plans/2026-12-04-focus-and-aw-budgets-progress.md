# SDD ledger — plan: docs/superpowers/plans/2026-12-04-focus-and-aw-budgets.md

## Setup

- Design approved by the user's instruction “Start implement” after the design
  was presented.
- The requested implementation is in the current project workspace. Git worktree
  setup is unavailable because Git reports that this directory is not a
  repository, despite an existing `.git` path. No commits will be made.
- Ruling: work in the provided workspace — the project has no usable Git
  metadata, while the user directly authorized implementation here — cost if
  wrong: no branch-level rollback is available.
- AW query research: canonical app usage intersects window events with the
  `not-afk` periods and groups by `app`; the local AW server supports this query.

## Tasks

- [x] 1. Add budget configuration and exact AW identifier matching.
- [x] 2. Read canonical active usage from ActivityWatch with AFK intervals excluded.
- [x] 3. Compose manual, Focus, and budget block reasons; serialize policy changes and retry failed window operations.
- [x] 4. Add Focus and policy-status IPC.
- [x] 5. Run the 60-second AW budget monitor in the daemon.
- [x] 6. Add CLI commands, doctor output, and usage documentation.
- [x] 7. Verify formatting, tests, Clippy, release build, local AW query, and safe i3 Focus smoke flow.

## Verification results

- `cargo fmt --all -- --check` passed.
- `cargo test --all-features --offline` passed: 65 tests, 0 failures.
- `cargo clippy --all-targets --all-features -- -D warnings` passed.
- `cargo build --release --offline` passed.
- The release binary discovered the local ActivityWatch window and AFK buckets; the active-usage query returned grouped data. The daemon budget monitor became healthy, and `doctor` reported the configured buckets and healthy monitor with a synthetic app alias.
- The release binary detected i3. Daemon Focus on/status/off/stop passed with a deliberately nonexistent application alias, so the smoke test did not move any actual window.
- Independent review found two controller edge cases: windows matching multiple restricted app keys could restore too early, and transient restore errors discarded receipts. The controller now tracks every matching blocked key per receipt and retains failed restore receipts for retry; regression tests cover both cases.
- The reviewer confirmed both fixes and reported no remaining concern in those paths.
- After the review fixes, a rebuilt release binary passed a combined i3/ActivityWatch smoke test for budget-monitor health, Focus on/off, `doctor`, and graceful stop using an alias that matched no real windows.
- Window restriction and restoration for a real application remain unverified in a live desktop session; the backend compatibility matrix remains as recorded in `docs/manual-test-matrix.md`.
