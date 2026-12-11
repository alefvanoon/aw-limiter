# Dependency policy

Rust dependencies are pinned by `Cargo.lock`. CI runs [cargo-deny](https://github.com/EmbarkStudios/cargo-deny) against that graph to check RustSec advisories, declared licenses, dependency versions, and package sources. `deny.toml` is the license allowlist: dependencies with unlisted or missing license terms fail the check and must be reviewed before they are admitted.

Tagged release archives include `THIRD_PARTY_LICENSES.tsv`, generated from the same locked graph by `cargo deny list`. It records the Rust crate versions and their declared SPDX licenses. It is an inventory of dependency metadata; each dependency's own license terms remain authoritative.

To run the dependency checks locally, install the same pinned checker version as CI and run:

```sh
cargo install --locked --version 0.20.2 cargo-deny
cargo deny --locked --all-features check
cargo deny --locked --all-features list --format tsv
```

Review dependency updates for maintenance, security, license compatibility, and source changes. Do not add a license exception or advisory ignore without a documented reason and a narrow package/version scope.
