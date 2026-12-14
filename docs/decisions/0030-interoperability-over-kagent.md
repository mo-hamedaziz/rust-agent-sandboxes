# ADR-0030: Step 9 is interoperability over standard MCP; kagent and Agent Substrate are deferred

- Status: Accepted
- Date: 2026-12-01

## Context

The roadmap's step 9 was "kagent and Agent Substrate over the dispatcher's MCP endpoint" ([ADR-0009](0009-own-agent-runtime-in-rust.md)). It dates from when the project had only a bare agent loop. Step 8 has since added authentication, per-person ownership, durable sessions, a web UI, scheduled runs and Gateway access.

Research on 2026-12-01 against the source and docs of kagent v1.0.1 and v0.10.7, the kagent-dev Substrate fork v1.0.1 and agent-sandbox v1.0.12 found:
- **kagent 1.0 requires Agent Substrate.** Agents run as Substrate actors in shared worker pods. Substrate needs PostgreSQL, object storage (RustFS), its own identity provider, a node agent and an egress gateway.
- **Private CA:** the Substrate egress gateway re-verifies every https destination against public CAs only, so a private in-cluster CA cannot be used. Open issues: kagent #3258, #3662.
- **arm64:** kagent 0.10 disabled Substrate on arm64 because restoring an actor crashed (gvisor#13542, still open). Whether kagent 1.0's Go runtime is affected is unverified.
- **Isolation:** Substrate's gVisor workers run `runsc` as root with `SYS_ADMIN` and download gVisor from a public bucket. That conflicts with this project's RuntimeClass, Pod Security "restricted" and pinned gVisor.
- **Identity:** kagent cannot present a projected ServiceAccount token. Its MCP server address is static, while the dispatcher's MCP endpoints are per session.
- **kagent's UI** trusts an `X-User-Id` header by default.
- **kagent 0.10.7** fits better (custom CA, agent volumes, service accounts), but it is the maintenance line.
- **Overlap:** kagent would duplicate what step 8 built (an agent loop, a UI, a session store) and use the same local model.

The valuable part of the old step 9 was letting *other* agents use the sandboxes.

## Decision

- **Step 9 becomes "Interoperability":**
  - a fixed MCP endpoint on the dispatcher, where each MCP session gets its own sandbox;
  - authentication for people's MCP clients, through the existing tokens and ownership;
  - `agent-cli mcp`, a local stdio MCP server that adds the token and trusts the in-cluster CA, so any MCP client can use the sandboxes;
  - proof with off-the-shelf, free MCP clients.
- **kagent and Agent Substrate move to the later improvements,** to revisit when either:
  - kagent supports a custom CA (kagent #3662) and the arm64 restore bug (gvisor#13542) is fixed; or
  - a multi-agent platform becomes a goal.
- **Agent Substrate as a sandbox backend** for the dispatcher is an evaluation item there, not a commitment.
- **A Claude model backend** for the agent loop (opt-in, beside Ollama) is a later improvement of its own. Step 9 already lets a locally running Claude-based MCP client use the sandboxes.

## Consequences

- **Isolation unchanged:** the sandboxes become usable by any MCP client (coding agents, IDE assistants, the MCP Inspector, kagent later), with no new privileged components.
- **Old numbering:** ADRs and step logs that mention kagent as "step 7", "step 8" or "step 9" keep the numbers of their time.
- **Lost for now:** declarative multi-agent configuration and agent-to-agent (A2A) calls.

## Alternatives considered

- **kagent 1.0.1 with Substrate now:** blocked by the private CA unless the rendered gateway config is patched or a plain-HTTP listener is added. It also carries the arm64 risk and a heavier, more privileged stack.
- **kagent 0.10.7:** fits technically, but it would be an investment in a maintenance line, and it still duplicates step 8.
- **A time-boxed kagent trial first:** reasonable if kagent itself is the goal. The owner chose interoperability instead (2026-12-01).
