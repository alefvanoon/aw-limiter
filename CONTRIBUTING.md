# Contributing

Thanks for helping improve aw-limiter. Keep changes focused, preserve user data, and describe observable behavior rather than claiming support based only on compilation.

## Development setup

- Rust 1.89 or newer with Cargo.
- Node.js 22.13 or newer for dashboard, Brave, and KWin bridge tests.
- cargo-deny 0.20.2 for dependency advisory, license, source, and version checks.
- A Linux graphical session for desktop backend runtime checks.

Build and run the automated checks from the repository root:

```bash
cargo fmt --all -- --check
cargo clippy --locked --all-targets --all-features -- -D warnings
cargo test --locked --all-targets --all-features
cargo build --locked --release --all-features --bins
cargo deny --locked --all-features check
node --test --test-timeout=10000 --test-force-exit --test-concurrency=1 integrations/aw-limiter/dashboard/*.test.mjs extensions/brave/*.test.mjs extensions/kwin/main.test.mjs
sh scripts/test-install.sh
```

See [Dependency policy](docs/dependencies.md) for installing cargo-deny and generating the third-party license inventory.

If a change touches shipped JavaScript, syntax-check those files with `node --check`. Run the desktop integration matrix in [`docs/manual-test-matrix.md`](docs/manual-test-matrix.md) for any backend behavior you change.

## Compatibility claims

Report these separately in a change description:

- **Implemented:** the adapter or behavior exists in source.
- **Compiled:** the relevant build completed.
- **Automated-tested:** named tests exercised it.
- **Runtime-verified:** it was exercised in the named desktop session and protocol.

Never mark a desktop runtime check complete without a live session. Include the desktop, protocol, compositor version, and test steps for manual verification. Do not include API keys, private window titles, full browsing URLs, or other personal data in logs or reports.

## Pull requests

Explain the user-visible change, the main implementation decision, and the checks you ran. Include screenshots only for dashboard changes and redact private application or website data. Changes to restriction behavior should explain how matching windows are restored and how failures are reported.
