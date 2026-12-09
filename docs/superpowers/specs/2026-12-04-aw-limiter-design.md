# aw-limiter Design

## Intent

Build a lightweight, user-session Linux daemon that continuously hides or minimizes selected application windows. The first release is a voluntary productivity tool and a future foundation for ActivityWatch integration. It does not collect usage history or impose security controls.

## Goals

- One desktop-independent Rust backend interface for discovery, focus, events, hiding/minimizing, and restoration.
- A persistent daemon and local Unix socket CLI with exact, case-insensitive application matching.
- Prefer native APIs for i3, Sway, Hyprland, KWin, and GNOME; use EWMH/ICCCM on generic X11.
- Use events and bounded channels, recover after compositor restarts, and restore only windows changed by aw-limiter.
- Report unavailable bridges and unsupported operations instead of claiming protection.

## Non-goals

Usage tracking, ActivityWatch APIs, budgets, GUI/TUI, browser rules, process termination, privilege escalation, tamper-proofing, and cloud services.

## Approaches considered

1. **Native adapters behind one trait (selected).** Implement each protocol or compositor bridge at its actual boundary. This preserves application identity and truthful capabilities, at the cost of several small adapters and extension assets.
2. **Reuse awatcher as the backend.** awatcher already tracks X11, Sway, Hyprland, KDE, and GNOME, but its `watchers` library is coupled to ActivityWatch reporting and has no window-control/restoration interface. Adapting it would add coupling without replacing enforcement work.
3. **Use generic X11/XWayland as a universal fallback.** This is small but cannot see native Wayland windows and may select an incomplete view of a Wayland session. It is rejected for automatic detection.

The request explicitly says to begin implementation and supplies the intended architecture, so routine design decisions are delegated to the implementer. The implementation is staged: the common core and i3/Sway path must work first; other adapters are included only when their real APIs can be exercised without pretending to support unavailable operations.

## Architecture

```text
CLI ── versioned JSON over private Unix socket ── Daemon actor
                                                     │
                                      EnforcementController
                                                     │
                                           DesktopBackend
                      ┌───────────┬───────────┬──────┴──────┬──────────┐
                      i3/Sway     X11       Hyprland      KWin       GNOME
```

The daemon owns the restricted application set, matching, window receipts, reconnection, and shutdown restoration. Backends own only desktop communication and window operations. CLI inspection commands may connect directly to a detected backend; state-changing commands go through the daemon.

The common model uses opaque string IDs scoped by a backend instance, explicit `Option` fields, separate application aliases, capability flags, and a typed restriction receipt. `Auto` strategy resolves only to an operation advertised by the selected backend. i3/Sway use their native IPC tree and events, moving eligible containers to the scratchpad and recording their original workspace. Generic X11 uses x11rb and only advertises EWMH/ICCCM behavior it can detect. Hyprland uses its request and event sockets and a named special workspace. KWin uses its documented scripting API over session D-Bus: a resident script reports window changes outward, while one-shot scripts loaded through `org.kde.kwin.Scripting` perform snapshots and operations. GNOME Wayland requires the aw-limiter Shell extension; its D-Bus service exposes window state, events, minimize, and restore. A Wayland session never falls back to XWayland merely because `DISPLAY` exists.

An actor serializes controller operations and bounded IPC requests. Event streams use bounded Tokio channels. Disconnects trigger bounded exponential backoff; reconnection obtains a fresh snapshot and re-applies policy. Receipts make repeated events idempotent and allow unblock/shutdown restoration. Runtime restriction state is session-local and is not preserved across daemon restarts.

## Constraints and design calls

- A simple single Cargo package is sufficient; no workspace split is needed yet.
- Use Tokio, Clap, Serde/JSON, TOML, `thiserror`, tracing, `async-trait`, x11rb, and zbus. Avoid shelling out for desktop control.
- Use MPL-2.0, matching ActivityWatch. No awatcher code will be copied; acknowledge it as upstream research.
- GNOME Shell internals are version-sensitive. The extension advertises only versions it explicitly supports, and missing/incompatible extension means unavailable backend.
- KWin scripting is asynchronous. Operations report failure unless the script load/run path returns success; an IPC success acknowledgement alone does not claim that a window was hidden.
- Generic X11 support is conditional on window-manager properties and ICCCM/EWMH behavior. X11 runtime compatibility must be documented as verified only for sessions actually tested.
- No root privileges are needed. The daemon socket is placed under the user runtime directory and mode 0600.
- Every backend operation that cannot be provided returns an explicit unsupported/error result.

## Verification

Unit tests cover detection decisions, matching, controller state, capabilities, protocol framing, and malformed IPC. Backend protocol parsers have fixture tests. The available i3/X11 session is used for direct runtime checks where feasible. Sway, Hyprland, Plasma, and GNOME remain unverified unless an appropriate session is actually available. The final README separates implemented, compiled, and runtime-verified support.

## Research references

- [awatcher README and backend notes](https://github.com/2e3s/awatcher) and [watchers Cargo manifest](https://raw.githubusercontent.com/2e3s/awatcher/main/watchers/Cargo.toml): existing Rust tracking supports X11, Sway/Hyprland, KWin, and GNOME; GNOME requires an extension, and the watcher layer is coupled to ActivityWatch client reporting.
- [i3 IPC documentation](https://i3wm.org/docs/ipc.html) and [Sway IPC manual](https://github.com/swaywm/sway/blob/master/sway/sway-ipc.7.scd): compatible request/event framing, tree listing, window events, and scratchpad operations.
- [Hyprland IPC](https://wiki.hypr.land/ipc/): request socket and event socket are separate Unix sockets.
- [KWin scripting API](https://develop.kde.org/docs/plasma/kwin/api/) and [KWin scripting tutorial](https://develop.kde.org/docs/plasma/kwin/): window IDs, minimization, events, script packaging, and asynchronous D-Bus calls.
- [Mutter Meta.Window API](https://gnome.pages.gitlab.gnome.org/mutter/meta/class.Window.html): protocol-independent window objects and minimize/unminimize operations.
- [x11rb docs](https://docs.rs/x11rb/latest/x11rb/) and [EWMH specification](https://specifications.freedesktop.org/wm/latest/): Rust X11 protocol support and optional window-manager capabilities.
- [aw-server-rust](https://github.com/ActivityWatch/aw-server-rust) and [ActivityWatch](https://github.com/ActivityWatch/activitywatch): consulted for project conventions and license alignment; no ActivityWatch API integration is in scope.
