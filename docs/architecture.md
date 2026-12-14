# Architecture

This document describes how the components fit together. The [README](../README.md#how-it-works) has a short summary; this file has the detail. Update it whenever a component, flow or network policy changes. Sections marked **(design)** describe what is planned and not built yet; they become implementation notes as the steps land.

## Overview

An agent has two halves: the **loop** (the model decides what to do next) and the **tools** (commands that actually run). The tools are the dangerous half, because the model writes the commands. This project runs that half in isolation:

- **One gVisor pod per session**, taken from a pre-warmed pool through the upstream [agent-sandbox](https://github.com/kubernetes-sigs/agent-sandbox) CRDs (`SandboxTemplate`, `SandboxWarmPool`, `SandboxClaim`).
- **Sandboxes are outbound-only and reach two things: the dispatcher, and the egress proxy.** No direct internet, no model, no Kubernetes API. The egress proxy lets a session reach the hosts of its **egress profile** only (`none` by default: no network; `packages`, `git`), within the profile's byte cap, and logs every connection ([ADR-0034](decisions/0034-egress-proxy.md), [ADR-0035](decisions/0035-egress-profiles.md)).
- **The model never talks to a sandbox.** The agent loop sends tool calls to the dispatcher, which queues them for the session's sandbox.
- **Tools are exposed over MCP** at the dispatcher, so another agent framework (kagent, later) can drive the same sandboxes.
- **Everything declarative**, reconciled by Flux from a local OCI registry.

It is a proof of concept for learning and demonstration, not a production platform.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="diagrams/svg/overview-dark.svg">
  <img alt="Runtime and trust zones: agent-cli and Ollama on the host, agent-loop and scheduled runs in agent-control (reached through a loopback Gateway), dispatcher (TLS) and the gVisor sandbox pod in agent-sandboxes; the sandbox's egress is a TLS long-poll to the dispatcher and the egress proxy in agent-egress, which reaches allow-listed hosts only; direct internet is blocked." src="diagrams/svg/overview.svg" width="832">
</picture>

## Trust zones

| Zone | Runs | May reach | Reachable from |
|---|---|---|---|
| **Host** | Ollama (one address only: `127.0.0.1` on Colima, the `kind` network's gateway on Linux), `agent-cli`, its UI proxy (`agent-cli ui`, 127.0.0.1) and its stdio MCP server for MCP clients (`agent-cli mcp`) | The Gateway on `127.0.0.1:8443` | Ollama: only pods in `agent-control`, through the Colima gateway ([ADR-0011](decisions/0011-ollama-through-colima-gateway.md)) |
| **`agent-control`** | `agent-loop` (runc, `scratch` image); scheduled runs (`agent-cli` CronJob) | Agent loop: Ollama, the dispatcher's control API (TLS), DNS. Scheduled runs: the agent loop only | Agent loop: scheduled-run pods and the Gateway (TLS passed through), each caller with a token ([ADR-0024](decisions/0024-agent-loop-authentication-and-delegation.md)) |
| **`agent-sandboxes`: dispatcher** | `dispatcher` (runc, `scratch` image), https only | The Kubernetes API server only | Sandbox pods on 8080, `agent-control` and the egress proxy on 8081 (the egress proxy for the pod lookup only) |
| **`agent-sandboxes`: sandboxes** | `relay` (tokens, CA bundle, the egress forwarder on `127.0.0.1:3128`) and `executor` (model-written commands, no token) under gVisor | The dispatcher and the egress proxy only, over TLS (DNS: their names only) | Nothing |
| **`agent-egress`** | `egress-proxy` (runc, `scratch` image), https only ([ADR-0034](decisions/0034-egress-proxy.md)) | The API server (TokenReview), the dispatcher's 8081, DNS, and public addresses on 80/443 | Sandbox pods on 3128 |
| **`cert-manager`** | cert-manager, trust-manager | The Kubernetes API server | The API server (webhooks) |
| **Gateway** | Cilium's Envoy on the worker node's network, port 8443, mapped to the host's `127.0.0.1:8443` | The agent loop, TLS passed through by name ([ADR-0026](decisions/0026-gateway-on-loopback.md)) | This machine only |
| **`agent-users`** | Nothing runs here: one ServiceAccount per person, whose tokens `agent-cli` asks for | — | — |

**Design rules:**
- The component that talks to the model never runs model-written commands.
- The component that runs model-written commands can reach nothing but the dispatcher, and the egress proxy, which decides per session.
- The component that talks to the internet (the egress proxy) holds no token any other component accepts.

## Session lifecycle

1. `agent-cli` (or the web UI) gets a 1-hour token for the person's service account, connects to `https://agents.localhost:8443` through the Gateway, and asks `agent-loop` to create a session. The agent loop checks the token with TokenReview.
2. `agent-loop` asks the dispatcher for a sandbox. The dispatcher creates a `SandboxClaim`; the warm pool hands over a ready gVisor pod and refills.
3. `agent-loop` sends the transcript and tool definitions to the model through Ollama.
4. When the model calls a tool, `agent-loop` sends it to the dispatcher over MCP. The dispatcher queues it for that session's sandbox.
5. The sandbox's `sandbox-worker` long-polls the dispatcher over TLS, authenticated by its projected service-account token, runs the tool in `/workspace`, and posts the result back.
6. The result returns to `agent-loop`, which appends it to the transcript and calls the model again. This repeats until the model answers without a tool call or a turn limit is hit.
7. When the session is closed (idle, or by the dispatcher), the dispatcher deletes the `SandboxClaim`; the pod and an unnamed workspace go away. The session itself is stored ([ADR-0027](decisions/0027-durable-sessions.md)): it stays listed with its history, and a new message continues it on a new sandbox. Deleting it removes it for good.

**Any MCP client** ([ADR-0031](decisions/0031-mcp-for-any-client.md)): configure the client to run `agent-cli mcp` (optionally `--workspace NAME`), for example `{ "mcpServers": { "sandbox": { "command": "agent-cli", "args": ["mcp"] } } }`. Each client run gets its own gVisor sandbox with the six tools, under your identity, and releases it when it exits.

**Named workspaces** ([ADR-0021](decisions/0021-named-workspaces-on-lent-pvcs.md)): with `agent-cli run --workspace NAME` (or `chat --workspace NAME`), `/workspace` is a PVC that outlives the session. The next session with the same name finds its files. **Scheduled runs** ([ADR-0022](decisions/0022-scheduled-runs.md)) use this: a CronJob in `agent-control` runs `agent-cli run --workspace NAME "<prompt>"` against the agent loop (example `workspace-journal`, deployed suspended). The sandbox is cold-started for it instead of taken from the warm pool. One session at a time per workspace (409 otherwise). `agent-cli workspaces` lists them, `agent-cli workspaces delete NAME` deletes one, and the dispatcher deletes those unused for 7 days. `agent-cli workspaces push DIR NAME` and `pull NAME DIR` copy a local folder in and out ([ADR-0036](decisions/0036-workspace-sync.md)).

## Components

| Component | Source | Namespace | Role | Status |
|---|---|---|---|---|
| Colima VM | [abiosoft/colima](https://github.com/abiosoft/colima) | n/a (macOS host) | Linux VM (`vz`, 6 CPU / 12 GiB) that runs Docker, which runs the Kind nodes | Built (step 1) |
| Kind | [kubernetes-sigs/kind](https://github.com/kubernetes-sigs/kind) | n/a | Kubernetes nodes as containers: 1 control plane + 1 worker | Built (step 1) |
| Cilium | [cilium/cilium](https://github.com/cilium/cilium) | `kube-system` | CNI, kube-proxy replacement, NetworkPolicy and `CiliumNetworkPolicy` enforcement | Built (step 1) |
| gVisor (`runsc`) | [google/gvisor](https://github.com/google/gvisor) | node-level | Sandboxed container runtime, exposed as `RuntimeClass gvisor` | Built (step 1) |
| Local OCI registry | `registry:3` container on the `kind` Docker network | n/a | Stores the Flux manifest artifacts and the project's container images | Built (step 1) |
| Flux | [fluxcd/flux2](https://github.com/fluxcd/flux2) | `flux-system` | Reconciles the cluster from OCI artifacts in the local registry | Built (step 1) |
| agent-sandbox controller + extensions | [kubernetes-sigs/agent-sandbox](https://github.com/kubernetes-sigs/agent-sandbox) | `agent-sandbox-system` | `Sandbox`, `SandboxTemplate`, `SandboxClaim`, `SandboxWarmPool` CRDs and controllers | Built (step 1) |
| Ollama + `qwen3.5:9b` | [ollama/ollama](https://github.com/ollama/ollama) | n/a (host: `127.0.0.1:11434` on macOS, the host address on Linux) | Serves the model on the host; reached from `agent-control` as `ollama.agent-control.svc.cluster.local` | Built (step 2) |
| `sandbox-worker` | This repository (Rust), image `ghcr.io/mo-hamedaziz/rust-agent-sandboxes/sandbox-worker` (released) or `localhost:5001/…` (built here) | `agent-sandboxes` | One binary, two containers per gVisor sandbox pod: `relay` (token, talks to the dispatcher) and `executor` (runs the tools) | Built (step 3) |
| Sandbox template and warm pool | agent-sandbox CRDs | `agent-sandboxes` | `SandboxTemplate sandbox`, `SandboxWarmPool sandbox` (2 ready pods) | Built (step 3) |
| `dispatcher` | This repository (Rust), image `ghcr.io/mo-hamedaziz/rust-agent-sandboxes/dispatcher` (released) or `localhost:5001/…` (built here) | `agent-sandboxes` | `SandboxClaim` per session, TokenReview on every request, per-session tool queue, MCP endpoint per session ([ADR-0015](decisions/0015-dispatcher-apis-and-identity.md)) | Built (step 4) |
| `egress-proxy` | This repository (Rust), image `ghcr.io/mo-hamedaziz/rust-agent-sandboxes/egress-proxy` (released) or `localhost:5001/…` (built here) | `agent-egress` | The sandboxes' only way out: per-session check at the dispatcher, the session's egress profile (hosts, byte cap), TLS server name, public addresses only, audit line ([ADR-0034](decisions/0034-egress-proxy.md), [ADR-0035](decisions/0035-egress-profiles.md)) | Built (steps 11, 12) |
| Egress profiles | ConfigMap `egress-profiles` (JSON), mounted in the dispatcher | `agent-sandboxes` | `none`, `packages`, `git`: hosts and byte cap per profile, chosen when a session is created ([ADR-0035](decisions/0035-egress-profiles.md)) | Built (step 12) |
| cert-manager, trust-manager | jetstack Helm charts v1.21.3, v0.26.0 (Flux HelmReleases) | `cert-manager` | In-cluster CA, the dispatcher's certificate, the CA bundle in `agent-control` and `agent-sandboxes` ([ADR-0023](decisions/0023-tls-to-the-dispatcher.md)) | Built (step 7c) |
| `agent-loop` | This repository (Rust), image `ghcr.io/mo-hamedaziz/rust-agent-sandboxes/agent-loop` (released) or `localhost:5001/…` (built here) | `agent-control` | Sessions API with SSE events, transcript, model calls with the MCP tools, turn limit ([ADR-0017](decisions/0017-agent-loop-design.md)) | Built (step 5) |
| Scheduled runs | This repository: `agent-cli` image `ghcr.io/mo-hamedaziz/rust-agent-sandboxes/agent-cli` (released) or `localhost:5001/…` (built here) in a CronJob | `agent-control` | Send a prompt to the agent loop on a schedule, on a named workspace ([ADR-0022](decisions/0022-scheduled-runs.md)) | Built (step 7b) |
| `agent-cli` | This repository (Rust) | Host | Client for the sessions API through the Gateway (`https://agents.localhost:8443`); `agent-cli ui` is the browser's local proxy | Built (step 5, 8) |
| Gateway | Cilium Gateway API (v1.6.3 CRDs), Envoy in host-network mode | Worker node, `127.0.0.1:8443` on the host | TLS passthrough to the agent loop by name ([ADR-0026](decisions/0026-gateway-on-loopback.md)) | Built (step 8f) |
| Session store | SQLite (rusqlite, bundled) on PVC `agent-loop-sessions` | `agent-control` | Durable sessions ([ADR-0027](decisions/0027-durable-sessions.md)) | Built (step 8c) |

## Runtime design

All built: the sandbox side (step 3), the dispatcher (step 4), the agent loop and CLI (step 5).

### The agent loop

- One agent session = one dispatcher session = one gVisor sandbox.
- A user message starts a turn:
  1. Send the transcript plus the MCP tools (in the OpenAI function format) to the model: Ollama's `/api/chat` with thinking off, or with `MODEL_API=openai` an OpenAI-style `/chat/completions` ([ADR-0039](decisions/0039-openai-compatible-model-api.md)). The transcript has one form; the `openai` dialect converts it on each call (string arguments, call ids).
  2. Run each requested tool through the dispatcher's MCP endpoint, on a new connection per round so the rotating token is re-read.
  3. Add each result as a `tool` message, capped at 8000 characters for the model.
  4. Repeat until the model answers without tool calls, or `MAX_TOOL_ROUNDS` (12) is reached.
- Every step is an event (`session`, `user`, `tool_use`, `tool_result`, `assistant`, `status`, `error`) in a per-session log. `GET …/events?after=N` replays the log and then streams new events as SSE.
- Details: [ADR-0017](decisions/0017-agent-loop-design.md), [step 5](steps/05-agent-loop.md).

### Why this shape

The design follows the trust model of Anthropic's `cma-sandboxes` chart (see [Reference](#reference-the-cma-sandboxes-chart) below), with Anthropic's hosted half replaced by local services:

| `cma-sandboxes` + Anthropic | This project |
|---|---|
| Agent loop and model at Anthropic | `agent-loop` in `agent-control` + Ollama on the host |
| Environment work queue at Anthropic | Per-session queue inside `dispatcher` |
| `cma-dispatcher` polls the queue with the environment key | `dispatcher` receives tool calls from `agent-loop` over MCP |
| Sandbox `fetch` container gets the work item with a projected token | `relay` container long-polls the dispatcher with a projected token |
| Sandbox `worker` container runs the tools and sends results to `api.anthropic.com` | `executor` container runs the tools; `relay` posts results to the dispatcher |
| Sandbox egress: `api.anthropic.com` (after our patch) | Sandbox egress: the dispatcher only |

### Tool-call path

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="diagrams/svg/tool-call-dark.svg">
  <img alt="Sequence of one tool call: CLI creates a session, the loop asks Ollama, sends the tool call to the dispatcher over MCP, the sandbox relay picks it up on its long-poll, runs it and posts the result back." src="diagrams/svg/tool-call.svg" width="960">
</picture>

### Sandbox identity

- Each sandbox pod gets a projected service-account token with audience `agent-dispatcher` and a 600 s lifetime, mounted only into the `relay` container. The default token mount is off. Built in step 3: `task sandbox:verify` checks the audience, the pod binding and that the executor has no token.
- The dispatcher validates the token with the TokenReview API, reads the pod name from the token's claims, and maps that pod to the session whose `SandboxClaim` it is bound to. A sandbox can only ever receive its own session's tool calls.
- The dispatcher needs the `system:auth-delegator` ClusterRole for TokenReview, and RBAC on `sandboxclaims` (get, list, create, delete) in its namespace. It needs nothing else: the claim's status names the pod. Built in step 4.
- Authorization is by service account, per API ([ADR-0015](decisions/0015-dispatcher-apis-and-identity.md)):

| API | Port | Accepted identity | Network |
|---|---|---|---|
| Sandbox API (`/v1/sandbox/next`, `/v1/sandbox/results`) | 8080 | `system:serviceaccount:agent-sandboxes:sandbox`, token bound to a pod; the pod selects the session | Sandbox pods only |
| Control API (`/v1/sessions…`) and MCP (`/v1/sessions/{id}/mcp`) | 8081 | `CONTROL_CLIENTS`, today `system:serviceaccount:agent-control:agent-loop`; sessions belong to their creator | `agent-control` only |

A missing token, or one for another audience, gets 401. A valid token of the wrong account gets 403.

### Sandbox pod (built in step 3, [ADR-0012](decisions/0012-sandbox-pod-relay-executor-split.md))

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="diagrams/svg/sandbox-pod-dark.svg">
  <img alt="Sandbox pod: the relay (holds the pod token and the CA bundle) long-polls the dispatcher over https and calls the executor (uid 1001, no token) on 127.0.0.1:7070; the executor mounts /workspace, an emptyDir or a named workspace's PVC." src="diagrams/svg/sandbox-pod.svg" width="960">
</picture>

- One image and one binary: `sandbox-worker relay` and `sandbox-worker executor`. `tini` is PID 1 in both containers.
- The relay ↔ executor link is the pod's loopback, not a Unix socket. Under gVisor, a socket on a shared `emptyDir` is invisible to the other container unless runsc mount hints are enabled.
- Wire types, the API paths and the tool JSON schemas live in the `sandbox-protocol` crate. The dispatcher and the agent loop will use the same crate. Tool behavior and the protocol are described in [step 3](steps/03-sandboxes.md#tools).

### Sandbox pod hardening

Carried over from the chart: `runtimeClassName: gvisor`, `automountServiceAccountToken: false`, non-root user, read-only root filesystem, all capabilities dropped, `RuntimeDefault` seccomp, Pod Security Standard `restricted` on the namespace, `/workspace` as the only writable working area, `/tmp` as a size-limited `emptyDir`. Added here: the token in a separate container from the tools, `enableServiceLinks: false`, `dnsConfig ndots:1`, and a `SandboxTemplate` that forbids claims from injecting env vars or volumes.

Process limits ([ADR-0020](decisions/0020-process-limits.md), measured in [step 6b](steps/06b-process-limits.md)):
- every command runs with `RLIMIT_NPROC` 256 (gVisor enforces it), so a fork bomb fails inside the command instead of OOM-killing gVisor's kernel;
- after each command, the executor kills every other process of uid 1001;
- the kubelet caps every pod at 2048 host PIDs. Under gVisor, a guest process costs about 2 host PIDs and 1 MiB.

### Named workspaces ([ADR-0021](decisions/0021-named-workspaces-on-lent-pvcs.md), [step 7a](steps/07a-workspaces.md))

A session created with `{"workspace": "<name>"}` gets `/workspace` on a PVC that outlives it:
- The dispatcher creates PVC `workspace-ws-<name>` on first use (1Gi, `standard` local-path), labelled with the workspace name and annotated with its owner (the control client) and its last use.
- The session's claim is `ws-<name>` and carries a `workspace` volume claim template, so the controller mounts that PVC in place of the template's emptyDir (`volumeClaimTemplatesPolicy: Allowed`). It cold-starts a pod named `ws-<name>`; the warm pool is not used.
- **Lend and take back:** the controller reuses an existing PVC only by adopting it (label `agents.x-k8s.io/adoptable=true`), which makes the Sandbox its owner. The dispatcher sets the label before the claim. When the session ends, it removes the owner reference and the label, then deletes the claim, so garbage collection leaves the volume alone. At startup it takes back every workspace before deleting orphaned claims.
- One session per workspace (409 otherwise). A workspace belongs to the client that created it.
- Retention: the reaper deletes free workspaces last used more than `WORKSPACE_RETENTION_SECS` (7 days) ago.
- API: `GET /v1/workspaces`, `DELETE /v1/workspaces/{name}` on the dispatcher's control API and on the agent loop; `agent-cli workspaces [list|delete NAME]`.

### Workspace sync ([ADR-0036](decisions/0036-workspace-sync.md), [step 13](steps/13-workspace-sync.md))

A local folder goes into a named workspace, and back out, as a gzip-compressed tar:
- **Path:** `agent-cli workspaces push DIR NAME` packs the folder and sends `PUT /v1/workspaces/{name}/files` to the agent loop, which passes it to the dispatcher acting for the person. The dispatcher starts a session on the workspace (no network), queues one internal tool call, `workspace_unpack` with the archive base64-encoded, and ends the session. A pull is the same with `GET` and `workspace_pack`; `agent-cli` unpacks the result into the local folder. `agent-cli mcp --workspace NAME --sync DIR` pushes before it serves.
- **Rules,** the same code on both sides (module `archive` in `sandbox-protocol`): regular files and directories only (links and special files are skipped and listed); relative paths that do not climb; nothing written through a link already in the destination; modes 0644 or 0755; caps of 8 MiB compressed, 128 MiB of files and 10,000 entries, checked over the whole archive before anything is written.
- **Ownership:** the dispatcher's workspace rules: another person's workspace is 404 (pull) or 403 (push); a busy one is 409; a push creates the workspace.
- **Internal tools:** sent only by the dispatcher; models and MCP clients are not offered them, and a call by name is refused.
- **Memory:** one transfer at a time in the dispatcher. An 8 MiB archive is about 11 MiB in base64; the relay (64 MiB), the dispatcher and the agent loop (128 MiB each) stay within their limits.

### Scheduled runs ([ADR-0022](decisions/0022-scheduled-runs.md), [step 7b](steps/07b-scheduled-runs.md))

A CronJob in `agent-control` runs the `agent-cli` image: `agent-cli --url http://agent-loop.agent-control.svc.cluster.local:8080 run --workspace <name> "<prompt>"`. Each run is one session on a named workspace, so runs build on each other's files.
- The pods run as service account `scheduled-run`, with no token and no role binding. They are told apart by the label `app.kubernetes.io/name: scheduled-run`, which is what the agent loop's only in-cluster ingress rule admits.
- `concurrencyPolicy: Forbid`, `backoffLimit: 0` (the next schedule is the retry), `activeDeadlineSeconds: 900`. A run that finds its workspace busy fails with the dispatcher's 409.
- The example `workspace-journal` is deployed suspended, because the model runs on the host, which may be off at the scheduled time.

### Access: who may use the agent loop ([ADR-0024](decisions/0024-agent-loop-authentication-and-delegation.md), [step 8](steps/08-access.md))

- **Tokens:** every API and UI request carries a token for audience `agent-loop`, checked with TokenReview against `AGENT_CLIENTS`:
  - people are ServiceAccounts in `agent-users`, and `agent-cli` asks for their 1-hour token with `kubectl create token`;
  - scheduled runs mount a projected token.
- **Ownership:** a person reaches only their own sessions and workspaces (others are 404). The agent loop passes the person to the dispatcher in `x-on-behalf-of`, which the dispatcher accepts only from `DELEGATING_CLIENTS`; sandbox sessions and workspaces are recorded as the person's.
- **The path in:** `agent-cli` → `https://agents.localhost:8443` (Kind maps the worker's port 8443 to the host's loopback) → Cilium Envoy, which routes by SNI without terminating TLS ([ADR-0026](decisions/0026-gateway-on-loopback.md)) → the agent loop, which holds the certificate.

### Durable sessions ([ADR-0027](decisions/0027-durable-sessions.md))

- **Store:** every session, its events (with timestamps) and its model transcript in SQLite on the agent loop's PVC, written in order by one writer thread.
- **Closing and continuing:** a session outlives its sandbox. Closed (idle, sandbox gone, or a restart), it stays listed; the next message gets a new sandbox, on the same named workspace if it has one, and a new `session` event.
- **Model context:** the system prompt plus as many recent messages as fit `HISTORY_BUDGET_CHARS`, cut at a user message.
- **Retention:** 30 days unused.

### Web UI ([ADR-0028](decisions/0028-web-ui.md))

- **Pages:** `/ui` on the agent loop, rendered in Rust (maud): sessions (live and past) with their event streams, starting a session and sending messages, workspaces, scheduled runs (read-only, Role on `cronjobs` and `jobs`).
- **Live updates:** server-sent HTML fragments, appended by one static script.
- **Hardening:**
  - same authentication as the API;
  - CSP `default-src 'self'`, no inline code;
  - cross-site form posts refused.
- **`agent-cli ui`:** a proxy on 127.0.0.1 that adds the person's token. The browser gets in only with the link's secret key, which becomes a SameSite=Strict cookie, and holds no credential.

### MCP for any client ([ADR-0031](decisions/0031-mcp-for-any-client.md), [step 9](steps/09-interoperability.md))

- **Dispatcher `/v1/mcp`:**
  - `initialize` without `Mcp-Session-Id` creates a sandbox session (optionally on `?workspace=`), whose id becomes the MCP session id;
  - requests with the id go to that sandbox's handler, for its owner only (404 otherwise);
  - `DELETE` releases the sandbox; `GET` is 405.
- **Agent loop `/v1/mcp`:** the authenticated front door. It relays a person's MCP traffic to the dispatcher acting for them, streaming answers back.
- **`agent-cli mcp`:** a stdio MCP server for any MCP host. It relays to `https://agents.localhost:8443/v1/mcp` with the person's token and the in-cluster CA, and sends `DELETE` on exit.

### Egress proxy and profiles ([ADR-0034](decisions/0034-egress-proxy.md), [ADR-0035](decisions/0035-egress-profiles.md), steps [11](steps/11-egress-proxy.md) and [12](steps/12-egress-profiles.md))

- **Path:** command (`http(s)_proxy=http://127.0.0.1:3128`, set by the executor) → the relay's forwarder, which replaces any `Proxy-Authorization` with the pod's token for the audience `agent-egress` → TLS → `egress-proxy.agent-egress.svc.cluster.local:3128` → the host.
- **Per connection, the proxy:**
  - checks the token (TokenReview: the `sandbox` account, bound to a pod);
  - asks the dispatcher for the pod's session (`GET /v1/egress/pods/{pod}?uid=`, its own identity, allowed for this route only), which returns the session's egress profile with its hosts and byte cap;
  - checks the host: a name on the profile's list, CONNECT to 443 or HTTP to 80, public addresses only;
  - checks the session's byte cap (the profile's);
  - for CONNECT, requires a ClientHello whose server name is the host; plain HTTP is forwarded as one request with `Connection: close`;
  - writes an audit line (pod, session, owner, profile, method, host, port, bytes, verdict, reason).
- **Egress profiles** ([ADR-0035](decisions/0035-egress-profiles.md), [step 12](steps/12-egress-profiles.md)): ConfigMap `egress-profiles` in `agent-sandboxes`, mounted in the dispatcher, which reads it on every use:
  - `none` (no hosts; always there, the default), `packages` (PyPI, npm, crates.io, Go modules; 1 GiB), `git` (`github.com`, `gitlab.com`; 512 MiB);
  - chosen by name when a session is created: `agent-cli run|chat|mcp --egress`, `egress` in `POST /v1/sessions`, `?egress=` or `x-sandbox-egress` on MCP `initialize`, the web UI's "Network" select. Unknown names get 400 before a sandbox is claimed; `GET /v1/egress-profiles` (agent loop) lists them;
  - the session keeps the name (the agent loop stores it, and keeps it when the session continues on a new sandbox); the hosts and cap are looked up per connection, so a ConfigMap change reaches running sessions within about a minute;
  - the model is told the profile and its hosts in its instructions.
- **Tools in the sandbox image** for those profiles: `git`, `python3` with `pip` (in a venv under `/workspace`), `nodejs`, `npm`.
- **Refusals:** 407 without a valid token, 403 with the reason in the body (or a closed tunnel once CONNECT was accepted), 502 when the host cannot be reached.

### Without a model ([ADR-0033](decisions/0033-model-optional.md), [step 10](steps/10-model-optional.md))

- `task up MODEL=none` runs the agent loop with no model client. It still authenticates callers and serves `/v1/mcp`, the web UI and the session and workspace lists.
- Creating a session or sending a message returns `503` "no model configured" at once, before a sandbox is claimed and before the session is looked up. Scheduled runs get the same answer.
- The web UI shows a notice in place of its prompt forms.
- Ollama's Service and the egress rule to it stay in place, unused, so both modes apply the same manifests apart from one value.

### MCP at the dispatcher

The dispatcher exposes the sandbox tools (`bash`, `read`, `write`, `edit`, `glob`, `grep`) as an MCP server at `/v1/sessions/{id}/mcp`, one endpoint per session (built in step 4).

- rmcp Streamable HTTP, stateless, JSON responses.
- It speaks the `2026-07-28` protocol and the older `initialize` handshake; both are tested.
- Wrong tool arguments come back as a tool error the model can correct.
- `agent-loop` is an MCP client, using the `dispatcher::client` module. Step 9 adds a fixed MCP endpoint (one sandbox per MCP session) and `agent-cli mcp`, so any MCP client can drive the same sandboxes, kagent included ([ADR-0030](decisions/0030-interoperability-over-kagent.md)).

Session lifecycle in the dispatcher:
1. `POST /v1/sessions` creates `SandboxClaim session-<id>` against the warm pool and waits for `status.sandbox.name` and `Ready` (about 260 ms with a warm pool).
2. Tool calls queue per session. The relay of the bound pod picks them up; an idle relay already long-polling is woken when its pod gets a session.
3. Results are accepted only from that pod, and only once.
4. `DELETE` removes the claim; the controller deletes the sandbox and the pool refills.
5. At startup, the dispatcher deletes claims left by a previous process.

Session lifecycle ([ADR-0018](decisions/0018-session-lifecycle.md), step 6):

| Layer | Ends a session | Defaults |
|---|---|---|
| Agent loop | No turn for `IDLE_TIMEOUT_SECS`. At startup, dispatcher sessions left by a previous process. Each ending is a `closed` event with a reason. | 15 min |
| Dispatcher | No tool call (none in flight) for `IDLE_TIMEOUT_SECS`; age `MAX_LIFETIME_SECS`; claim gone or not ready on 2 checks; a different pod UID under the session's pod name (pod recreated, workspace gone) | 30 min, 2 h, every 30 s |
| Controller | Claim `lifecycle.shutdownTime` passed (`Delete`) | Lifetime + 10 min |

## Network policy model

NetworkPolicies are additive: a pod is allowed whatever the union of all matching policies allows. A narrower policy cannot remove an allow granted by a broader one, so the only way to narrow egress is to make sure no broad policy exists.

### Built

| Scope | Policy | Effect | Step |
|---|---|---|---|
| `sandbox-verify` | `egress-dns-only` (NetworkPolicy) | All pods: no ingress, egress to kube-dns on 53 only | 1 |
| `agent-control` | `default-deny` (NetworkPolicy) | No ingress, no egress, unless another policy allows it. Added in step 5: until then the namespace had no ingress default-deny (see below) | 5 |
| `agent-control` | `agent-control-egress` (CiliumNetworkPolicy) | Egress to `192.168.5.2:11434/TCP` (Ollama) and kube-dns | 2 |
| Cluster-wide, every pod outside `agent-control` | `deny-host-loopback` (CiliumClusterwideNetworkPolicy) | `egressDeny` to `192.168.5.2/32`, the Colima gateway to the host's loopback, on every port except 53. Adds no default deny. | 2 |
| `agent-sandboxes`, every pod | `default-deny` (NetworkPolicy) | No ingress, no egress, unless another policy allows it | 3 |
| `agent-sandboxes`, sandbox pods | `sandbox-egress` (CiliumNetworkPolicy) | DNS for `dispatcher.agent-sandboxes.svc.cluster.local` only (L7 DNS rule; other names get REFUSED); TCP 8080 to pods labelled `app.kubernetes.io/name: dispatcher` | 3 |
| `agent-sandboxes`, dispatcher | `dispatcher` (CiliumNetworkPolicy) | Ingress: 8080 from sandbox pods, 8081 from `agent-control`. Egress: the API server (`kube-apiserver` entity, 6443) only, no DNS | 4 |
| `agent-control` | `agent-control-egress` (extended) | Also allows TCP 8081 to the dispatcher | 4 |
| `agent-control` | `agent-control-egress` (narrowed) | Now selects every pod **except** scheduled runs (`app.kubernetes.io/name NotIn [scheduled-run]`) | 7b |
| `agent-control`, scheduled-run pods | `scheduled-runs` (CiliumNetworkPolicy) | Egress: TCP 8080 to the agent loop, and kube-dns. Nothing else, not Ollama, not the dispatcher | 7b |
| `agent-control`, agent loop | `agent-loop-ingress` (CiliumNetworkPolicy) | Ingress: TCP 8080 from scheduled-run pods only. Other pods are also blocked on their own egress side | 7b |
| `agent-control`, agent loop | `agent-loop-ingress` (extended) | Also from Cilium's reserved `ingress` identity: the Gateway's Envoy | 8f |
| `agent-control`, agent loop | `agent-loop-apiserver` (CiliumNetworkPolicy) | Egress: the API server (6443), for TokenReview | 8a |
| `agent-sandboxes`, sandbox pods | `sandbox-egress` (extended) | Also DNS for `egress-proxy.agent-egress.svc.cluster.local`, and TCP 3128 to the egress proxy | 11 |
| `agent-sandboxes`, dispatcher | `dispatcher` (extended) | Ingress 8081 also from the egress proxy | 11 |
| `agent-egress`, every pod | `default-deny` (NetworkPolicy) | No ingress, no egress, unless another policy allows it | 11 |
| `agent-egress`, egress proxy | `egress-proxy` (CiliumNetworkPolicy) | Ingress: 3128 from sandbox pods. Egress: the API server (6443), the dispatcher's 8081, DNS for any name, and `0.0.0.0/0` except private, shared, loopback, link-local and multicast ranges, on 80 and 443 only | 11 |

Every caller of the agent loop also needs a token (step 8a): the network rules decide who can connect, the token decides who gets in. Other in-cluster pods are refused by both (verified by `task agent:verify` and `task access:verify`).

### `enableDefaultDeny` does not create default-deny for a direction without rules

Cilium puts an endpoint into default-deny for a direction only when a policy selecting it has rules for that direction. `enableDefaultDeny` can turn that off (`false`, as in the loopback guard), but `true` on a policy with egress rules only does not add ingress default-deny. Step 2 relied on that, and `agent-control` was open for ingress until step 5's check caught it, before anything was exposed. Namespace default-deny is therefore always a plain `NetworkPolicy` with both policy types.

### Seeing the policy work: Hubble

Hubble relay and UI are enabled (step 6). `task hubble:observe` streams flows for the agent namespaces; `task hubble:ui` draws the service map.

`task ops:verify` reads back the flows of the egress negative control and finds:
- `POLICY_DENIED` drops to the internet;
- L7 DNS requests for `example.com` marked `DROPPED`;
- `FORWARDED` flows to the same destination during the control's open window.

### Quota

`agent-sandboxes` has a `ResourceQuota` (pods 8, requests 2 CPU / 2 GiB, limits 10 CPU / 5 GiB, 6 SandboxClaims, 4 PVCs / 4 GiB requested storage for named workspaces) and a `LimitRange` (container defaults, maximum 2 CPU / 1 GiB). It is sized for 2 warm and 4 claimed sandboxes, the dispatcher and one spare.

### In-cluster encryption ([ADR-0023](decisions/0023-tls-to-the-dispatcher.md), [step 7c](steps/07c-encryption.md))

Both dispatcher APIs are **https only**:
- **CA:** cert-manager runs the in-cluster CA (`rust-agent-sandboxes in-cluster CA`, ClusterIssuer `in-cluster-ca`). It issues `dispatcher-tls` for `dispatcher.agent-sandboxes.svc[.cluster.local]`: 30 days, renewed 10 days early, new key each time.
- **Bundle:** trust-manager publishes the CA certificate as ConfigMap `in-cluster-ca` to `agent-control` and `agent-sandboxes`.
- **Server:** rustls (`ring`, TLS 1.2/1.3, ALPN `http/1.1`). The certificate files are checked every 30 s, so a renewal needs no restart.
- **Clients** (relay, agent loop, probe) trust that bundle only, never system roots, and check the name. The bundle is mounted in the relay container, not the executor.

Since step 8b the agent loop is https only too (`agent-loop-tls`, also for `agents.localhost`, [ADR-0025](decisions/0025-tls-on-the-agent-loop.md)); scheduled runs and `agent-cli` trust only the in-cluster CA, and the Gateway passes TLS through. Still plain HTTP, carrying no token: agent loop → Ollama (host). Cilium's WireGuard would encrypt nothing on one node, which is why this is TLS in the application ([ADR-0019](decisions/0019-no-in-cluster-encryption-yet.md), superseded).

### gVisor and Cilium socket load-balancing

With kube-proxy replacement, Cilium rewrites ClusterIP connections in the host kernel's `connect()` hook. gVisor has its own user-space network stack and never calls that hook, so pods under gVisor cannot reach ClusterIP services (DNS at `10.96.0.10` times out). Setting `socketLB.hostNamespaceOnly=true` limits socket-LB to the host namespace and lets pod traffic go through the regular datapath. Cilium's DNS proxy redirect does not depend on that hook, so L7 DNS and FQDN policies still work under gVisor. Verified in step 1: the probe's DNS lookup succeeds under gVisor.

### Reaching Ollama on the host ([ADR-0011](decisions/0011-ollama-through-colima-gateway.md), [ADR-0038](decisions/0038-linux-and-published-images.md))

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="diagrams/svg/ollama-path-dark.svg">
  <img alt="Path to Ollama: agent-loop to Service ollama to the Colima gateway 192.168.5.2 to Ollama on the host's 127.0.0.1:11434; other pods blocked at the cluster boundary." src="diagrams/svg/ollama-path.svg" width="960">
</picture>

- **The host address is a setting,** `HOST_ADDRESS` in `cluster-settings`, worked out by `scripts/host-address.sh` and substituted into the Ollama EndpointSlice, `agent-control-egress` and `deny-host-loopback`. The diagram shows Colima's value.
- **On Colima** it is the user-mode gateway `192.168.5.2`, which forwards to the host's loopback, so Ollama never listens on a network interface. Without the guard, every pod could reach every loopback service on the host.
- **On Linux** it is the `kind` network's gateway, the host's own address on that bridge; Ollama listens there (`OLLAMA_HOST`) and nowhere else.
- Cilium translates the Service to the host address before evaluating policy, so the policies name that IP.
- Port 53 on the host address is not the host, on either kind of host. kind sets it as every node's resolver, and node iptables redirect it to Docker's embedded DNS (`127.0.0.11`), which resolves container names like `kind-registry`. CoreDNS forwards there, so the guard leaves port 53 open.
- Ollama's DNS-rebinding protection returns 403 for `Host` headers ending in `.svc`. Clients use the full `.svc.cluster.local` name, which Ollama accepts.

### Why an L7 DNS rule is needed for FQDN policies

Cilium's `toFQDNs` does not resolve names itself. It learns which IPs belong to a name by watching DNS answers through its DNS proxy. A plain port-53 allow lets the lookup succeed, but the proxy never sees it, so the following TCP connection is dropped. A DNS egress rule used with `toFQDNs` must carry `rules: dns`.

## Reconciliation

Flux reconciles every manifest in this repository except the bootstrap layer that Flux itself depends on.

| Layer | Managed by | Contents |
|---|---|---|
| Bootstrap | `task` (imperative, once) | Colima (macOS) or the host's Docker (Linux), Kind cluster, Cilium, gVisor binaries on the nodes, local registry and pull-through caches (quay.io, ghcr.io), Flux controllers |
| Platform | Flux | `RuntimeClass gvisor`, agent-sandbox controller, verify namespace and policy |
| Apps | Flux (from step 2) | `agent-control`: namespace, `default-deny` and `agent-control-egress` policies, Ollama Service + EndpointSlice, `agent-loop` ServiceAccount, Deployment and Service. `agent-sandboxes`: namespace, `default-deny`, `sandbox-egress` and `dispatcher` policies, sandbox ServiceAccount, `SandboxTemplate`, `SandboxWarmPool`, dispatcher ServiceAccount, RBAC, Deployment and Service, `ResourceQuota` and `LimitRange`. Cluster-wide: `deny-host-loopback`. Image digests pinned in `kustomization.yaml` |

### Artifact flow

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="diagrams/svg/artifact-flow-dark.svg">
  <img alt="Artifact flow: kubernetes/ pushed as OCI artifacts and rust/ built into images in the local registry; Flux pulls artifacts and applies the platform layer, then the apps layer." src="diagrams/svg/artifact-flow.svg" width="960">
</picture>

- Images are pinned by digest in `kubernetes/apps/kustomization.yaml` and committed with the code ([ADR-0013](decisions/0013-images-built-in-colima-pinned-by-digest.md)). A release pins the images `publish-images.yml` published to `ghcr.io/mo-hamedaziz/rust-agent-sandboxes/<name>` for amd64 and arm64 (`task images:pin-published`); nodes pull them through the `kind-ghcr-cache` pull-through cache, and `task up` builds nothing. During development `task image:NAME` builds one here and pins it in the local registry ([ADR-0038](decisions/0038-linux-and-published-images.md)). The diagram shows the local path. A kustomize `configurations` entry makes the image transformer rewrite `SandboxTemplate` containers.

- Artifacts are tagged with the short commit SHA (`-dirty` when the folder has uncommitted changes) and re-tagged `latest`; the source URL and revision are stored in the artifact metadata.
- Pods resolve `kind-registry` through CoreDNS, which forwards to Docker's embedded DNS on the `kind` network.
- Each node's containerd maps `localhost:5001/...` image references to `http://kind-registry:5000` through `/etc/containerd/certs.d/localhost:5001/hosts.toml`, so images pushed from the host can be used by pods unchanged.
- **Cluster settings:** `task flux:bootstrap` writes ConfigMap `flux-system/cluster-settings` (`MODEL`, and `HOST_ADDRESS` from `scripts/host-address.sh`) before applying the Flux objects. The `apps` Kustomization substitutes it into the manifests (`postBuild.substituteFrom`, `${MODEL:=qwen3.5:9b}` in the agent loop's Deployment). The ConfigMap is required: without it the reconcile stops with an error rather than deploy the unsubstituted text. Changing it is `task flux:bootstrap MODEL=…`. A literal `${…}` in an app manifest must be written `$${…}` ([ADR-0033](decisions/0033-model-optional.md)).
- Drift is corrected on the next reconcile (every 10 minutes, or immediately with `flux reconcile kustomization platform`). Verified in step 1 by deleting the `gvisor` RuntimeClass.

## Reference: the `cma-sandboxes` chart

Kept from the original plan (rendered `cma-sandboxes` 0.1.0, read in step 0) because the runtime design copies its trust model.

| Container | User | Holds | Does |
|---|---|---|---|
| `fetch` | 1000 | Projected service-account token (audience `cma-dispatcher`, 600 s), dispatcher CA | Proves the pod's identity to the dispatcher (validated through TokenReview), collects the work item once, writes it to an in-memory `/run/cma` (1 MiB) |
| `worker` | 1001 | Nothing the dispatcher accepts | Reads the work item and runs the session's tools in `/workspace` (1 GiB PVC) |

- `SandboxTemplate` settings: `envVarsInjectionPolicy: Disallowed`, `volumeClaimTemplatesPolicy: Disallowed`, `networkPolicyManagement: Unmanaged` (the controller's managed policy leaves `100.64.0.0/10` open).
- The dispatcher runs as one replica with the `Recreate` strategy so two dispatchers never poll the same queue. Its RBAC covers `sandboxclaims`, `sandboxwarmpools` (get), `sandboxes` and `pods`; it reads no Secrets through the API; it has `system:auth-delegator` for TokenReview.
- Chart policies: sandbox baseline (DNS egress, ingress only from the dispatcher), sandbox to dispatcher on 8443, dispatcher ingress from sandboxes only, and `cma-sandbox-internet` (all public IPv4 except private, CGNAT, link-local and cloud metadata ranges).
