# Step 3: sandboxes

- Date: 2026-11-27
- Status: Done

## Goal

- A Rust workspace, and a `sandbox-worker` that runs the agent's tools inside `/workspace`.
- Its image in the local registry, pinned by digest.
- A `SandboxTemplate` and a `SandboxWarmPool` that keep gVisor sandboxes ready.
- Network policy that lets sandboxes reach the dispatcher and nothing else ([ADR-0010](../decisions/0010-sandbox-egress-dispatcher-only.md)).

The dispatcher arrives in step 4. Until then the relay retries with backoff, and every check runs from inside the pod.

## What was built

| Layer | Component | Where |
|---|---|---|
| Rust | Cargo workspace, toolchain pinned to 1.97.1 | [rust/Cargo.toml](../../rust/Cargo.toml), [rust/rust-toolchain.toml](../../rust/rust-toolchain.toml) |
| Rust | `sandbox-protocol`: wire types for the tool calls (`ToolCall`, `Tool`, `ToolResult`), the dispatcher API paths, the token audience, and JSON-schema tool definitions for the model and MCP | [rust/crates/sandbox-protocol](../../rust/crates/sandbox-protocol/src/lib.rs) |
| Rust | `sandbox-worker`: one binary with four subcommands. `executor` runs the tools; `relay` long-polls the dispatcher; `call` sends one tool call to the executor, for debugging and checks; `tools` prints the tool definitions. | [rust/crates/sandbox-worker](../../rust/crates/sandbox-worker/src) |
| Image | `localhost:5001/rust-agent-sandboxes/sandbox-worker`: static musl binary (3.9 MB) on Alpine 3.24 with bash, coreutils, curl, findutils, grep, sed and tini. 38 MB unpacked. | [rust/Dockerfile](../../rust/Dockerfile), `task image:sandbox-worker` ([ADR-0013](../decisions/0013-images-built-in-colima-pinned-by-digest.md)) |
| Flux (apps) | Namespace `agent-sandboxes` (PSS restricted); ServiceAccount `sandbox`, with no API permissions and no default token | [kubernetes/apps/agent-sandboxes/](../../kubernetes/apps/agent-sandboxes/) |
| Flux (apps) | `SandboxTemplate sandbox`: gVisor, relay + executor containers ([ADR-0012](../decisions/0012-sandbox-pod-relay-executor-split.md)). Claims may not inject env vars or volumes; network policy is ours, not the controller's. | [sandbox-template.yaml](../../kubernetes/apps/agent-sandboxes/sandbox-template.yaml) |
| Flux (apps) | `SandboxWarmPool sandbox`: 2 replicas, `Recreate` on template change | [warm-pool.yaml](../../kubernetes/apps/agent-sandboxes/warm-pool.yaml) |
| Flux (apps) | `NetworkPolicy default-deny` for the whole namespace, and `CiliumNetworkPolicy sandbox-egress`: DNS for the dispatcher's name only (L7 DNS rule), plus the dispatcher's port 8080 | [network-policy.yaml](../../kubernetes/apps/agent-sandboxes/network-policy.yaml) |
| Flux (apps) | Kustomize image pin and the image transformer config for `SandboxTemplate` | [kustomization.yaml](../../kubernetes/apps/kustomization.yaml), [kustomize/images.yaml](../../kubernetes/apps/kustomize/images.yaml) |
| Task | `rust:check` (fmt, clippy `-D warnings`, tests), `image:sandbox-worker` (build, push, pin), `image:ensure` (rebuild if the pinned digest is missing), `sandbox:verify` | [Taskfile.yml](../../Taskfile.yml), [scripts/sandbox-verify.sh](../../scripts/sandbox-verify.sh) |

`task up` now also ensures the image exists and ends with `task sandbox:verify`.

## The sandbox pod

```
sandbox-xxxxx  (runtimeClass gvisor, PSS restricted, ns agent-sandboxes)
├── relay     uid 1000   token: /var/run/secrets/agent-dispatcher/token (aud agent-dispatcher, 600 s)
│             GET  dispatcher /v1/sandbox/next?wait=25  -> tool call
│             POST dispatcher /v1/sandbox/results        <- result
│             └── 127.0.0.1:7070 (pod loopback, one JSON line each way)
└── executor  uid 1001   /workspace (emptyDir 1 GiB), /tmp (memory 64 MiB), no token
              bash, read, write, edit, glob, grep
```

- Both containers: read-only root filesystem, all capabilities dropped, no privilege escalation, `RuntimeDefault` seccomp.
- `tini` is PID 1, so processes left behind by model-written commands are reaped.
- `dnsConfig ndots:1` makes the dispatcher's full name resolve as written. With the default `ndots:5`, the search-domain variants would be tried first, and the DNS policy refuses them.

### Tools

| Tool | Behavior |
|---|---|
| `bash` | `bash -c` in `/workspace` with a clean environment (`PATH`, `HOME=/workspace`, `LANG`). Default timeout 60 s, maximum 300 s. Runs in its own process group: on timeout, and after every command, the whole group is killed, so background jobs cannot hold the call open or outlive it. stdout and stderr are capped at 32 KiB each. A non-zero exit code is reported, not treated as a tool error. |
| `read` | UTF-8 files up to 1 MiB. Numbered lines; `offset` and `limit` (default 2000 lines). |
| `write` | Creates parent directories and overwrites. |
| `edit` | Exact string replacement. `old_string` must occur once unless `replace_all` is set. |
| `glob` | Glob relative to `/workspace` or a subdirectory, sorted, at most 1000 results. |
| `grep` | Rust regex, optional file glob and case-insensitive flag. Skips binary files and files over 1 MiB. At most 200 matches. |

The file tools resolve every path inside `/workspace`. `..` may not climb out, and the longest existing prefix is canonicalized, so a symlink pointing outside is rejected. This keeps the tools predictable; it is not the security boundary, because `bash` can already do whatever the executor container can. The boundary is gVisor, the container's user and read-only root filesystem, and the network policy.

### Protocol

Defined in `sandbox-protocol`; the dispatcher implements the server side in step 4.

```json
// GET /v1/sandbox/next?wait=25 -> 200 (or 204 when nothing arrived)
{"id": "c1", "call": {"tool": "bash", "input": {"command": "uname -a"}}}
// POST /v1/sandbox/results
{"id": "c1", "content": "exit code: 0\n--- stdout ---\nLinux ...\n", "is_error": false}
```

- Both requests carry `Authorization: Bearer <projected token>`. The relay re-reads the token before each request, because the kubelet rotates it.
- Connection errors back off from 1 s to 30 s, with jitter. They are logged once at warn per outage, then at debug.
- Posting a result is retried up to 5 times.

## Verification

```
$ task sandbox:verify
PASS warm pool: 2/2 sandboxes ready
     (checking pod sandbox-4rqt8)
PASS gvisor: runtimeClass gvisor, guest kernel 4.19.0-gvisor
PASS relay -> executor: tool call answered over the pod loopback
PASS executor: runs as uid 1001 and mounts no token
PASS executor: root filesystem is read-only
PASS relay: token audience agent-dispatcher, bound to pod sandbox-4rqt8
PASS tools: write, edit, read, glob, grep round trip in /workspace
PASS tools: paths outside /workspace rejected
PASS dns control: dispatcher name is answered (** server can't find dispatcher.agent-sandboxes.svc.cluster.local: NXDOMAIN)
PASS dns: other names refused by the DNS policy
PASS egress: internet blocked (rc=28)
PASS egress: host-loopback(Ollama) blocked (rc=28)
PASS egress: kubernetes-API blocked (rc=28)
PASS egress: kubelet blocked (rc=28)
```

- Tool calls in the script take the real path: `sandbox-worker call` in the relay container, over the loopback, into the executor.
- **Every check can fail.** After step 2's probe bug, each check was run against a case where it should fail:
  - The same `curl` commands, from the same image, in the `default` namespace (no policy): the internet, the API server and the kubelet all answer (`rc=0`), and `example.com` resolves.
  - A first draft checked `http://10.244.0.1` as "node". It timed out even without policy, so it could never fail. It was replaced with the kubelet on the node's IP.
  - `curl -k` is used so a TLS error is not counted as "blocked".
- The DNS control shows the DNS path works: the allowed name gets NXDOMAIN, because the dispatcher Service does not exist yet. Every other name gets REFUSED from Cilium's DNS proxy, so DNS cannot be used to leak data either.

Rust: 14 tests (`task rust:check`):
- protocol wire format and schemas;
- path confinement, including `..` and symlinks;
- bash exit codes, timeout and output cap, and background jobs not holding the call;
- the file tools;
- an end-to-end test: fake dispatcher (axum) → relay → executor → result.

Steps 1 and 2 still pass: `task verify` 4/4, `task model:probe` 6/6.

## Problems hit

| Problem | Cause | Fix |
|---|---|---|
| Pods stuck in `ContainerCreating`: `user group "1000" is specified without user` | containerd builds the pod-sandbox (pause) process from the pod-level `securityContext`; a `runAsGroup` needs a `runAsUser` there | Pod-level `runAsUser: 1000`; the executor overrides it with 1001 |
| The relay saw an empty `/run/sandbox` although the executor had created its socket there | Under gVisor, each container gets its own view of a shared `emptyDir` unless runsc mount hints are enabled. containerd does not pass `dev.gvisor.*` pod annotations to runsc (no `pod_annotations` in the runtime config). | The executor listens on `127.0.0.1:7070` instead; the pod's network namespace is shared ([ADR-0012](../decisions/0012-sandbox-pod-relay-executor-split.md)) |
| `kubectl logs` showed ANSI color codes | `tracing-subscriber` colors by default | Colors only when stderr is a terminal |
| `reqwest::RequestBuilder::query` not found | reqwest 0.13 moved `query` behind a feature | Parameter written into the URL |
| `task rust:check`: `cargo` not found | Homebrew's rustup is keg-only, and Task resolves commands with its own `PATH`, ignoring `env:` | `export PATH=...` inside the task script |
| A first verify draft had an egress target that could never fail | `10.244.0.1:80` times out even without policy | Replaced with the kubelet (`<node IP>:10250`) after testing every target without policy |

## Footprint

- Two idle sandboxes: the executor requests 100m CPU and 128 MiB, the relay 10m and 16 MiB.
- Kind worker node: about 0.8 GiB in use; control plane: about 1.0 GiB.
- Image: 38 MB unpacked, 11 MB compressed.
- Startup: a sandbox is Ready about 4 s after its pod is created.
