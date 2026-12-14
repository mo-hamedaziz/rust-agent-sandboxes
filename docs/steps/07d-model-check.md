# Step 7d: model check, and the `read` tool fix it led to

- Date: 2026-11-28
- Status: Done. The larger model was deferred by the owner.
- Closes step 7, alongside [07a](07a-workspaces.md), [07b](07b-scheduled-runs.md) and [07c](07c-encryption.md).

## Question

The step 7 plan had a side task: try a larger local model (about 14B) on harder, multi-step prompts. Workspaces and scheduled runs invite longer work across sessions, which is where a 9B model would show its limits first.

## Candidates

| Model | Size | Outcome |
|---|---|---|
| `qwen3.5:9b` (current) | 7.6 GB | Baseline |
| `qwen3.5` at about 14B | — | Does not exist: the family goes 9b, then 27b |
| `qwen3.5:27b` | 20 GB | Does not fit next to the 12 GiB Colima VM on the host |
| `gemma4:12b` | 8.0 GB | Already lost in [step 2](02-model.md) (gave up on curl failures) |
| `qwen3:14b` (previous generation) | 9.3 GB | The candidate. **Download aborted** at about 23%: the mirror served 1.7 MB/s, an hour to go |

**Owner decision (2026-11-28):** stay with `qwen3.5:9b`. The runtime is model-agnostic, since the model is one setting (`MODEL` in the agent loop and the Taskfile). A larger model is listed as a later improvement in the README roadmap. The partial download was deleted: 17 partial files and one config blob; only `qwen3.5:9b` remains.

## Harder tests for any model: `task model:agent-eval`

`model:eval` (step 2) checks single tool-calling decisions against Ollama directly. The new `task model:agent-eval` (`scripts/model-eval/agent-eval.sh`) runs whole tasks through the real runtime: the agent loop's current model, the dispatcher over TLS, gVisor sandboxes. Each run uses a fresh named workspace. The outcome is then checked by reading the workspace through the dispatcher, not by trusting the model's answer.

| Task | What the model must do | Check |
|---|---|---|
| `fib` | write `fib.sh`, make it executable, run it, save 15 Fibonacci numbers | executable, 15 lines, `0` … `377` |
| `dirs` | three directories with a file each, concatenated in order | `all.txt` is `a b c` |
| `sum` | generate 1–100, sum the multiples of 3 or 5 | `result.txt` is `2418` |
| `fix` | save a script with a syntax error, run it, fix it | `bash count.sh` prints `10` |
| `csv` | build a CSV, aggregate per region, sort by total | `totals.txt` exact |
| `lib` | a sourced function library, a main script, an input file | `out.txt` exact, `main.sh` sources `lib.sh` |
| `resume` | continue from `counter.txt`, left by an earlier session (seeded without the model) | `counter.txt` is `42` |

A failed run prints the model's tool calls and what the workspace holds.

## Results with `qwen3.5:9b`

- `model:eval`, 5 runs: 30/30, as in step 2.
- `model:agent-eval`:

| Task | Before the fix | After the fix |
|---|---|---|
| fib, dirs, sum, fix | 8/8 (8–16 s, 2–8 tool calls) | not rerun (unaffected) |
| csv, lib | 4/4 (9–22 s) | not rerun (unaffected) |
| resume | **3/6** | **6/6** (4–12 s) |

## Finding: `read` numbered its lines, and the model wrote the numbers back

The three `resume` failures had the same cause. The `read` tool returned `     1	35` (line number, tab, text, in the style of `cat -n`). The model then wrote `1	42` into `counter.txt` instead of `42`:

```
qwen3.5:9b  resume  FAIL  4  2  0  read counter.txt;write counter.txt | counter.txt ==> counter.txt <== 1	42
```

**Fix** (in `sandbox-protocol` and `sandbox-worker`):
- `read` returns the file's text exactly as stored. A whole file comes back byte for byte, trailing newline or not, so writing back what was read changes nothing.
- Line numbers are opt-in (`line_numbers: true`). The description says they are not part of the file.
- `offset` and `limit` are unchanged; a partial read still ends with the `[lines X-Y of N …]` notice.
- The schema reaches the model through the dispatcher's MCP listing, so both the dispatcher and sandbox-worker images were rebuilt.

**Proof:**
- a Rust test covers both modes and failed against the old behaviour;
- `sandbox:verify` requires an exact `read` result;
- `resume`: 6/6 after the fix.

## Also learned

- `task up` failed once at `cilium:install` (5-minute timeout, DaemonSet 0/2). The new Kind nodes pull the Cilium images from the internet while the model download used the bandwidth. A rerun with the download paused passed 149/149. Avoid large downloads during `task up`.
