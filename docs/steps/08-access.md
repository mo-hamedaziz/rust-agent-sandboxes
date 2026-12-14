# Step 8: Access - authentication, TLS, durable sessions, a web UI, no port-forward

- Date: 2026-11-29
- Status: Done
- Decisions: [ADR-0024](../decisions/0024-agent-loop-authentication-and-delegation.md) (authentication, delegation), [ADR-0025](../decisions/0025-tls-on-the-agent-loop.md) (TLS), [ADR-0026](../decisions/0026-gateway-on-loopback.md) (Gateway), [ADR-0027](../decisions/0027-durable-sessions.md) (durable sessions), [ADR-0028](../decisions/0028-web-ui.md) (UI), [ADR-0029](../decisions/0029-quay-pull-through-cache.md) (quay.io cache)

## Goal

Close the authentication and UI gaps against the article (its Console and API keys) before kagent, and go further where this design allows. The owner approved the plan's recommendations on 2026-11-29:
- service-account tokens;
- a Rust server-rendered UI;
- durable sessions;
- browser access through a local proxy.

## What was built

| Part | Result |
|---|---|
| 8a | The agent loop checks every caller's token (audience `agent-loop`) with TokenReview against an allow-list: people in `agent-users`, and scheduled runs. `agent-cli` gets a 1-hour token with `kubectl create token`. Sessions and workspaces belong to the person, at the agent loop and, through `x-on-behalf-of`, at the dispatcher, which accepts that header only from the agent loop. |
| 8b | The agent loop serves https only (`agent-loop-tls` from the in-cluster CA). Scheduled runs and `agent-cli` trust only that CA. |
| 8c | Sessions, events and transcripts are in SQLite on a PVC. Closed sessions stay listed and continue on a new sandbox. Retention is 30 days, and the history sent to the model is trimmed to fit. `agent-cli run --session ID` continues a session. |
| 8d | `/ui`, rendered in Rust: sessions with live events, start, send, delete; workspaces; scheduled runs. `agent-cli ui` is the local proxy that adds the token. |
| 8f | A Cilium Gateway with TLS passthrough on `127.0.0.1:8443` (`https://agents.localhost:8443`), through a Kind port mapping. The port-forward script is gone. |
| 8e | This log, six ADRs, two new verify tasks, the docs, and release v0.3.0. |

Built in a different order from the plan: 8b and 8f went in together, before 8c, because both change how every script reaches the agent loop. That way the scripts changed once.

## Problems found on the way

1. **`task up` timed out three times at `cilium:install`.** quay.io was slow while a model downloaded, then on its own. Fixed with a pull-through cache for quay.io in Colima ([ADR-0029](../decisions/0029-quay-pull-through-cache.md)). The next run got through Cilium at once.
2. **`agent-cli ui` panicked:** "no rustls crypto provider". It built its HTTP client before anything installed the provider; the other commands installed it as a side effect. The CLI now installs `ring` at startup.
3. **The proxy followed redirects itself**, so the browser stayed on the session list after starting a session. reqwest follows redirects by default; the CLI's client no longer does.
4. **`Referrer-Policy: no-referrer` made Chromium send `Origin: null` on form posts**, which the proxy's origin check refused. Changed to `same-origin`. Only the browser test could find this.
5. **The Gateway check read no certificate:** macOS's `openssl` (LibreSSL) has no `-ext`. The check now reads `-text`.
6. **Plain HTTP to the Gateway gets Envoy's own 404**, not a TLS alert. The check now asserts what matters: plain HTTP never reaches the agent loop.
7. **Two test-harness mistakes** (a recursive helper, a moved value), caught by the compiler.
8. **The first release gate failed one check:** `ownership: … got nothing`. The check looked up the dispatcher's session by the agent loop's session id, but since 8c the agent loop has its own ids. It passed in the run before 8c was deployed. During the deliberate-break run it also failed, and I wrongly took that for a side effect of the break. The check now links the two through the sandbox pod, and a fixed 2-second wait for its port-forward became a readiness loop. Then 3/3 runs passed, and the gate was rerun from scratch.

## Verification

**Rust: 47 tests** (was 39), new:
- the allow-list matcher;
- isolation between people through the agent loop (401, 401, 403, 404);
- delegation: only the agent loop may act for a person, and people stay apart at the dispatcher;
- the store survives a reopen, and deletes cascade;
- history trimming;
- a session survives a restart and continues with its history;
- the UI: own sessions only, no page without a token, escaped output, cross-site form posts refused, live fragments.

**Breaks shown to fail:**
- the agent loop without its ownership filter;
- the dispatcher accepting delegation from anyone;
- the UI without its cross-site check.

**Cluster:**

| Task | Checks | What |
|---|---|---|
| `access:verify` (new) | 21 | auth matrix; isolation between two people; ownership recorded at the dispatcher; a token-less pod labelled `scheduled-run` refused; plain HTTP to the agent loop refused in the cluster; the Gateway's TLS is the agent loop's own certificate (passthrough); port on 127.0.0.1 only, LAN refused |
| `ui:verify` (new) | 11 | headless Chromium through `agent-cli ui`: start a session from the form, the tool call and answer arrive live, the state badge turns Idle, no cookie no page, a cross-origin post refused, delete, no console errors |
| `lifecycle:verify` | 8 (+3) | a session survives an agent-loop restart (closed, with its events), continues on a new sandbox, delete removes it |
| `agent:verify`, `schedule:verify`, `workspace:verify` | unchanged counts | now through the Gateway, with tokens and TLS |

**Breaks shown to fail in the cluster** (Flux suspended, then restored through Flux):
- `AGENT_CLIENTS` widened to `system:serviceaccount:default:*`: `FAIL auth: a valid token of an account outside agent-users: want 403, got 200`.
- `SESSIONS_DB` removed: `FAIL durable: session … after the restart: not listed`, and the continuation fails.

The live session page, from the browser test: the sandbox, the user's prompt, `$ uname -r` with `4.19.0-gvisor`, the agent's answer, and "Turn finished", all arriving without a reload.
