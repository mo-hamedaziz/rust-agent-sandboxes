# ADR-0009: Own agent runtime in Rust: loop, dispatcher, sandbox worker

- Status: Accepted
- Date: 2026-11-26
- Supersedes: [ADR-0004](0004-rust-for-own-components.md)

## Context

With a local model ([ADR-0008](0008-free-local-model.md)), nothing on the other side runs the agent loop or hands out work. The project owner wants this written in Rust, with kagent added later as an improvement rather than now. The `cma-sandboxes` chart is a good reference design: one gVisor pod per session from a warm pool, a dispatcher that is the only component holding work, sandbox pods that only make outbound connections and prove their identity with a projected service-account token, and separate trust zones for the loop and the sandboxes.

## Decision

Write three services and a CLI in one Cargo workspace (`rust/`):

| Crate | Runs in | Does |
|---|---|---|
| `agent-loop` | Namespace `agent-control` | Sessions API (create session, send message, stream events over SSE); calls the model through Ollama's chat API with tool definitions; sends tool calls to the dispatcher; keeps the session transcript |
| `dispatcher` | Namespace `agent-sandboxes` | Creates one `SandboxClaim` per session from the warm pool (`kube-rs`); queues tool calls per session; authenticates sandboxes with TokenReview on projected service-account tokens; exposes the tools as an **MCP** endpoint per session |
| `sandbox-worker` | gVisor pods in `agent-sandboxes` | Long-polls the dispatcher for its session's tool calls (outbound only), runs `bash`, `read`, `write`, `edit`, `glob`, `grep` confined to `/workspace`, posts results back |
| `agent-cli` | Laptop | Talks to the sessions API: start a session, send a prompt, print the event stream |

Principles:

- **Mirror the chart's trust model.** Sandboxes accept no inbound connections and hold no credential except their own short-lived pod token; the dispatcher is the only component that maps sandboxes to sessions.
- **MCP at the dispatcher.** The loop calls tools as an MCP client. kagent can later replace the loop by pointing at the same MCP endpoint, with no change to the sandboxes.
- **Libraries:** `tokio`, `axum`, `reqwest`, `serde`, `kube` (kube-rs), `rmcp` (the official Rust MCP SDK), `tracing`. Exact versions recorded in `docs/versions.md` when added.
- Static `aarch64-unknown-linux-musl` binaries in minimal images, pushed to the local registry and deployed by Flux.

## Consequences

- Much more code to own, and most of what Anthropic's product does (queueing, reconnects, session state) becomes our responsibility. The scope is kept to a single replica of each service and in-memory session state.
- The design can be tested piece by piece: worker alone, then dispatcher with the worker, then the loop end to end.
- The agent-sandbox CRDs (`SandboxTemplate`, `SandboxWarmPool`, `SandboxClaim`) installed in step 1 are used directly.

## Alternatives considered

- **kagent as the loop now:** less code, but most of the system would not be Rust; kept for later, consuming the dispatcher's MCP endpoint.
- **Sandbox as an MCP server receiving inbound calls:** simpler, but sandboxes would accept ingress, weakening the outbound-only model the chart uses.
- **Push model (dispatcher calls into sandboxes):** same problem.
