# ADR-0028: A web UI rendered in Rust by the agent loop, opened through a local proxy

- Status: Accepted
- Date: 2026-11-29

## Context

The article's users get Anthropic's Console: sessions, their events, a way to start one. This project had only `agent-cli`.

## Decision

- **Pages:**
  - The agent loop serves `/ui`, rendered on the server with maud (Rust templates, escaped by default).
  - The pages cover sessions (live and past), a session's full event stream, starting a session (optionally on a named workspace), sending a message, and deleting.
  - They also show workspaces (list, delete) and scheduled runs: CronJobs and their recent Jobs, read-only, through a Role on `cronjobs` and `jobs`.
- **Live updates:**
  - Server-sent events of HTML fragments rendered by the same code as the page.
  - One static script (`/ui/app.js`, about 30 lines) appends them, and reconnects from the last event it saw.
- **Same authentication as the API (ADR-0024):** every page shows only the caller's own sessions and workspaces.
- **Hardening:**
  - CSP `default-src 'self'` with no inline script or style;
  - `frame-ancestors 'none'`;
  - `nosniff`;
  - `Referrer-Policy: same-origin`. `no-referrer` would make browsers send `Origin: null` on form posts, which the checks below refuse.
  - Form posts from another site are refused (`Sec-Fetch-Site`, `Origin`).
- **`agent-cli ui`:**
  - A proxy on 127.0.0.1 that adds the person's token (renewed before it expires), so the browser holds no credential.
  - It prints a link with a secret key, which becomes an HttpOnly, SameSite=Strict cookie. Every other request needs that cookie.
  - Non-GET requests must come from the proxy's own origin.
  - It passes redirects through to the browser.

## Consequences

- No JavaScript toolchain, and Rust for the project's own code, as the project rules require. The one script is small and static.
- The UI is as private as `agent-cli`: on this machine, for people with a kubeconfig. Reach beyond the host is a later improvement.
- The test is a headless Chromium (Playwright, Python) in `task ui:verify`. It is test tooling, like the diagram tooling, not shipped code.

## Alternatives considered

- **A JavaScript single-page app:** richer, but a second toolchain and an exception to the Rust rule.
- **Rust compiled to WebAssembly (Leptos, Yew):** Rust in the browser, at the cost of a WASM build and a large bundle for a few pages.
- **The token pasted into a login page:** the browser would then hold the credential.
- **Waiting for kagent's UI (step 9):** it would show kagent's agents, not this agent loop's sessions.
