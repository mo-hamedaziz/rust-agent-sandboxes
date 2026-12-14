# How it differs from Claude Managed Agents

Claude Managed Agents with self-hosted sandboxes (Anthropic's `cma-sandboxes` chart) is the baseline. Each change has a decision record in [`docs/decisions/`](decisions/).

| Area | Claude Managed Agents | This project | Status |
|---|---|---|---|
| Model | Claude Haiku 5.5 through Claude Managed Agents (paid) | Free local model, **`qwen3.5:9b` on Ollama** on the host, reachable only from `agent-control` ([ADR-0008](decisions/0008-free-local-model.md), [ADR-0011](decisions/0011-ollama-through-colima-gateway.md)) | Done (step 2) |
| Agent loop, work queue, dispatcher, sandbox worker | Anthropic's (hosted loop; closed `cma-dispatcher` and `cma-sandbox` images) | Our own **Rust** services ([ADR-0009](decisions/0009-own-agent-runtime-in-rust.md)) | Done (steps 3–5) |
| Tool interface | Anthropic's internal protocol | **MCP** at the dispatcher, one endpoint per session, `2026-07-28` and legacy clients ([ADR-0015](decisions/0015-dispatcher-apis-and-identity.md)) | Done (step 4) |
| Work queue | Anthropic's environment queue, polled with an environment key | Per-session queue in the dispatcher; sandboxes authenticate with pod-bound service-account tokens, checked by TokenReview | Done (step 4) |
| Sandbox egress | Off GKE, the chart's only mode allows all public IPv4 ([ADR-0006](decisions/0006-egress-lockdown.md)) | **Dispatcher only**, no internet at all, and DNS answers only the dispatcher's name ([ADR-0010](decisions/0010-sandbox-egress-dispatcher-only.md)) | Done (step 3) |
| Sandbox pod | `fetch` + `worker` containers (closed images) | `relay` + `executor` containers from one Rust binary; the token never reaches the container that runs commands ([ADR-0012](decisions/0012-sandbox-pod-relay-executor-split.md)) | Done (step 3) |
| Session cleanup | Anthropic's | Idle timeouts in the loop (15 min) and the dispatcher (30 min), a 2 h maximum lifetime, claim expiry in the controller, and sessions bound to their pod's UID ([ADR-0018](decisions/0018-session-lifecycle.md)) | Done (step 6) |
| Cost | A fraction of a cent per session | **$0** | — |
| Data boundary | Tool inputs and outputs go to Anthropic | Nothing leaves the machine | — |

The sandbox trust model (outbound-only sandboxes, projected-token identity, warm pool) follows the design of Anthropic's `cma-sandboxes` chart, read from its rendered manifests; none of Anthropic's code or images are used.
