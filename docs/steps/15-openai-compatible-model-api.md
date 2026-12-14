# Step 15: OpenAI-compatible model API

- Date: 2026-12-14
- Status: Done
- Decision: [ADR-0039](../decisions/0039-openai-compatible-model-api.md)

## Goal

Let the agent loop use any model server that speaks the OpenAI chat-completions API with tools (vLLM, LM Studio, llama.cpp's server, Ollama's `/v1`, hosted providers), not only Ollama's native API. Ollama stays the default. Prove it at $0.

## What was built

- **`agent-loop` module `model`** (was `ollama`): one client, two dialects.
  - `ollama`: unchanged.
  - `openai`: `POST {MODEL_URL}/chat/completions`, `stream: false`, `tools` only when there are some, an optional bearer key and `reasoning_effort`.
  - The transcript keeps one neutral form (Ollama's shape plus call ids); `to_openai` converts it on every call.
  - Replies become the same neutral form, and reasoning text is not stored.
- **Settings:** `MODEL_API`, `MODEL_URL`, `MODEL_API_KEY` (Secret `model-api-key`, optional), `MODEL_REASONING_EFFORT`, `MODEL_CA_FILE`. Empty values count as unset, because Flux substitutes empty strings. The startup line names the API and the URL, and says only whether a key is set.
- **Cluster:** `MODEL_API`, `MODEL_URL` and `MODEL_REASONING_EFFORT` in `cluster-settings`; `task up MODEL_API=openai`.
- **Checks:** `agent:verify` checks the API in the Deployment and in the running process's startup line.
- **Tests:**
  - unit tests for the conversion;
  - a strict fake `/v1/chat/completions` that refuses a wrong or missing key (401), and returns 400 for Ollama fields, non-string arguments, a result naming no open call, or a call left unanswered;
  - three end-to-end tests over it.

## Findings

- **Ollama's `/v1` thinks unless told not to.** With `qwen3.5:9b`, one tool call took 7 s with thinking and 1 s with `reasoning_effort: "none"`. The Taskfile defaults `MODEL_REASONING_EFFORT` to `none`.
- **`/v1` has no `num_ctx`.** Ollama gave that endpoint a 32768-token context on this host, more than the native dialect's 16384.
- **The transcript needed ids.** OpenAI links each result to its call by id. Sessions stored before have none, so ids are made up from positions; a test continues such a session over the strict fake.

## Verification

- **Rust:** 94 tests (8 new), clippy and fmt clean.
- **Rust tests shown able to fail.** Three breaks to the conversion each fail tests:
  - arguments sent as objects;
  - no bearer key;
  - no ids made up for stored sessions.
- **In the cluster, real model through Ollama's `/v1`** (`task flux:bootstrap MODEL_API=openai`): `agent:verify` passes, 19 checks, with the demo turn (`uname`, `dmesg`, `curl`) in 14 s.
- **Cluster checks shown able to fail:**
  - the two mode checks fail when the expected API differs from the running one;
  - a wrong `MODEL_URL` (`…/api`) fails the demo;
  - with Secret `model-api-key` present, the startup line says `model_api_key="set"`, the key never appears in the log, and a turn still answers (Ollama ignores the key).
- **Release gate,** with the 0.10.0 images from ghcr.io:
  - macOS `task down && task up` (`MODEL_API=ollama`): 255 checks, 0 failures; then `MODEL_API=openai`: `agent:verify` 19 checks, 0 failures;
  - Linux x86_64 (`linux-proof.yml`): 258 checks, 204 passed, 0 failed, 54 skipped, and `model:probe` with `qwen3:0.6b`.
