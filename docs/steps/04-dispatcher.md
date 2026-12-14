# Step 4: dispatcher

- Date: 2026-11-27
- Status: Done

## Goal

A Rust dispatcher in `agent-sandboxes` that:

- creates a `SandboxClaim` per session;
- authenticates every caller with TokenReview;
- queues tool calls per session;
- exposes the sandbox tools over MCP.

It must be proven from the agent loop's seat, before the agent loop exists (step 5).

## What was built

| Layer | Component | Where |
|---|---|---|
| Rust | `dispatcher` crate. Modules: `auth` (TokenReview, per-API policy), `sandboxes` (`SandboxClaim` lifecycle, startup cleanup), `sessions` (state, per-session queue, long-poll delivery), `api` (sandbox and control routers), `mcp` (rmcp server handler), `client` (control and MCP client, reused by the agent loop in step 5), `probe` (in-cluster check) | [rust/crates/dispatcher](../../rust/crates/dispatcher/src) |
| Rust | 5 tests: 2 unit tests on sessions, 3 end-to-end tests. The end-to-end tests run the dispatcher with the real relay and executor and a real MCP client, using fake claims and a static token table. | `sessions.rs`, [tests/end_to_end.rs](../../rust/crates/dispatcher/tests/end_to_end.rs) |
| Image | `localhost:5001/rust-agent-sandboxes/dispatcher`: static binary on `scratch`, 19 MB. Same Dockerfile as the worker, one target per image. | [rust/Dockerfile](../../rust/Dockerfile), `task image:dispatcher` |
| Flux (apps) | ServiceAccount `dispatcher`; ClusterRoleBinding to `system:auth-delegator`; Role limited to `sandboxclaims` (get, list, create, delete); Deployment (1 replica, `Recreate`, non-root, read-only); Service with ports `sandbox` 8080 and `control` 8081 | [agent-sandboxes/dispatcher.yaml](../../kubernetes/apps/agent-sandboxes/dispatcher.yaml) |
| Flux (apps) | `CiliumNetworkPolicy dispatcher`: 8080 from sandbox pods, 8081 from `agent-control`; egress to the API server only | [agent-sandboxes/network-policy.yaml](../../kubernetes/apps/agent-sandboxes/network-policy.yaml) |
| Flux (apps) | ServiceAccount `agent-loop` in `agent-control`, with no API permissions. `agent-control-egress` now also allows the dispatcher's 8081. | [agent-control/](../../kubernetes/apps/agent-control/) |
| Task | `image:dispatcher`; `image:build` and `image:ensure` generalized to every image in `kustomization.yaml`; `dispatcher:verify` | [Taskfile.yml](../../Taskfile.yml), [scripts/dispatcher-verify.sh](../../scripts/dispatcher-verify.sh), [kubernetes/verify/dispatcher-probe.yaml](../../kubernetes/verify/dispatcher-probe.yaml) |

The design decisions are in [ADR-0015](../decisions/0015-dispatcher-apis-and-identity.md).

## How a tool call flows now

1. The client (the probe now, the agent loop in step 5) sends `POST /v1/sessions` on 8081 with its token. The dispatcher:
   - checks the token with TokenReview (audience `agent-dispatcher`, account `agent-control:agent-loop`);
   - creates `SandboxClaim session-<id>`;
   - polls until the claim reports `status.sandbox.name` and `Ready`. With a warm pool this took **about 260 ms**.
2. The relay in that sandbox pod is already long-polling `GET /v1/sandbox/next`. The dispatcher maps the poll to the session through the pod name in the relay's token. When the session is created, the waiting poll is woken.
3. The client calls a tool over MCP at `/v1/sessions/<id>/mcp`. The call is queued, the relay picks it up, the executor runs it, and the relay posts the result to `POST /v1/sandbox/results`. The dispatcher accepts it only from that pod, and only once, then answers the MCP call. Measured round trip for `bash`: **14–27 ms**.
4. `DELETE /v1/sessions/<id>` deletes the claim. The controller deletes the sandbox and its pod, and the warm pool refills.

## Verification

```
$ task dispatcher:verify
PASS dispatcher: rolled out
PASS probe: session 0e6d4e027e6c bound to sandbox sandbox-jdl86 in 262 ms
PASS probe: mcp 2026-07-28 (stateless): tools/list -> bash, read, write, edit, glob, grep
PASS probe: mcp 2026-07-28 (stateless): bash ran in the gVisor sandbox as uid 1001 (16 ms)
PASS probe: mcp initialize handshake (legacy): tools/list -> bash, read, write, edit, glob, grep
PASS probe: mcp initialize handshake (legacy): bash ran in the gVisor sandbox as uid 1001 (14 ms)
PASS probe: tools: write then read in the session's /workspace
PASS probe: egress: curl example.com from the sandbox fails
PASS probe: isolation: session d98557237f2b (sandbox sandbox-gsx2b) cannot read session a's file
PASS probe: sessions deleted
PASS cleanup: claims, sandboxes and pods of both sessions deleted
PASS cleanup: warm pool refilled to 2 ready sandboxes
PASS auth control API: agent-loop token accepted (200)
PASS auth control API: no token (401)
PASS auth control API: agent-loop token for another audience (401)
PASS auth control API: another service account (403)
PASS auth control API: stolen sandbox token (403)
PASS auth sandbox API: relay's own token accepted (idle) (204)
PASS auth sandbox API: no token (401)
PASS auth sandbox API: sandbox token not bound to a pod (403)
PASS auth sandbox API: agent-loop token (403)
PASS network: agent-control cannot reach the sandbox API (000)
PASS network: sandboxes cannot reach the control API (000)
PASS network: other namespaces cannot reach the control API (000)
PASS network: other namespaces cannot reach the sandbox API (000)
PASS network: dispatcher reaches the API server (200)
PASS network: dispatcher cannot reach the internet (000)
PASS network: dispatcher cannot reach the host's loopback (000)
```

**How the checks are made able to fail:**

- **Auth checks** use real tokens from `kubectl create token`: the right account with the wrong audience, the wrong account with the right audience, and a sandbox token bound to a real warm pod, as if stolen. Each place that sends a refused request also sends an accepted one (200 or 204), so a dead endpoint cannot pass as "refused".
- **Network checks** request the same URLs that succeed from the allowed side, so `000` means the policy, not a dead port.
- **The dispatcher's own egress** is tested from an ephemeral container in its pod, which has the same network identity. Reaching the API server (200) is the control for the two blocked targets. Each run leaves one finished ephemeral container in the dispatcher pod's spec until the pod is replaced.
- **Rust tests:** two deliberate mutations were made and reverted.
  - Skipping the session-owner check made `sessions_are_isolated` fail.
  - Letting any sandbox answer any call made `a_sandbox_only_gets_and_answers_its_own_sessions_calls` fail. The first test draft did not catch this: its forged result used an unknown call ID. The unit test that does catch it was added.

All earlier checks still pass: `task verify` 4/4, `task model:probe` 6/6, `task sandbox:verify` 14/14. In `task sandbox:verify`, the DNS control now resolves the dispatcher's name instead of getting NXDOMAIN. Rust: 19 tests, clippy `-D warnings` clean.

## Problems hit

| Problem | Cause | Fix |
|---|---|---|
| rmcp 3.12 differs from older examples: `ServerConfig`, `CallToolResponse`, a stateless `2026-07-28` protocol, `server/discover` | The MCP spec removed sessions in `2026-07-28`, and rmcp follows it | Read the crate's own tests and wrote the handler against them. The server runs stateless (`legacy_session_mode(false)`, JSON responses) and still serves `initialize` clients, both tested. |
| `TokenReviewSpec.token` type mismatch | k8s-openapi 0.29 made `token` a plain `String` | Pass the string |
| A kube client without a crypto provider would panic at its first TLS connection | `default-features = false` dropped kube's `ring` feature, leaving rustls 0.23 with no provider | Enable `ring` explicitly |
| Woken long-polls could miss a session created between the check and the wait | `Notify::notify_waiters` only wakes futures that are already registered | `notified()` is pinned and `enable()`d before checking the session map |
| The probe's output was buried in rmcp info logs | rmcp logs every client connection at info | `RUST_LOG=warn` in the probe Job |
| The dispatcher egress check got empty output | The ephemeral container finished before `kubectl debug -i` attached | Name the container and read its logs |
| The first draft of the sandbox-API checks ran from a client pod that the policy does not allow on 8080 | Only sandbox pods may reach 8080 | Those checks run in a warm sandbox's relay container, using its own token as the accepted case |

## Footprint

- Dispatcher: requests 50m CPU and 32 MiB, limit 128 MiB. Image 19 MB.
- One TokenReview per long-poll per sandbox, about every 25 s, and one per tool result.
