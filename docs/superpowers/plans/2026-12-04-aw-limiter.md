# aw-limiter Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Build the first usable aw-limiter daemon with shared policy, local CLI IPC, and native Linux desktop adapters.

**Architecture:** A single Rust package contains an async object-safe backend trait, a serialized enforcement controller, and a versioned Unix-socket protocol. i3/Sway are the first complete path; other adapters use each compositor’s actual API and advertise only verified capabilities.

**Tech Stack:** Rust stable 1.100+, Tokio, Clap, Serde/JSON, TOML, thiserror, tracing, async-trait, x11rb, zbus.

**Spec:** `docs/superpowers/specs/2026-12-04-aw-limiter-design.md`

## Global Constraints

- No ActivityWatch integration, usage budgets, GUI/TUI, web server, process termination, or elevated privileges.
- Window IDs are opaque and scoped to the current backend/session.
- Application matching is exact and case-insensitive by default.
- Unsupported operations and missing bridges are explicit errors; capabilities are never overstated.
- Event channels and IPC frames are bounded.
- Desktop-specific window-management logic stays inside backend modules.
- Do not mark a backend runtime-tested unless an appropriate desktop session was used.
- Runtime socket path is `$XDG_RUNTIME_DIR/aw-limiter/control.sock`, with current-user access only.

## Review Focus

- Wayland session with an XWayland `DISPLAY`: detection must not select generic X11. Test this in the detection decision table.
- Duplicate open/focus events and a window already in the user's scratchpad: enforcement must be idempotent and leave that window alone. Test in controller/backend fixtures.
- Window closed or compositor restarted during enforcement: stale receipts must be discarded and a fresh snapshot reconciled. Test controller disconnect/reconnect flow.
- Oversized, malformed, or wrong-version local IPC frame: close/reject without crashing the daemon. Test frame decoder and protocol server.
- Unknown or non-minimizable window and unavailable bridge: return explicit unsupported/backend errors and do not claim protection. Test capability selection.

---

### Task 1: Rust package and shared domain model

**Files:** `Cargo.toml`, `src/lib.rs`, `src/error.rs`, `src/desktop/model.rs`, `src/desktop/backend.rs`, `src/desktop/capabilities.rs`, `src/enforcement/matcher.rs`, `src/config.rs`, `config.example.toml`, `tests/matching.rs`, `tests/config.rs`.

**Interfaces:** `WindowId(String)`; `Window { id, app_id, class, instance, desktop_app_id, title, pid, workspace, focused, minimized, scratchpad }`; `WindowEvent::{Opened(Window), Closed(WindowId), FocusChanged(Option<Window>), Updated(Window), BackendDisconnected, BackendReconnected}`; `Capabilities { list_windows, focused_window, window_events, hide, minimize, restore, close }`; `RestrictionReceipt { window_id, strategy, backend_data: serde_json::Value }`; `DesktopBackend` has `name() -> &'static str`, `capabilities() -> Capabilities`, async `health_check()`, `list_windows() -> Result<Vec<Window>>`, `focused_window() -> Result<Option<Window>>`, `subscribe() -> Result<mpsc::Receiver<WindowEvent>>`, `restrict_window(&WindowId, RestrictionStrategy) -> Result<RestrictionReceipt>`, and `restore_window(&RestrictionReceipt) -> Result<()>`. `Config::from_path` validates the backend name, strategy, and app aliases. `ApplicationMatcher::matches(app_key, &Window) -> bool` tests exact normalized aliases from `Config`.

- [x] Write matching and configuration tests for exact/case-insensitive aliases, identity fields, missing identity, blank aliases, and unknown backends.
- [x] Attempt the red-phase Cargo run; dependency resolution stopped before compilation because crates.io was unreachable.
- [x] Implement the shared types, config validation, typed errors, matcher, mock backend, and unit tests.
- [ ] Run the focused tests and confirm all pass (blocked until dependencies can be fetched).

### Task 2: Mock backend, detection, and i3/Sway backend

**Files:** `src/desktop/detection.rs`, `src/desktop/backends/mod.rs`, `src/desktop/backends/mock.rs`, `src/desktop/backends/i3_sway.rs`, `tests/detection.rs`, `tests/i3_ipc.rs`.

**Interfaces:** `BackendKind::{Auto,I3,Sway,X11,Kde,Gnome,Hyprland}`; `DetectionOptions { requested: BackendKind, environment: HashMap<String,String> }`; async `detect_backend(options) -> Result<(BackendKind, Box<dyn DesktopBackend>)>`. `I3SwayBackend::connect(path, kind)` probes the socket. IPC helpers `encode_request(u32, &[u8]) -> Vec<u8>` and `decode_frame(&[u8]) -> Result<(u32, &[u8])>` are bounded by `MAX_IPC_FRAME`. `parse_tree(Value, session_id) -> Vec<Window>` and `parse_window_event(Value, session_id) -> Option<WindowEvent>` are fixture-testable.

- [x] Write detection and i3 IPC parser/protocol tests.
- [x] Attempt focused Cargo test execution; crates.io failure prevented compilation.
- [x] Implement live i3/Sway IPC probing, separate command/event sockets, bounded messages, tree traversal, normalized events, scratchpad restriction, workspace restoration, and stale restriction recovery.
- [ ] Run focused tests and runtime probe (Cargo dependency resolution and sandbox socket permission prevented verification).

### Task 3: Enforcement controller

**Files:** `src/enforcement/mod.rs`, `src/enforcement/controller.rs`, `src/enforcement/state.rs`, `src/enforcement/strategy.rs`, `tests/enforcement.rs`.

**Interfaces:** `EnforcementController::new(Arc<dyn DesktopBackend>, ApplicationMatcher, RestrictionStrategy, restore_on_unblock: bool, restore_on_shutdown: bool)`. Async methods: `block(&str) -> Result<usize>`, `unblock(&str) -> Result<usize>`, `handle_event(WindowEvent) -> Result<()>`, `reconcile() -> Result<()>`, `restore_on_shutdown() -> Result<()>`; `blocked_apps() -> Vec<String>`.

- [x] Write existing/future window, duplicate focus, multiple windows, user scratchpad, unblocking, close, reconnect, shutdown, unsupported capability, and visible-window re-enforcement tests.
- [x] Implement controller state, idempotent receipts, event reconciliation, restoration, and visible-window re-enforcement.
- [ ] Run focused enforcement tests and the full suite (blocked before compilation by dependency resolution).

### Task 4: Versioned Unix IPC, daemon, and CLI

**Files:** `src/ipc/mod.rs`, `src/ipc/protocol.rs`, `src/ipc/server.rs`, `src/ipc/client.rs`, `src/daemon.rs`, `src/cli.rs`, `src/main.rs`, `integrations/systemd/aw-limiter.service`, `tests/ipc.rs`.

**Interfaces:** `Request { version: u16, id: u64, command: Command }`; `Reply { version: u16, id: u64, result: ResultPayload }`. `Command::{Block{app},Unblock{app},Blocked,Status,Stop}` with one JSON value per newline, bounded by `MAX_MESSAGE_BYTES`. The CLI exposes the commands listed in the user brief. `Daemon::run(Config) -> Result<()>` owns backend selection and actor lifetime.

- [x] Write protocol, malformed/oversized/version, and stale-socket tests.
- [x] Implement the private runtime socket, single-instance lock, bounded client framing, reconnect loop, signal shutdown, JSON CLI, and user service unit.
- [ ] Run IPC/integration tests and exercise status/block/unblock (dependency resolution and sandbox socket permission prevented verification).

### Task 5: Generic X11 and Hyprland adapters

**Files:** `src/desktop/backends/x11.rs`, `src/desktop/backends/hyprland.rs`, `tests/x11_properties.rs`, `tests/hyprland_protocol.rs`.

**Interfaces:** Both adapters implement `DesktopBackend`. X11 exposes helper functions for reading `_NET_CLIENT_LIST`, `_NET_ACTIVE_WINDOW`, `WM_CLASS`, `_NET_WM_NAME`, `_NET_WM_PID`, and `_NET_WM_DESKTOP`, returning unsupported errors when required WM support is absent. Hyprland exposes bounded request/event socket helpers and preserves the original workspace in each hide receipt.

- [ ] Write `x11_properties_split_instance_and_class`, `x11_active_window_uses_root_atom`, `hyprland_client_parser_preserves_address_and_workspace`, and `hyprland_event_parser_handles_focus_open_close`.
- [ ] Run `cargo test --test x11_properties --test hyprland_protocol`; confirm helpers are missing.
- [ ] Implement X11 through x11rb and Hyprland through its native Unix sockets. Do not use shell helpers.
- [ ] Run focused and full tests; test X11 only where a generic WM session can be isolated from the i3 native backend.

### Task 6: KDE and GNOME Wayland bridges

**Files:** `src/desktop/backends/kde.rs`, `src/desktop/backends/gnome.rs`, `extensions/kwin/metadata.json`, `extensions/kwin/contents/code/main.js`, `extensions/gnome-shell/metadata.json`, `extensions/gnome-shell/extension.js`, `tests/bridge_protocol.rs`.

**Interfaces:** `KdeBackend::connect(connection)` requires the `org.kde.KWin` scripting service and the daemon's event object; `GnomeBackend::connect(connection)` requires the `org.awlimiter.GNOME` extension name. Both implement `DesktopBackend`; each reports service absence as a typed backend-unavailable error. The extension bridge transports JSON-normalized windows/events and has explicit minimize/restore methods.

- [ ] Write `bridge_window_schema_round_trips`, `bridge_missing_service_is_unavailable`, and `bridge_rejects_stale_window_id`.
- [ ] Run `cargo test --test bridge_protocol`; confirm adapter/bridge parser APIs are missing.
- [ ] Confirm failures before implementation.
- [ ] Implement event transport and window operations using documented KWin/Mutter APIs; limit advertised GNOME shell versions to those implemented in the extension.
- [ ] Run Rust tests and static syntax checks; mark runtime support unverified unless Plasma/GNOME sessions are available.

### Task 7: Documentation and final verification

**Files:** `README.md`, `ARCHITECTURE.md`, `LICENSE`, `config.example.toml`, `integrations/systemd/aw-limiter.service`, desktop manual-test matrix.

**Interfaces:** Documents the complete CLI/config, install and extension steps, tested matrix, known limitations, and upstream research.

- [x] Write README, architecture notes, and a manual matrix that marks adapters accurately.
- [ ] Run Cargo formatting, clippy, tests, and release build. Direct rustfmt checks pass for changed files except the i3 source, whose formatter invocation hangs; Cargo test/clippy/build cannot resolve dependencies.
- [ ] Complete X11, Hyprland, KDE, and GNOME adapters, then verify each in an appropriate session.
