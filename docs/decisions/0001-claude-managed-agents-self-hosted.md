# ADR-0001: Use Claude Managed Agents with a self-hosted environment

- Status: Superseded by [ADR-0008](0008-free-local-model.md)
- Date: 2026-11-26

## Context

The goal is a Claude Managed Agents setup with self-hosted sandboxes: Anthropic runs the agent loop, and the tool calls run in isolated pods on our own cluster. The project has a near-zero budget. A fully local alternative was considered, using a local model through Ollama and our own agent loop, which would cost nothing but would no longer be Claude Managed Agents.

## Decision

Use Claude Managed Agents with `config: {type: self_hosted}`. Use `claude-haiku-5-5` for the demo agent, because the demo prompts are trivial and it is the cheapest current model. Accept a few cents of API spend; everything else must be free.

## Consequences

- The project exercises the real product, including the work queue, the dispatcher and the event stream.
- Each session costs money: tokens plus session running time ($0.08/hour list). A demo session costs well under a cent. A per-session budget cap is planned (step 5).
- Tool inputs and outputs go to Anthropic. Self-hosted sandboxes are beta and not eligible for ZDR or HIPAA, so only demo data is used.
- The project depends on beta APIs (`managed-agents-2026-04-01`) and a 0.1.0 chart; breaking changes are expected.
- The environment key can only be generated in the Console, which is a manual step.

## Alternatives considered

- **Local model through Ollama with kagent or our own loop.** Free, fully offline, but not the product, and a 7–8B local model is far weaker at agent tasks. Kept as a possible extension.
- **Cloud environment (Anthropic's sandbox).** No cluster needed, but it removes the whole point: isolation and egress control on our side.
- **Fully self-hosted `cma-server`.** Requires the private-beta archive.
