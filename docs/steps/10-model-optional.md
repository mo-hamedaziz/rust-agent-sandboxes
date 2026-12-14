# Step 10: Model optional - `task up MODEL=none`

- Date: 2026-12-06
- Status: Done
- Decision: [ADR-0033](../decisions/0033-model-optional.md)

## Goal

Run the platform without Ollama, for people who bring their own agent through MCP. Make every check say whether it needs a model, and have a model-free run report what it left out. The release gate stays the full mode.

## What was built

| Part | Result |
|---|---|
| 10a | The agent loop without a model: `MODEL=none` starts it with no model client. Creating a session or sending a message returns `503` "no model configured" at once, before a sandbox is claimed and before the session is looked up. The web UI shows a notice in place of its prompt forms. MCP, the lists and authentication are unchanged |
| 10b | `MODEL` reaches the cluster through Flux: `task flux:bootstrap` writes ConfigMap `flux-system/cluster-settings`, and the apps Kustomization substitutes it (`postBuild.substituteFrom`). Each check script reads `MODEL` and prints `SKIP … (N checks): needs a model` for what it cannot run. `task up` collects every group's output in `.checks.log` (`scripts/run-check.sh`) and ends with `scripts/check-summary.sh` |
| 10c | New checks: the agent loop runs with the requested `MODEL` (both modes); in the model-free mode, a new session is refused within 2 s, a message is refused whether or not the session exists, the refusal claims no sandbox, and the UI shows the notice and no form |
| 10d | Docs: "Without a model" and "Use it from an MCP client" (stdio through `agent-cli mcp`, or Streamable HTTP with a token and the CA) in the getting-started guide; this log, ADR-0033, release v0.5.0 |

What a model-free run leaves out, as the summary lists it:

```
  SKIP model:probe, Ollama from agent-control and the loopback guard (6 checks): needs a model (MODEL=none)
  SKIP demo and cleanup: a turn of the model in a sandbox (7 checks): needs a model (MODEL=none)
  SKIP egress: agent loop reaches Ollama (not running) (1 check): needs a model (MODEL=none)
  SKIP isolation and ownership of agent-loop sessions (MCP sessions: mcp:verify) (8 checks): needs a model (MODEL=none)
  SKIP ui: a session started from the form, its live tool call and answer, the idle badge, deleting it (6 checks): needs a model (MODEL=none)
  SKIP lifecycle: claim expiry, replaced pods, restart and durable sessions of agent-loop sessions (8 checks): needs a model (MODEL=none)
  SKIP scheduled runs: each run is a turn of the model (16 checks): needs a model (MODEL=none)
Checks: 204 in all: 152 passed, 0 failed, 52 skipped
```

The MCP proof (`mcp:verify`: the Python SDK, the MCP Inspector and raw HTTP) runs in full in both modes.

## Problems found on the way

1. **An optional substitution source fails silently.** The first version marked `cluster-settings` optional, expecting the manifest's default (`${MODEL:=qwen3.5:9b}`) to apply when it is missing. With the ConfigMap deleted, Flux skipped substitution altogether and deployed the literal `${MODEL:=qwen3.5:9b}` as the model name. The new mode check caught it. The ConfigMap is now required: without it the reconcile stops with `configmaps "cluster-settings" not found` and keeps what is running.
2. **A colon in a task command broke the Taskfile.** The SKIP line for `model:probe` contains `: `, which YAML read as a mapping. The command is quoted.

## Verification

**Rust: 50 tests** (was 49). New: without a model, creating and sending return 503 "no model configured" within 2 s, the dispatcher has no session, the model is never called, the lists are empty, the UI shows the notice and no form, and MCP through the agent loop still runs `echo ok-$((6*7))`. Making `create` fall back to a model instead of refusing makes it fail.

**Model-free: `task up MODEL=none` from scratch, with Ollama stopped: 204 checks, 152 passed, 0 failed, 52 skipped** (above).

**Shown able to fail:** with ConfigMap `cluster-settings` deleted (while it was still optional), every new check failed:

```
FAIL mode: the agent loop runs with MODEL=none: want none, got ${MODEL:=qwen3.5:9b}
FAIL model-free: new session answered in 277 ms: {"id":"13a3166d299a","sandbox":"sandbox-9vgnk","model":"${MODEL:=qwen3.5:9b}"} 201
FAIL model-free: a message is refused, whether or not the session exists: want 503, got 404
FAIL model-free: the refused session claimed no sandbox: want 0, got 1
FAIL model-free: the session list shows the notice instead of the prompt form: notice=False forms=1
```

After `task flux:bootstrap MODEL=none`, all five pass again.

**Full mode, the release gate: `task down && task up` from scratch: 200 checks, 200 passed, 0 failed, 0 skipped** (199 before, plus the mode check).
