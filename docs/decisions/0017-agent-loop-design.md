# ADR-0017: Agent loop: a sessions API with event stream, tools taken from MCP, reached by port-forward only

- Status: Accepted
- Date: 2026-11-27

## Context

The agent loop is the last missing piece of the runtime ([ADR-0009](0009-own-agent-runtime-in-rust.md)). It sits in `agent-control`, the only zone that may talk to the model ([ADR-0011](0011-ollama-through-colima-gateway.md)). It reaches the sandboxes only through the dispatcher's control API ([ADR-0015](0015-dispatcher-apis-and-identity.md)).

A user on the host needs to start sessions, send prompts, and watch the agent work.

## Decision

**API** (types in the `agent-protocol` crate):
- `POST /v1/sessions`, `GET /v1/sessions`, `DELETE /v1/sessions/{id}`.
- `POST /v1/sessions/{id}/messages` starts a turn and returns 202, or 409 while a turn is running.
- `GET /v1/sessions/{id}/events?after=<seq>` streams numbered events as server-sent events: `session`, `user`, `tool_use`, `tool_result`, `assistant`, `status` (running/idle), `error`. The session's history comes first, then live events, so a client can attach late or reconnect without gaps.

**One agent session = one dispatcher session = one gVisor sandbox.** Deleting the agent session releases the sandbox.

**The turn:**
- The transcript (system prompt, user, assistant and `tool` messages) goes to Ollama's `/api/chat`, with thinking off.
- The tool definitions come from the dispatcher's MCP `tools/list`, converted to Ollama's function format. The loop has no built-in knowledge of the tools.
- Each tool call goes to the dispatcher over MCP, opening a new connection per round so the rotating token is re-read.
- The model gets each result capped at 8000 characters (head and tail kept); the event stream keeps the full text.
- A turn ends with an answer without tool calls, a failed call, or after `MAX_TOOL_ROUNDS` (12) rounds of tool calls.

**Access:**
- No authentication on the API. Its only entrance is `kubectl port-forward`; the `agent-control` default-deny policy admits no in-cluster ingress.
- Whoever can port-forward already has the cluster credentials, which is a stronger right than using the agent.
- `agent-cli` on the host wraps the API (`run`, `chat`, `sessions`, `delete`, `--json`).

**Deployment:**
- One replica, `Recreate`. Runs under runc, because it runs no model-written code.
- Static binary on `scratch`, read-only, non-root.
- Identity: `agent-control:agent-loop`, through a projected token for the dispatcher; no Kubernetes API token is mounted.

## Consequences

- The default scenario runs end to end with only local components: `uname`, `dmesg` and a failing `curl`, about 6–15 s per turn with qwen3.5:9b.
- Any tool the dispatcher adds appears to the model without a loop change.
- MCP is the only path to the sandboxes. kagent (step 7) can replace or complement this loop at the same interface.
- Sessions are in memory. A restart of the loop loses them, but their sandboxes stay claimed until the dispatcher restarts or the sessions are deleted. Abandoned-session cleanup is step 6.
- A 9B model makes mistakes. The loop reports tool errors back as `ERROR: …` tool messages so the model can recover; in testing it fixed a broken bash arithmetic expression by switching to `awk`.

## Alternatives considered

- **Exposing the loop with a NodePort or Ingress:** an unauthenticated agent would be reachable from the network. Port-forward keeps it behind the kube API's authentication.
- **WebSockets instead of SSE:** the stream only goes one way; SSE works with plain HTTP clients and replays easily.
- **Hard-coded tool definitions in the loop:** they would drift from the sandbox. MCP `tools/list` is the single source.
- **Streaming model output token by token:** better feedback for long answers, but more code. Answers are short here; it can come later.
- **kagent as the loop now:** step 7 per the roadmap. The owner asked for an own Rust loop first.
