# ADR-0039: OpenAI-compatible model API

- Status: Accepted
- Date: 2026-12-14
- Implements: step 15
- Builds on: [ADR-0017](0017-agent-loop-design.md) (the agent loop), [ADR-0033](0033-model-optional.md) (settings through `cluster-settings`)

## Context

The agent loop spoke one API, Ollama's native `/api/chat`. Most other model servers speak the OpenAI chat-completions API with tool calls: vLLM, LM Studio, llama.cpp's server, Ollama itself under `/v1`, and most hosted providers. The two APIs differ where the agent loop depends on them:

- **Tool-call arguments:** Ollama sends them as a JSON object, OpenAI as a JSON string.
- **Linking results to calls:** OpenAI gives each call an id and requires every tool result to name it (`tool_call_id`). Ollama links them by name.
- **Requests:** Ollama takes `think` and `options.num_ctx`. OpenAI has no context setting; strict servers refuse unknown fields and an empty `tools` list.
- **Keys:** hosted servers need an API key.

Stored sessions ([ADR-0027](0027-durable-sessions.md)) keep transcripts in Ollama's shape, with no ids.

## Decision

**One model client with two dialects, chosen by `MODEL_API`:** `ollama` (the default, unchanged) or `openai`.

- **Settings:**
  - `MODEL_URL`: empty means the in-cluster Ollama, with `/v1` added for `openai`;
  - `MODEL_API_KEY`: from an optional Secret `model-api-key`, sent as a bearer token, never logged (the startup line says only `set` or `unset`);
  - `MODEL_REASONING_EFFORT`: sent only with `openai`. `none` turns thinking off on Ollama, matching the native dialect's `think: false`; without it, one tool call with `qwen3.5:9b` took 7 s instead of 1 s.
  - `MODEL_CA_FILE`: a PEM bundle for an `https` server. The images have no system roots, so trust stays explicit.
- **One transcript form:** Ollama's message shape, plus the model's call ids where it gives them. The `openai` dialect converts it on every call:
  - string arguments, `type: function`, and an id for every call;
  - `tool_call_id` on every result;
  - Ollama-only fields left out.
  A session stored before this step has no ids. Ids are made up from positions (`call_<message>_<n>`), and results take them in order, so the session continues on either dialect.
- **Replies are turned into the same form:** arguments parsed, ids kept, reasoning text not stored.
- **Settings reach the cluster** through `cluster-settings`, like `MODEL`: `task up MODEL_API=openai [MODEL_URL=…]`.

**A hosted provider is documented, not set up.** `agent-control-egress` lets the agent loop reach only Ollama on the host address, the dispatcher, DNS and the API server. Pointing `MODEL_URL` at a provider on the internet means three things:
- a deliberate egress rule for that provider's name;
- a CA bundle for `MODEL_CA_FILE`;
- the key in the Secret.

Prompts and tool output, including what commands print in the sandbox, would then leave the machine. None of this is done here: the project stays at $0.

## Consequences

- Any OpenAI-compatible server can drive the agent: in the cluster, on the host, or (with the deliberate changes above) hosted.
- Proven at $0:
  - Rust tests against a strict fake `/v1/chat/completions` that checks the key, string arguments and call ids, including a session stored under the native dialect that continues over `openai`;
  - the real model through Ollama's `/v1` in the cluster.
- With `openai`, the server chooses the context length (Ollama's `/v1` gave 32768 tokens here, above the native dialect's 16384). `HISTORY_BUDGET_CHARS` still limits what is sent.
- `MODEL_REASONING_EFFORT` is a standard OpenAI parameter, but not every server or model accepts every value; set it empty to send none.
