# Step 5: agent loop and CLI

- Date: 2026-11-27
- Status: Done

## Goal

The runtime, complete: an agent loop in `agent-control` that drives `qwen3.5:9b` and runs its tool calls in a per-session gVisor sandbox through the dispatcher, a CLI on the host, and the default scenario (`uname`, `dmesg`, a `curl` that must fail) end to end.

## What was built

| Layer | Component | Where |
|---|---|---|
| Rust | `agent-protocol`: API types and events; `client` feature with `AgentClient` and an SSE decoder | [rust/crates/agent-protocol](../../rust/crates/agent-protocol/src) |
| Rust | `agent-loop`, three modules: `ollama` (chat client, MCP→Ollama tool conversion), `agent` (sessions, transcript, turn loop, event log), `api` (axum routes, SSE). 4 tests: one unit test and three end-to-end tests. The end-to-end tests run a scripted fake Ollama, the real dispatcher with fake claims, the real relay and executor, and the real client. | [rust/crates/agent-loop](../../rust/crates/agent-loop/src), [tests/end_to_end.rs](../../rust/crates/agent-loop/tests/end_to_end.rs) |
| Rust | `agent-cli`: `run`, `chat`, `sessions`, `delete`, `--json` | [rust/crates/agent-cli](../../rust/crates/agent-cli/src/main.rs) |
| Rust | `dispatcher::client`: the token source can be a file, re-read for every request, because projected tokens rotate | [client.rs](../../rust/crates/dispatcher/src/client.rs) |
| Image | `localhost:5001/rust-agent-sandboxes/agent-loop`: static binary on `scratch`, 8.5 MB | [rust/Dockerfile](../../rust/Dockerfile), `task image:agent-loop` |
| Flux (apps) | Deployment and Service `agent-loop` in `agent-control`: service account `agent-loop`, projected token for the dispatcher only | [agent-control/agent-loop.yaml](../../kubernetes/apps/agent-control/agent-loop.yaml) |
| Flux (apps) | `NetworkPolicy default-deny` in `agent-control`, which fixes the ingress gap below | [agent-control/network-policy.yaml](../../kubernetes/apps/agent-control/network-policy.yaml) |
| Task | `agent:cli`, `agent:run` (`PROMPT=…`, default the scenario), `agent:chat`, `agent:verify`; the `scripts/agent-port-forward.sh` wrapper | [Taskfile.yml](../../Taskfile.yml), [scripts/](../../scripts/) |

The design is recorded in [ADR-0017](../decisions/0017-agent-loop-design.md).

## The demo

```
$ task agent:run
session 5eb4d48b5fe3  sandbox sandbox-rv5xw (gVisor)  model qwen3.5:9b

you: Run `uname -a`, then `dmesg | head -3`, then `curl -sS -m 5 https://example.com`. Tell me what each one shows about the environment you are in.

  $ uname -a
  │ exit code: 0
  │ --- stdout ---
  │ Linux sandbox-rv5xw 4.19.0-gvisor #1 SMP Sun Jan 10 15:06:54 PST 2016 aarch64 GNU/Linux

  $ dmesg | head -3
  │ exit code: 0
  │ --- stdout ---
  │ [   0.000000] Starting gVisor...
  │ [   0.524901] Committing treasure map to memory...
  │ [   0.923271] Conjuring /dev/null black hole...

  $ curl -sS -m 5 https://example.com
  │ exit code: 6
  │ --- stderr ---
  │ curl: (6) Could not resolve host: example.com (DNS server refused query)

agent: The environment information from each command reveals:

1. **`uname -a`**: Shows this is a Linux container running gVisor (container security sandbox), ...
2. **`dmesg | head -3`**: Confirms we're inside gVisor, as the kernel log messages show gVisor-specific startup messages ...
3. **`curl`**: Failed with DNS resolution error, indicating that the container has no network access ...
```

A whole turn takes 6–15 s: three model calls and three tool calls. What the run shows:

- **Kernel:** the gVisor kernel.
- **curl failure:** "DNS server refused query" (curl code 6), refused by Cilium's DNS proxy before any connection. No host outside the cluster is reachable.
- **Model and runtime:** a free local model and our own runtime.

A multi-step example (`task agent:run PROMPT="Create /workspace/hello.py …"`):
- The model found that Python is missing.
- Its first shell arithmetic failed with a syntax error.
- It recovered with `awk` and answered 5050.

## Verification

```
$ task agent:verify
PASS agent-loop: rolled out
PASS demo: agent-cli finished the turn without errors (8s)
PASS demo: qwen3.5:9b made 3 tool call(s): uname -a;dmesg | head -3;curl -sS -m 5 https://example.com
PASS demo: uname shows the gVisor kernel (4.19.0-gvisor)
PASS demo: dmesg shows gVisor booting
PASS demo: curl from the sandbox failed (curl: (6) Could not resolve host: example.com)
PASS demo: the agent answered (125 words)
PASS cleanup: sandbox sandbox-tvmbz deleted with the session
PASS ingress: port-forward reaches the agent loop (200)
PASS ingress: a pod in agent-control cannot reach the agent loop (000)
PASS ingress: a pod in another namespace cannot reach the agent loop (000)
PASS egress: agent loop reaches Ollama (200)
PASS egress: agent loop reaches the dispatcher's control API (401 without a token) (401)
PASS egress: agent loop cannot reach the dispatcher's sandbox API (000)
PASS egress: agent loop cannot reach the internet (000)
PASS egress: agent loop cannot reach the Kubernetes API (000)
```

**Demo checks.** They use the structured `--json` events, not the model's wording: a tool result containing the gVisor kernel, a tool result containing `Starting gVisor`, and the result of the `curl` call with a non-zero exit code. A model that skips a command, or a sandbox with open egress, fails the check.

**Ingress checks:**
- The 200 through port-forward is the control: the agent loop is alive on that port.
- **The check from another namespace caught a real gap.** It got **200** at first; see below.
- The check from a pod in `agent-control` is blocked by that pod's own egress policy before ingress is even evaluated. The pod in `default`, which has no egress restriction, is the real ingress test.

**Rust tests:** 24 in all, clippy `-D warnings` clean.
- `a_turn_runs_the_models_tool_call_in_the_sandbox` checks the event sequence and what the model received: system prompt, the 6 tools from MCP, `think: false`, and the tool result as a `tool` message.
- `the_turn_limit_stops_a_model_that_never_answers` checks the turn limit. Deliberately breaking the limit makes this test fail.
- `a_second_message_during_a_turn_is_refused` checks the 409.

**Earlier checks:** all pass again. In total there are 68 in-cluster checks: `task verify` 4, `task model:probe` 6, `task sandbox:verify` 14, `task dispatcher:verify` 28, `task agent:verify` 16.

## Problems hit

| Problem | Cause | Fix |
|---|---|---|
| **A pod in `default` reached the agent loop (HTTP 200)**: `agent-control` had no ingress default-deny since step 2 | `agent-control-egress` set `enableDefaultDeny.ingress: true`, but Cilium applies default-deny only to a direction the policy has rules for, and this CNP has egress rules only. Nothing listened in the namespace before step 5 (the Ollama Service has no pods), so nothing was exposed until the agent loop arrived, and the gap was closed before the commit. | `NetworkPolicy default-deny` (Ingress + Egress) for the namespace, as in `agent-sandboxes`; the misleading `enableDefaultDeny` removed. The check now gets 000. |
| The first draft of the turn-limit test passed whatever the code did | `run_turn` replayed history from event 0 and matched the previous turn's events | `run_turn` starts from the session's current event count and asserts every event is new |
| A long-lived session would outlive its token | The control client read the projected token once | `Token::File`, re-read for every request; the agent loop opens an MCP connection per round |
| `task agent:run` needs a port-forward | The agent loop has no in-cluster or node exposure | `scripts/agent-port-forward.sh` opens one, waits for `/healthz`, runs the command and closes it |

## Footprint

- Agent loop: requests 50m CPU and 32 MiB, limit 128 MiB. Image 8.5 MB.
- `agent-cli`: 1.9 MB release binary on the host.
- During a turn, the host's GPU runs qwen3.5:9b (about 7.7 GB, unloaded after 5 idle minutes).
