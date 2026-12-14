# ADR-0015: Dispatcher with two APIs, service-account identity, and an MCP endpoint per session

- Status: Accepted
- Date: 2026-11-27

## Context

The dispatcher sits between two trust zones:

- the agent loop in `agent-control`, which is trusted and talks to the model;
- the sandboxes in `agent-sandboxes`, which are untrusted and run model-written commands.

It must:

- hand each session its own sandbox;
- carry tool calls one way and results the other;
- never let a sandbox act for another session, or act as a client.

[ADR-0009](0009-own-agent-runtime-in-rust.md) chose MCP for the client side, and [ADR-0012](0012-sandbox-pod-relay-executor-split.md) defined the sandbox side.

## Decision

**Two APIs on two ports**, so the network policy can separate them before any code runs:

| Port | API | Callers (network) | Callers (identity) |
|---|---|---|---|
| 8080 | Sandbox API: `GET /v1/sandbox/next` (long-poll), `POST /v1/sandbox/results` | Pods labelled `app.kubernetes.io/name: sandbox` | Service account `agent-sandboxes:sandbox`, token bound to a pod |
| 8081 | Control API: `POST/GET /v1/sessions`, `GET/DELETE /v1/sessions/{id}`, MCP at `/v1/sessions/{id}/mcp` | Pods in `agent-control` | Service accounts listed in `CONTROL_CLIENTS` (today `agent-control:agent-loop`) |

**Identity.** Every request carries a projected service-account token with audience `agent-dispatcher`, and the dispatcher checks it with TokenReview:

- A token for another audience gets 401, and so does a missing token.
- A valid token from an account the API does not accept gets 403.
- On the sandbox API, the token's pod name (`authentication.kubernetes.io/pod-name`) selects the session. A sandbox can only receive and answer its own session's calls.
- Sessions belong to the account that created them. Another client gets 404.

**Sandboxes.** One `SandboxClaim` per session, against the warm pool, labelled `app.kubernetes.io/managed-by: dispatcher`. The session is ready when the claim reports `status.sandbox.name` and `Ready`. Deleting the session deletes the claim, and the controller deletes the sandbox and its pod. At startup, the dispatcher deletes managed claims left by a previous process.

**Calls.**
- Tool calls queue per session in memory.
- An idle relay that is already long-polling is woken when its pod gets a session, so the first call does not wait out the poll.
- Each call waits for its result for the tool's own timeout plus 30 s. Closing the session fails pending calls at once.

**MCP.**
- One endpoint per session, served by rmcp's Streamable HTTP service, stateless, with JSON responses.
- It speaks both the `2026-07-28` protocol and the older `initialize` handshake, so existing MCP clients (kagent, step 7) can connect.
- Tool arguments the model gets wrong come back as a tool error the model can correct, not a protocol error.

**Deployment.**
- One replica with `Recreate`, because sessions live in memory.
- Runs under runc, not gVisor: it runs no model-written code.
- Static binary on `scratch`, read-only, non-root.
- RBAC: `system:auth-delegator` for TokenReview; in its own namespace, `get/list/create/delete` on `sandboxclaims` only.
- Its only egress is the API server.

## Consequences

- A stolen sandbox token is useless on the control API: the network blocks the port, and the identity check would reject it anyway (verified with both).
- A token from the agent loop is useless on the sandbox API.
- kagent can be added as a second control client by listing its service account in `CONTROL_CLIENTS` and allowing its namespace to reach 8081 (step 7).
- Every long-poll and result costs one TokenReview call. With 2–6 sandboxes polling every 25 s, that is negligible. A short-lived cache can be added if it ever matters.
- A dispatcher restart loses running sessions. Their claims are cleaned up at the next start.
- Traffic is plain HTTP inside the cluster (see the README limitations).

## Alternatives considered

- **One port, identity checks only:** a compromised sandbox could still reach the control API and probe it. Two ports let Cilium refuse the connection first.
- **Shared secrets or API keys:** they have to be created, distributed and rotated. Projected tokens are issued, bound to a pod and rotated by Kubernetes.
- **Reading the pod name from a header the relay sends:** forgeable. The pod name from TokenReview is signed by the API server.
- **Session in an MCP header or tool argument instead of the URL:** a URL per session works with any MCP client that can be given an endpoint, including kagent's `RemoteMCPServer`.
- **A hand-written MCP server:** rmcp is the official Rust SDK and tracks protocol changes, such as the stateless `2026-07-28` revision.
