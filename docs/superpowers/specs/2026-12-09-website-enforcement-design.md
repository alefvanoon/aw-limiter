# Website enforcement design

## Goal
Add Brave top-level website restrictions for Focus and ActivityWatch-backed daily site limits, managed from the existing dashboard.

## Decisions
- `aw-limiter` owns policy; `aw-watcher-web` remains the source of browser activity.
- A separate Manifest V3 extension blocks top-level navigations using `declarativeNetRequest` session rules.
- The extension connects to a per-user native host. The host relays daemon rule snapshots over the existing Unix socket; no HTTP management endpoint or full URL/title data crosses this bridge.
- Domains are canonical lowercase hostnames and match the host plus its subdomains. Daily totals use local-day ActivityWatch browser events intersected with foreground Brave window events and non-AFK periods.
- Missing web watcher or native bridge is reported unavailable, never as zero usage. Browser enforcement remains voluntary and Brave-first.

**Implementation update (2026-12-11):** In addition to redirecting new top-level
navigations, the extension covers matching tabs that were already open when a
rule arrived. It overlays the page without navigating or replacing the document,
so current form state is preserved. The isolated browser smoke in the manual
test matrix verifies that behavior.
