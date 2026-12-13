# Contributing

Thanks for helping improve aw-limiter. Keep changes focused, preserve user data, and describe observable behavior rather than claiming support based only on compilation.

## Development setup

- Rust 1.89 or newer with Cargo.
- Python 3 for release changelog validation tests.
- Node.js 22.13 or newer for dashboard, Brave, and KWin bridge tests.
- cargo-deny 0.20.2 for dependency advisory, license, source, and version checks.
- A Linux graphical session for desktop backend runtime checks.
- Xvfb, Openbox, and `x11-utils` to run the generic X11 integration test.
- Xvfb and i3 to run the i3 scratchpad integration test.
- Sway, XWayland, and a headless-capable wlroots build to run the Sway IPC integration test.
- A Hyprland binary, `weston-simple-shm`, and `dbus-run-session` to run the native Wayland integration test. Use a dedicated virtual DRM device. CI runs this test in a NixOS VM with a VirtIO GPU.

Build and run the automated checks from the repository root:

```bash
cargo fmt --all -- --check
cargo clippy --locked --all-targets --all-features -- -D warnings
cargo test --locked --all-targets --all-features
python3 scripts/test-release-changelog.py
sh scripts/test-timezones.sh
cargo build --locked --release --all-features --bins
cargo deny --locked --all-features check
sh scripts/test-web.sh
sh scripts/test-install.sh
```

### Desktop runtime checks

Run the checks for the desktops you changed. The Sway script exercises an XWayland client. Verify native Wayland metadata separately. For Hyprland, replace `cardN` with a dedicated virtual DRM device available to your seat and set the compositor and client paths before running the last command.

```bash
sh scripts/test-x11-runtime.sh
sh scripts/test-i3-runtime.sh
sh scripts/test-sway-runtime.sh
AQ_DRM_DEVICES=/dev/dri/cardN HYPRLAND_BINARY=/path/to/Hyprland AW_LIMITER_WAYLAND_TEST_CLIENT=/usr/bin/weston-simple-shm sh scripts/test-hyprland-runtime.sh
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
