# ADR-0031: Any MCP client gets one sandbox per MCP session, through the agent loop and `agent-cli mcp`

- Status: Accepted
- Date: 2026-12-01
- Implements: step 9 ([ADR-0030](0030-interoperability-over-kagent.md))

## Context

The dispatcher already served the sandbox tools over MCP, but only at a per-session address (`/v1/sessions/{id}/mcp`), after a session was created through its own API, and only for the agent loop. A standard MCP client knows one address and the MCP lifecycle (`initialize`, then requests carrying `Mcp-Session-Id`, then `DELETE`). The dispatcher is reachable only inside the cluster, and people authenticate at the agent loop ([ADR-0024](0024-agent-loop-authentication-and-delegation.md)).

## Decision

- **A fixed endpoint on the dispatcher, `/v1/mcp`, with the MCP session as the sandbox session:**
  - `POST initialize` without `Mcp-Session-Id` creates a sandbox session (from the warm pool, or on the named workspace given by `?workspace=` or `x-sandbox-workspace`). Its id is returned as `Mcp-Session-Id`.
  - A request carrying that id goes to the same stateless handler as the per-session endpoint, for its owner only. Anyone else gets 404, which the MCP spec defines as "start a new session".
  - `DELETE` releases the sandbox; a named workspace stays.
  - Anything else without an id is 400; `GET` (a server-to-client stream) is 405.
  - Idle sessions are ended by the dispatcher's reaper as before.
  - The per-session endpoint for the agent loop is unchanged.
- **One front door: the agent loop.**
  - `/v1/mcp` on the agent loop authenticates the person (token, TokenReview) like the rest of its API.
  - It relays the request to the dispatcher's `/v1/mcp` acting for that person (`x-on-behalf-of`), passing the MCP headers and streaming the answer back.
  - The dispatcher stays internal, and sandboxes and workspaces are recorded as the person's.
  - The Gateway, TLS and network policy are unchanged.
- **`agent-cli mcp`: a local MCP server on stdio**, the transport every MCP client supports.
  - It relays each JSON-RPC message to `https://agents.localhost:8443/v1/mcp` with the person's token (renewed) and the in-cluster CA.
  - It keeps the session id, writes answers (JSON or server-sent events) to stdout, and sends `DELETE` when stdin closes.
  - `--workspace NAME` puts the session on a named workspace.
  - A client's configuration is the command `agent-cli mcp`.
- **Proof with stock clients:** the official Python MCP SDK (`mcp` 2.3.0) and the MCP Inspector's CLI (`@modelcontextprotocol/inspector` 2.17.0), both through `agent-cli mcp`, and raw HTTP for the refusals. All of them are free.

## Consequences

- Any MCP host (coding agents, IDE assistants, inspectors, kagent later) can run its commands in a gVisor sandbox on this machine, under the same identities, ownership, quotas and network rules as the agent loop.
- A client that crashes without `DELETE` keeps its sandbox until the idle timeout (30 minutes). The dispatcher's session limit (4) applies to MCP sessions too. A check shows that leaked sessions exhaust it.
- A client running a hosted model would send tool inputs and outputs to that model's provider. The sandbox does not change that; the project's own proof uses free clients only.

## Alternatives considered

- **rmcp's stateful session mode, with sandbox creation hooked into its session manager:** it ties the design to library internals. Mapping at the HTTP layer reuses the existing stateless handler unchanged.
- **Exposing the dispatcher through the Gateway and letting it accept people's tokens:** a second front door, and the dispatcher reachable from the host.
- **Each client creating a session through the dispatcher's API first:** not standard MCP; no stock client could use it.
