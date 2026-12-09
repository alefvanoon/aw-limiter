# Web Managed Settings Implementation Record

## Goal

Put all user-facing aw-limiter settings in the local web dashboard. Keep desktop detection automatic and store settings in the existing owner-only dashboard policy file.

## Implemented

- Discover installed `.desktop` launchers and currently open application windows; match exact stable identifiers only.
- Search the catalog, select Focus apps, set daily active-time limits, and refresh discovery from the dashboard.
- Configure ActivityWatch URL, window and AFK bucket IDs, optional API key, restriction strategy, and restoration behavior in the same dashboard.
- Apply saved settings in the running daemon and update ActivityWatch monitoring without restarting it.
- Remove the TOML config file, parser dependency, and setup instructions. Desktop selection remains automatic.
- Keep unavailable backend operations explicit; the dashboard status reports when enforcement is unavailable.

## Verification

- Run `cargo fmt --all -- --check`.
- Run `cargo test --all-features`; the local socket probe may require execution outside the sandbox.
- Run `cargo clippy --all-targets --all-features -- -D warnings`.
- Run `cargo build --release`.
- Run `node integrations/aw-limiter/dashboard/dashboard-core.test.mjs`.
