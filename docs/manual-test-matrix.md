# Manual desktop test matrix

Backends are not considered runtime-tested until the command paths below are exercised in the named desktop session. Build or unit-test success alone is not runtime verification.

| Desktop/session | Detection | List/focus/events | Restrict/restore | Current status |
|---|---:|---:|---:|---|
| i3 on X11 | Passed | Passed | Passed | Release binary detected i3, listed windows, found focus, and started event stream. Focus sent `WM_DELETE_WINDOW` to a disposable xmessage window, which exited. An isolated Focus Mode smoke verified that a matching window opened during a paused session also received a normal close request. Manual block/unblock was exercised with disposable tiled and floating xmessage windows; both returned to their original workspace and layout, outside the scratchpad. A later isolated daemon smoke also verified that a newly opened matching window is restricted, unblock restores existing and new windows, and graceful daemon shutdown restores affected windows. A save-confirmation case remains untested. |
| Sway on Wayland | Pending | Pending | Pending | Adapter implemented and compiled; live session test required, including native Wayland and XWayland close requests |
| Generic X11 (XFCE/Cinnamon/MATE/Openbox) | Implemented, live probe pending | Compiled and unit-tested, generic-WM test pending | Compiled, generic-WM test pending | Under the available i3/X11 session, an explicit `x11` daemon discovered a pre-existing focused xmessage window and sent `WM_DELETE_WINDOW`; the disposable window exited. A manual block request returned exit code 4 and left another disposable window open because i3 did not advertise minimize support. These verify the X11 close and unsupported-operation paths on i3's X server, not compatibility with a generic window manager. Minimization and restoration remain unverified. No Xvfb/Openbox/XFCE/Cinnamon/MATE session is available here. |
| KDE Plasma 6 on Wayland | Implemented, bridge probe required | Compiled and unit-tested, live test pending | Compiled, live test pending | KWin script and Rust session-D-Bus bridge are implemented. Script-reload recovery retains ownership only when the KWin UUID, minimized state, and application identity still match; a script command re-adopts the ownership token before restoration. Rust and script-level regression tests cover this path. Install/enable the script and verify registration, events, minimize/restore ownership, close, and reconnect in Plasma 6 before claiming runtime support. |
| KDE Plasma on X11 | Implemented, bridge probe required | Compiled and unit-tested, live test pending | Compiled, live test pending | The KWin bridge is selected first; generic X11 may be selected if the bridge is unavailable. Test both detection paths and restoration in a Plasma X11 session. |
| GNOME on Wayland | Source prototype; not packaged | Rust adapter protocol-tested; JavaScript syntax-checked | Not installable or runtime-verified | No Shell major is declared in metadata. The extension prototype's in-memory ownership receipts do not survive extension reload; a verified release requires a live Shell test and safe recovery behavior. |
| GNOME on X11 | Generic X11 fallback implemented, live probe pending | Compiled and unit-tested, live test pending | Compiled, live test pending | When the GNOME extension is unavailable, detection can fall back to the verified X11 manager contract; runtime check in a GNOME X11 session is pending. |
| Hyprland on Wayland | Implemented, socket probe required | Compiled and unit-tested, live test pending | Compiled, live test pending | Native command/event socket adapter persists bounded, owner-only recovery receipts and restores only when the same window remains in its recorded aw-limiter workspace. Verify auto-detection, events, special-workspace restoration, user special-workspace preservation, close requests, daemon crash recovery, and compositor restart in a real Hyprland session. |

For each implemented desktop, verify: `desktop detect --json`, windows and focused output, live event delivery, Focus close requests (including a save-confirmation case), manual/budget hide of a configured harmless test application, restricting a newly opened window, unblocking/restoration, daemon shutdown restoration, daemon crash/restart recovery, compositor disconnect/reconnect, and a user-owned scratchpad window remaining untouched. The i3/X11 close request was runtime-tested with a disposable xmessage window; other close cases remain pending.

## Standalone aw-limiter dashboard

| Check | Status | Notes |
|---|---|---|
| Versioned policy schema and persistence | Passed | Rust tests cover default seeding, atomic save/reload, owner-only file mode, malformed JSON, unknown apps, invalid versions, and zero limits |
| HTTP routes and static assets | Passed | Axum router tests verify page/module assets and authorized policy writes wait for daemon acknowledgement |
| Host, Origin, and cookie checks | Passed | Tests reject foreign origins/hosts and absent or incorrect session cookies |
| Browser policy helpers | Passed | Node tests cover profile normalization, manually added sites with empty history, subdomain usage totals, and minute-to-second conversion |
| Dashboard against a live daemon | Passed (HTTP and visual) | i3 daemon served the page/assets; authenticated policy save, cross-origin rejection, Focus on/off via dashboard and CLI, AW health refresh, and unchanged AW settings were verified. Focus, Distractions, and Settings were visually reviewed in Firefox against an isolated daemon; the Focus view fit the captured desktop viewport without scrolling. |

## Daemon-backed desktop CLI

| Check | Status | Notes |
|---|---|---|
| Status and backend selection | Passed | An isolated daemon with temporary XDG config/state/runtime directories reported its selected i3 backend and capabilities; `desktop detect --json` returned the same healthy backend. |
| Window snapshot and focus | Passed | `desktop windows --json` returned 10 windows and `desktop focused --json` returned a focused window through daemon IPC. Window titles were not retained in the test report. |
| Event subscription and shutdown | Passed | `desktop watch` received i3 updates through the daemon event stream and stopped on client disconnect; `aw-limiter stop` shut down the isolated daemon cleanly. |
| Stop while desktop IPC is unavailable | Automated integration passed | The real daemon binary retried a missing i3 socket, acknowledged `aw-limiter stop` through its startup control socket, and exited cleanly. |

## Brave website enforcement

| Check | Status | Notes |
|---|---|---|
| MV3 extension manifest, service worker, and open-tab blocker | Partially runtime smoke-tested with isolated Brave profile | Live Brave redirected a new navigation to `example.com` when Focus was enabled, released it on Focus off, and removed the restriction after daemon/native-host disconnect. To runtime-test the overlay, open a harmless page with an unsaved form value before enabling its website rule; verify the overlay appears without navigation, then unblock and confirm the original form value remains. Automated tests cover this path, but it still needs a live smoke test. This environment required `--no-sandbox --no-zygote` because ordinary Brave startup failed in the zygote; verify a normal sandboxed launch before release. |
| Native Messaging host and per-user Brave registration | Temporary registration and handshake runtime-verified | `aw-limiter browser install EXTENSION_ID` wrote the host manifest under a temporary `XDG_CONFIG_HOME`; the extension connected to the isolated daemon and exchanged rule snapshots. The actual user profile was not modified. |
| Focus website rules from dashboard to browser | Daemon-to-browser Focus path runtime smoke-tested | A temporary Focus site policy delivered through the daemon redirected Brave to the blocked page. Focus off and daemon disconnect both removed the rule. The dashboard save path is covered separately by HTTP tests. |
| ActivityWatch Brave site time and daily limit | Live ActivityWatch-to-Brave threshold redirect verified in an isolated profile | `ActivityWatchClient::website_usage` queried the local ActivityWatch 0.14.3 server using its local Brave, window, and AFK buckets. An isolated i3 daemon applied a one-second limit to an active host selected in memory; `/api/status` reported the native bridge as applied, and headless Brave redirected navigation to the extension's blocked page. Hostnames were omitted; no AW buckets or normal configuration changed, and the user's normal Brave profile was not touched. The smoke required `--no-sandbox --no-zygote`; ordinary sandboxed Brave startup remains unverified. Only a local Brave bucket is selected; generic Chromium buckets are intentionally excluded. |

## ActivityWatch policy checks

The current localhost ActivityWatch metadata, AFK-filtered active-usage query, daemon budget-monitor health, and doctor output have been runtime-verified with a synthetic app alias. Before calling threshold enforcement runtime-verified, configure a harmless real application alias and a low daily limit, then confirm the daemon blocks it at the threshold, excludes AFK periods, retains a known block during an AW outage, and updates after the next local-day rollover. This full policy flow has unit coverage but has not been exercised against a real application window.
