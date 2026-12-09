# Web Managed Applications Design

## Intent

Let users configure every aw-limiter setting in its local web dashboard, with no user-edited TOML file.

## Goals and limits

- Discover installed launchers from XDG application directories and merge them with windows currently reported by the selected desktop backend.
- Match only stable identifiers: desktop-file ID, Wayland app ID, X11 class/instance, startup class, and executable name. Never infer identity from a window title.
- Let the dashboard refresh and search the catalog, select Focus apps, set daily limits, and save the exact aliases used by enforcement.
- Let the dashboard configure the ActivityWatch server, bucket IDs, optional API key, restriction strategy, and restoration behavior.
- Persist app profiles, rules, and settings in the existing owner-only dashboard policy file.
- Detect the desktop automatically; unsupported backend overrides are not presented as user settings.

Out of scope: launching applications, editing icons, background rescanning, new desktop backends, ActivityWatch accounting changes, and manual alias editing in this iteration.

## Approaches

1. Keep TOML settings and add a dashboard UI over app rules. This still requires manual configuration outside the web app.
2. Discover installed desktop entries and live windows, then store rules and settings in the dashboard policy. This reuses the atomic local file and keeps enforcement in the daemon.
3. Persist a separate app database and add a profile-management service. This adds storage without a need beyond the existing atomic policy file.

## Design calls

- Use XDG application directories, honoring user data before system data. Parse only the `Desktop Entry` group and ignore hidden/non-application launchers.
- Merge live window identity fields into matching launchers; expose unmatched live windows as running-only entries. Mark identifier collisions as ambiguous.
- The dashboard refresh action rescans launchers and queries current windows; no periodic app-catalog polling is added.
- Store selected app names, match aliases, Focus selection, daily limits, and user settings in `dashboard-policy.json`.
- Do not read or write a user TOML configuration file. Use automatic desktop detection and local ActivityWatch defaults on first run.
- Send changed ActivityWatch settings to the budget monitor immediately; validate them before saving.
- The dashboard may display detected aliases so users can understand what will match, but alias editing is deferred.

## Success checks

- Installed and running applications appear in the dashboard without TOML app entries.
- A dashboard selection updates the daemon matcher immediately, survives daemon restarts, and continues to enforce new matching windows.
- ActivityWatch and enforcement settings can be changed in the dashboard and are active without restarting the daemon.
- No TOML file is required for application rules, ActivityWatch, backend selection, or enforcement preferences.
- Discovery never uses window titles and flags ambiguous identity aliases.
- Rust and dashboard tests, Clippy, and release build pass.
