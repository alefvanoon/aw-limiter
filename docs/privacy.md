# Privacy and data flow

aw-limiter is a local application. It has no account system, cloud service, or telemetry endpoint.

## ActivityWatch

The daemon reads application and browser usage from the configured ActivityWatch server. The default endpoint is `http://localhost:5600/`. HTTP is accepted only for localhost or an IP loopback address; remote servers must use HTTPS. The configured API key is sent as a bearer credential, redirects are not followed, and ActivityWatch requests bypass environment proxy settings so local traffic and credentials are not sent through an HTTP proxy. Remote HTTPS servers must be directly reachable. Each response is limited to 8 MiB; oversized or malformed responses are reported as ActivityWatch errors.

Usage queries use app identity, timestamps, duration, and AFK intervals to calculate daily limits. The dashboard displays aggregate usage. For website usage, aw-limiter reads ActivityWatch URL event values, including their full URLs, from the configured local API response and parses them transiently to extract hostnames and durations. It stores and displays only hostname aggregates; paths, titles, and query strings are not retained or sent to the browser bridge.

Desktop backends may read window titles for the local window list and event stream. Titles do not identify applications and are not sent to ActivityWatch. The KDE and GNOME bridges omit titles from their D-Bus payloads; other backends expose them only to the local daemon, CLI, and dashboard.

When generic X11 enforcement minimizes a window, aw-limiter writes a small versioned ownership marker to that X11 window so it can safely identify and restore the window after a daemon crash. The marker contains application identifiers and a process ID when available; it does not contain the window title. The marker is removed when the window is restored.

Hyprland crash recovery stores an owner-only receipt under `$XDG_STATE_HOME/aw-limiter/` (or `~/.local/state/aw-limiter/`). It contains the compositor instance signature, window address, application identity, and original and aw-limiter workspace names so recovery can verify ownership before restoring. It does not contain window titles and is removed after restoration or when the recorded window is no longer in the owned workspace.

## Local state

The dashboard policy stores selected application identifiers, website hostnames, ActivityWatch connection settings, and restriction rules under `$XDG_CONFIG_HOME/aw-limiter/` (or `~/.config/aw-limiter/`). Timer preferences and history are stored under `$XDG_STATE_HOME/aw-limiter/` (or `~/.local/state/aw-limiter/`). Runtime IPC and the daemon lock are stored under `$XDG_RUNTIME_DIR/aw-limiter/` where available.

The control socket and dashboard are local to the current user session. The dashboard binds to loopback. The daemon does not expose a TCP management API.

## Brave

Domain enforcement requires the Brave extension to inspect top-level navigation hostnames. The extension forwards the hostname and an enforcement reason to the local native messaging host. It does not forward page titles, paths, or query strings. The extension requests broad host access so that a user can add arbitrary domains; users can inspect or remove that permission in Brave's extension settings.

## Logs and support reports

Logs are local to the daemon process or the user service manager. Before sharing logs or diagnostics, review them for hostnames, application identifiers, window titles, and ActivityWatch credentials. Do not publish full browsing URLs or API keys in issue reports.
