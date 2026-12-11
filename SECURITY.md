# Security policy

aw-limiter is a voluntary productivity tool, not a security boundary or sandbox. A user who controls the session can stop the daemon, change desktop settings, or use another application.

## Reporting a vulnerability

Please report security issues through [GitHub's private vulnerability reporting](https://github.com/alefvanoon/aw-limiter/security/advisories/new). Include the affected version, desktop and browser, a concise reproduction, and the impact. Do not open a public issue for an unpatched vulnerability.

Never include ActivityWatch API keys, full page URLs, window titles, or private application data in a report. The maintainers will acknowledge reports and coordinate a fix and disclosure, but cannot promise a fixed response time.

## Security boundaries

- The daemon and dashboard run as the logged-in user; no root service is required.
- The control socket is local to the user session. The dashboard listens on loopback.
- ActivityWatch API keys may be used with loopback HTTP or remote HTTPS only. The client does not follow redirects.
- The Brave extension sends hostnames and restriction reasons to the local native host; it does not need page paths or titles for domain enforcement.
- Desktop restrictions are voluntary and must not be presented as tamper-proof process or network controls.

See [`docs/privacy.md`](docs/privacy.md) for the application data flow.
