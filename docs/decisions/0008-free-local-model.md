# ADR-0008: Use a free local model through Ollama instead of Claude Managed Agents

- Status: Accepted
- Date: 2026-11-26
- Supersedes: [ADR-0001](0001-claude-managed-agents-self-hosted.md)

## Context

ADR-0001 chose Claude Managed Agents with a self-hosted environment, accepting a few cents of API spend. The project owner reconsidered: the project must cost nothing, and a weaker model is acceptable because this is a proof of concept. Claude Managed Agents runs only Claude models, so a free model means leaving the product: Anthropic's agent loop, work queue, event log and the `cma-sandboxes` dispatcher and sandbox images all go away.

The development machine is arm64; the Colima VM takes 12 GiB of its memory.

## Decision

- Run the model locally with **Ollama on the macOS host**, so it uses the host GPU. Inside the Colima VM it would be CPU-only.
- Pick the model in step 2 with a tool-calling smoke test. Target size: up to about 14B parameters at 4-bit quantization, so the model and the 12 GiB Colima VM fit in the development machine's memory together.
- Only the agent loop talks to the model. Sandboxes never do.
- The project's own Rust runtime replaces Anthropic's loop, queue and dispatcher ([ADR-0009](0009-own-agent-runtime-in-rust.md)).

## Consequences

- **Cost is $0**, and prompts, tool inputs and tool outputs never leave the machine. The data-boundary caveat of ADR-0001 (beta, not ZDR-eligible, tool I/O sent to Anthropic) no longer applies.
- Agent quality drops. Small local models make more tool-calling mistakes and handle fewer steps; the demo prompts are kept simple.
- Ollama has no authentication. Whoever can reach its port can use it, so how it is exposed to the cluster is a security decision, made and documented in step 2. It must not listen on the LAN.
- Everything Anthropic built (agent loop, work queue, dispatcher, `fetch`/`worker` sandbox containers, event stream) must be written in this project. The rendered `cma-sandboxes` chart remains a reference design.
- Step 1 is unaffected: the platform is model-agnostic.

## Alternatives considered

- **Keep Claude Managed Agents (ADR-0001):** a few cents per session; rejected by the project owner.
- **Free tiers of hosted model APIs:** free within quotas, but rate-limited, with terms that change and in some cases use of prompts for training. Kept as an optional fallback, not the default.
- **Ollama inside the cluster:** no GPU in the VM, so CPU inference only: too slow for an interactive demo and competes with the cluster for 12 GiB.
