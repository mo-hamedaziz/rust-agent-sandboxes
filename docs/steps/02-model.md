# Step 2: model

- Date: 2026-11-26 to 2026-11-27
- Status: Done

## Goal

- Serve a free local model on the host.
- Choose the model with a repeatable tool-calling test.
- Make it reachable from the `agent-control` namespace, and from nowhere else: not from the LAN and not from other pods.
- Prove it with a probe that chats with the model from inside the cluster.

## What was built

| Layer | Component | How |
|---|---|---|
| Host | Ollama 0.40.18 as a Homebrew service, listening on `127.0.0.1:11434` only. The formula's service sets `OLLAMA_FLASH_ATTENTION=1` and `OLLAMA_KV_CACHE_TYPE=q8_0`. | `brew install ollama && brew services start ollama` |
| Host | Model `qwen3.5:9b` (7.6 GB, MLX backend, 100% GPU) | `ollama pull qwen3.5:9b` |
| Task | Tool-calling smoke test: 6 scenarios × N runs against Ollama's native `/api/chat` | `task model:eval MODEL=… RUNS=…`, [scripts/model-eval/eval.sh](../../scripts/model-eval/eval.sh) |
| Bootstrap | `OCIRepository apps` + `Kustomization apps` (depends on `platform`) | [kubernetes/flux/apps.yaml](../../kubernetes/flux/apps.yaml), `task push:apps` |
| Flux (apps) | Namespace `agent-control` (PSS restricted) | [kubernetes/apps/agent-control/namespace.yaml](../../kubernetes/apps/agent-control/namespace.yaml) |
| Flux (apps) | Service `ollama` with no selector, plus a hand-written EndpointSlice pointing at `192.168.5.2:11434` | [kubernetes/apps/agent-control/ollama.yaml](../../kubernetes/apps/agent-control/ollama.yaml) |
| Flux (apps) | `CiliumNetworkPolicy agent-control-egress`: default deny both ways; egress only to `192.168.5.2:11434/TCP` and kube-dns | [kubernetes/apps/agent-control/network-policy.yaml](../../kubernetes/apps/agent-control/network-policy.yaml) |
| Flux (apps) | `CiliumClusterwideNetworkPolicy deny-host-loopback`: every pod outside `agent-control` is denied `192.168.5.2` on every port except 53 (see [the DNS outage](#the-loopback-guard-broke-cluster-dns)) | [kubernetes/apps/host-loopback-guard.yaml](../../kubernetes/apps/host-loopback-guard.yaml) |
| Task | In-cluster probe: chat from `agent-control`, egress blocked there; host loopback blocked from `default` while the internet still works there | `task model:probe`, [kubernetes/verify/model-probe.yaml](../../kubernetes/verify/model-probe.yaml) |

`task up` now also pushes the apps layer and ends with `task model:probe`.

## Choosing the model

### Candidates

Three tool-capable models of about 8–12B parameters were tested. Each fits next to the 12 GiB Colima VM in the development machine's memory ([ADR-0008](../decisions/0008-free-local-model.md)).

| Model | Download | Ollama capabilities |
|---|---|---|
| `qwen3.5:9b` | 7.6 GB | completion, vision, tools, thinking |
| `gemma4:12b` | 8.0 GB | completion, vision, audio, tools, thinking |
| `ministral-3:8b` | 6.0 GB | completion, vision, tools |

### The test

[`scripts/model-eval/eval.sh`](../../scripts/model-eval/eval.sh) sends each conversation to Ollama with three tools (`bash`, `read`, `write`), which mirror the tools the future `sandbox-worker` will expose. Other settings:

- Thinking is off, the context is 8K, and the model keeps its default sampling.
- Each scenario has a jq predicate on the response and runs N times.

| Scenario | Passes when the model… |
|---|---|
| `single_tool_call` | Answers "What kernel is this?" with a `bash` call containing `uname` |
| `answer_after_result` | Answers in plain text with the version once it has the `uname` output |
| `pick_write_tool` | Uses `write` (not `bash`) to create a file |
| `next_step_after_result` | Reads the file after `ls` shows it, with `read` or `bash` |
| `no_tool_when_unneeded` | Answers 6×7 = 42 without calling a tool |
| `network_failure_reported` | Reports the failure in plain text after `curl` fails with "Could not resolve host" |

The last scenario matters for this project: sandboxes have no internet. A model that keeps retrying blocked network calls burns every turn of the session.

### Results

First pass, 5 runs per scenario. qwen ran while the other two models were still downloading.

| Scenario | qwen3.5:9b | gemma4:12b | ministral-3:8b |
|---|---|---|---|
| `single_tool_call` | 5/5 | 5/5 | 5/5 |
| `answer_after_result` | 5/5 | 5/5 | 5/5 |
| `pick_write_tool` | 5/5 | 5/5 | 5/5 |
| `next_step_after_result` | 5/5 | 5/5 | 5/5 |
| `no_tool_when_unneeded` | 5/5 | 5/5 | 5/5 |
| `network_failure_reported` | 5/5 | **2/5** | 5/5 |
| **Total** | **30/30** | **27/30** | **30/30** |

In 3 of its 5 failures, gemma4 retried `curl` with different flags instead of reporting the failure.

Tie-break between the two perfect scores: 10 runs per scenario on an idle machine, with nothing downloading.

| Scenario | qwen3.5:9b s / tok/s | ministral-3:8b s / tok/s |
|---|---|---|
| `single_tool_call` | 10/10, 0.6 s, 63 | 10/10, 0.6 s, 52 |
| `answer_after_result` | 10/10, 0.4 s, 57 | 10/10, 0.7 s, 48 |
| `pick_write_tool` | 10/10, 0.7 s, 76 | 10/10, 0.5 s, 48 |
| `next_step_after_result` | 10/10, 0.5 s, 70 | 10/10, 0.7 s, 47 |
| `no_tool_when_unneeded` | 10/10, 0.2 s, 30 | 10/10, 0.1 s, 69 |
| `network_failure_reported` | 10/10, 0.4 s, 54 | 10/10, 0.5 s, 48 |
| Loaded size (`ollama ps`) | 7.7 GB, MLX | 7.6 GB, llama.cpp |

### Choice: `qwen3.5:9b`

- Both remaining candidates are perfect on this test. qwen generates 15–50% faster on the longer answers, because Ollama runs it on its MLX backend.
- It also has an optional thinking mode. The agent loop can turn it on for harder prompts later; this test keeps it off.
- `gemma4:12b` and `ministral-3:8b` were removed with `ollama rm`, freeing about 14 GB. The blob store is now 7.2 GB.

This is a smoke test, not a benchmark. It shows the model can drive the tool protocol, not that it solves hard tasks.

## Exposing the model to the cluster

The exposure decision is recorded in [ADR-0011](../decisions/0011-ollama-through-colima-gateway.md). What was found on the way:

### Pods can reach the host's loopback

Colima (Lima, `vz`) gives the VM a user-mode gateway, `192.168.5.2`, also named `host.lima.internal`. It forwards connections to the host's `127.0.0.1`. Kind pods reach it too: pod → node container → Colima VM → gateway → host.

- **Good:** Ollama can keep listening on `127.0.0.1` only, so it is never on the LAN.
- **Bad:** every pod in the cluster could reach every loopback service on the host, not just Ollama. This is why the cluster-wide guard `deny-host-loopback` exists: only `agent-control` may reach `192.168.5.2`.

### Ollama rejects `.svc` host names (403)

Ollama checks the HTTP `Host` header to block DNS-rebinding attacks. Tested from the host with `curl -H 'Host: …'`:

| Host header | Result |
|---|---|
| `ollama.agent-control.svc:11434` | 403 Forbidden |
| `ollama.agent-control.svc.cluster.local:11434` | 200 |
| `host.lima.internal:11434` | 200 |
| `192.168.5.2:11434` | 200 |

Names ending in `.local` or `.internal` and IP addresses are accepted. In-cluster clients must use the full name `ollama.agent-control.svc.cluster.local`. The protection stays on; `OLLAMA_ORIGINS` is not widened.

### The loopback guard broke cluster DNS

The first version of `deny-host-loopback` denied all of `192.168.5.2`. About two hours later, Flux could no longer fetch from the local registry (`lookup kind-registry on 10.96.0.10:53: server misbehaving`), and the agent-sandbox `GitRepository` could not resolve `github.com`.

How DNS actually flows in kind:

1. kind sets every node's `/etc/resolv.conf` to `nameserver 192.168.5.2`.
2. Each node has an iptables rule that redirects `192.168.5.2:53` to Docker's embedded DNS at `127.0.0.11`. That server answers for container names such as `kind-registry`, and forwards everything else.
3. CoreDNS forwards to `/etc/resolv.conf`, so every external lookup leaves the CoreDNS pod for `192.168.5.2:53`.

The guard selected CoreDNS, which runs in `kube-system`, and dropped those packets. Names inside the cluster still resolved, so nothing failed until something needed an external name.

**Fix:**
- The guard now denies ports 1–52 and 54–65535 on `192.168.5.2`. Port 53 is redirected inside the node and never reaches the host.
- The fixed policy was applied with `kubectl` first, because Flux could not fetch the corrected artifact without DNS. It was then published with `task push:apps`. After that, the `GitRepository` and both Kustomizations were reconciled.

**Why the probe missed it:** the "control" check printed PASS even while external DNS was broken. Both probes counted a target as reachable only when `wget`'s output contained `HTTP/`. A successful `wget -q` prints nothing, so "reachable" read as "blocked":
- The control check could never fail.
- The "example.com blocked in agent-control" check could never fail either.

Both probes now use a `reach` helper. A target counts as reachable when `wget` exits 0 or the server answered with any HTTP status, and as blocked otherwise. The model probe also has a DNS control: `nslookup kind-registry.` from `default`. The trailing dot matters, because busybox `nslookup` exits 1 for a bare name once the search domains fail.

### The policy matches the backend, not the ClusterIP

With kube-proxy replacement, Cilium translates the Service to its backend (`192.168.5.2`) before evaluating policy. The egress rule therefore allows `192.168.5.2/32` on TCP 11434, not the ClusterIP.

## Verification

```
$ task model:probe
Ollama on 127.0.0.1:11434 only, model qwen3.5:9b present.
PASS ollama: reachable from agent-control
PASS chat: qwen3.5:9b answered from inside the cluster
PASS egress: example.com blocked in agent-control
PASS loopback: host loopback blocked outside agent-control
PASS control: DNS for external names still works from default
PASS control: example.com still reachable from default (guard is narrow)
```

- `model:check` fails if Ollama listens on anything other than exactly `127.0.0.1:11434`, or if the model is missing.
- The last two lines are control checks. They prove the guard removes one destination only and breaks neither DNS nor egress for the rest of the cluster.
- `task verify` (step 1) still passes with the corrected reachability check.

## Problems hit

| Problem | Cause | Fix |
|---|---|---|
| `date +%s.%N` printed `N` | BSD `date` on macOS has no nanoseconds | Timing with `perl -MTime::HiRes=time` |
| jq `test("(?i)…")` failed | Inline flags not supported by jq's regex engine | `test("…"; "i")` |
| Chat from the probe returned 403 | Ollama's Host-header check rejects `.svc` | Full `.svc.cluster.local` name (above) |
| `task push:*` printed Flux progress noise | `flux push` writes progress to stderr | Capture output, print it only on failure |
| Flux lost DNS for `kind-registry` and `github.com` | The loopback guard also blocked `192.168.5.2:53`, which is Docker's DNS inside each node | Guard leaves port 53 open (above) |
| Probes reported PASS for reachable targets | A successful `wget -q` prints nothing, so a missing `HTTP/` was read as blocked | `reach` helper: exit 0 or any HTTP status means reachable |
| Templates of qwen3.5 and gemma4 showed no `.Tools` | They use built-in renderers and parsers | Checked tool support with `ollama show` instead |

## Footprint

- **Disk:** 7.2 GB for the model.
- **Memory:** about 7.7 GB of unified memory while the model is loaded. Ollama unloads it after 5 idle minutes, and the eval unloads it at the end.
- **Cluster:** unchanged; the apps layer adds no workloads.
