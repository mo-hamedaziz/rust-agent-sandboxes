# Getting started

The short version is in the [README](../README.md#quickstart). This page has the full requirements, every task, and what the checks print.

## Requirements

### Hardware

- **macOS on arm64** (aarch64), with enough memory for the 12 GiB Colima VM plus about 8 GB for the model while it is loaded (not needed [without a model](#without-a-model)); or
- **Linux on x86_64 or arm64** with Docker, and about 8 GiB free for the cluster (more for a model). Proven on an x86_64 runner without a model ([Linux hosts](#linux-hosts), [ADR-0038](decisions/0038-linux-and-published-images.md)).
- No nested virtualization on the development machine, so microVM runtimes are out of scope; **gVisor is the only sandbox runtime** ([ADR-0005](decisions/0005-gvisor-only-sandbox-runtime.md)).

### Software

On macOS:

| Tool | Purpose | Install |
|---|---|---|
| Colima | Docker runtime in a Linux VM (6 CPU / 12 GiB) | `brew install colima` |
| Docker CLI | Talks to Colima | `brew install docker` |
| kind (v0.33.0+) | Local Kubernetes cluster | `brew install kind` |
| kubectl, helm | Cluster and chart tooling | `brew install kubectl helm` |
| cilium CLI | Cilium status and checks | `brew install cilium-cli` |
| flux CLI | Flux install and artifact push | `brew install fluxcd/tap/flux` |
| task | Task runner (`Taskfile.yml`) | `brew install go-task` |
| jq, yq, zstd, openssl, nc | Scripting, gVisor unpacking, TLS checks (`nc` ships with macOS) | `brew install jq yq zstd openssl` |
| hubble CLI | Flow visibility (`task hubble:observe`) | `brew install hubble` |
| Ollama | Local model server, bound to `127.0.0.1` | `brew install ollama && brew services start ollama`, then `ollama pull qwen3.5:9b`. Not needed with `MODEL=none` |
| Rust toolchain (1.97.1, pinned in `rust/rust-toolchain.toml`) | Local checks (`task rust:check`); images build in Docker | `brew install rustup`; the pinned toolchain installs on first use (Homebrew's rustup is keg-only: `task rust:check` adds `/opt/homebrew/opt/rustup/bin` to `PATH`) |

On Linux, see [Linux hosts](#linux-hosts). Exact pinned versions are recorded in [docs/versions.md](versions.md).

### Linux hosts

- **Docker** runs natively (no Colima); `task check` checks that this user may use it.
- **The other tools:** `scripts/linux-tools.sh ~/.local/bin` installs kind, kubectl, helm, the cilium and hubble CLIs, flux, task and yq at the pinned versions, each checked by SHA-256. From the distribution: `jq`, `zstd`, `openssl`, `nc`, `curl`, Python 3.10+, Node.js, and `rustup` for the pinned toolchain.
- **Images:** `task up` pulls the released images from ghcr.io (amd64 or arm64, whichever the host is), through a local pull-through cache. It builds nothing.
- **A model (optional):** Ollama must listen on the host address, the `kind` network's gateway, and nowhere else. After the cluster exists (`task up MODEL=none` creates it), start it with `OLLAMA_HOST=$(scripts/host-address.sh):11434 ollama serve`, pull the model, then run `task up` again with the model. `scripts/linux-tools.sh DIR ollama` installs the pinned Ollama. On this address Ollama is reachable from every container on the `kind` network but not from the LAN ([security](security.md)).
- **Proof:** `gh workflow run linux-proof.yml -f ref=<full commit SHA>` runs `task up MODEL=none` on a free x86_64 runner, then `task model:probe` with a small model.

## Cost and resources

**$0.** Every component is free and open source, and the model runs locally. The only resources consumed are the host's own: about 1.6 GiB for the idle cluster, plus about 7.7 GB for the model while it is loaded (it unloads after 5 idle minutes) and 7.2 GB of disk for its weights.

## Commands

Commands appear here as each step lands.

```bash
colima start          # 6 CPU / 12 GiB profile
brew services start ollama && ollama pull qwen3.5:9b   # once: the model (7.6 GB)
task up               # Kind, registry, Cilium, gVisor, Flux, images, platform + apps, all checks and their summary (~6 min first run)
task verify           # rerun the gVisor + egress probe
task model:probe      # chat with the model from agent-control; check the loopback guard
task model:eval       # tool-calling smoke test on the host (MODEL=… RUNS=… to test another model)
task push:platform    # publish kubernetes/platform to the local registry; Flux applies it
task push:apps        # same for kubernetes/apps
task rust:check       # cargo fmt --check, clippy -D warnings, tests
task image:sandbox-worker   # build the image here (Colima or local Docker), push it to the local registry, pin it in kubernetes/apps
task images:pin-published SHA=abc1234   # pin the images publish-images.yml published for a commit (ghcr.io, amd64 + arm64)
task sandbox:verify   # check a warm sandbox: gVisor, token split, tools, dispatcher-only network, process limits (19)
task image:dispatcher # build, push and pin the dispatcher image
task dispatcher:verify   # sessions over MCP in gVisor, isolation, cleanup, TokenReview auth, network (28 checks)
task egress:verify    # the egress proxy and profiles: none by default, real pip/npm/git installs, TLS name, private addresses, byte cap, audit (27 checks)
task image:agent-loop # build, push and pin the agent-loop image
task agent:run        # the default scenario through agent-cli (PROMPT="..." for your own)
task agent:chat       # interactive session with the agent
agent-cli egress-profiles   # what a session may reach: none (default), packages, git
agent-cli workspaces push ./project proj   # copy a local folder into workspace proj (pull proj ./out: back out)
task ui               # the web UI in your browser (agent-cli ui: a local proxy that adds your token)
task access:verify    # who may use the agent loop, isolation, TLS and the Gateway (21 checks)
task ui:verify        # the web UI in headless Chromium: a live turn, its guards (13 checks; task ui:browser once)
task mcp:verify       # any MCP client: the Python MCP SDK and the MCP Inspector through agent-cli mcp, with an egress profile and --sync too (18 checks; task mcp:clients once)
task agent:verify     # the mode and model API, the demo with the real model, cleanup, ingress and egress of the loop (19 checks)
task sync:verify      # workspace sync: push and pull through the Gateway, links and paths outside refused, caps, owner only (21 checks)
task lifecycle:verify # claim expiry, replaced sandbox pods, orphan cleanup and durable sessions across an agent-loop restart (8)
task egress:control   # negative control: blocked, opened by a temporary policy, blocked again
task ops:verify       # quota and limits, the egress negative control, Hubble flow evidence (10)
task hubble:observe   # stream flows (ARGS='--namespace agent-sandboxes --verdict DROPPED')
task hubble:ui        # Hubble UI on http://127.0.0.1:12000
task cilium:upgrade   # apply kubernetes/cluster/cilium-values.yaml to the running Cilium
flux get kustomizations
task down             # delete the cluster (the registry and its data are kept)
```

Expected output of `task verify`:

```
PASS gvisor: guest kernel is gVisor (4.19.0-gvisor)
PASS dns: ClusterIP DNS reachable and allowed by policy
PASS egress: example.com blocked by NetworkPolicy
PASS egress: 1.1.1.1 blocked by NetworkPolicy
```

Expected output of `task model:probe`:

```
Ollama on 127.0.0.1:11434 only, model qwen3.5:9b present.
PASS ollama: reachable from agent-control
PASS chat: qwen3.5:9b answered from inside the cluster
PASS egress: example.com blocked in agent-control
PASS loopback: host loopback blocked outside agent-control
PASS control: DNS for external names still works from default
PASS control: example.com still reachable from default (guard is narrow)
```

Expected output of `task sandbox:verify`:

```
PASS warm pool: 2/2 sandboxes ready
PASS gvisor: runtimeClass gvisor, guest kernel 4.19.0-gvisor
PASS relay -> executor: tool call answered over the pod loopback
PASS executor: runs as uid 1001 and mounts no token
PASS executor: root filesystem is read-only
PASS relay: token audience agent-dispatcher, bound to pod sandbox-…
PASS tools: write, edit, read, glob, grep round trip in /workspace
PASS tools: paths outside /workspace rejected
PASS dns control: dispatcher name is answered (… NXDOMAIN)
PASS dns: other names refused by the DNS policy
PASS egress: internet blocked (rc=28)
PASS egress: host-loopback(Ollama) blocked (rc=28)
PASS egress: kubernetes-API blocked (rc=28)
PASS egress: kubelet blocked (rc=28)
```

Run `task` with no arguments to list every task.

## Without a model

The model is optional ([ADR-0033](decisions/0033-model-optional.md)). If you only want the sandboxes for an MCP client (your own agent, an IDE assistant, a script), skip Ollama:

```bash
task up MODEL=none
```

- Ollama is not needed and not called: no model download, and about 8 GB less memory in use. The cluster (the 12 GiB Colima VM) is the same.
- The agent loop still runs as the authenticated front door: MCP clients, the web UI, the session and workspace lists. A new session or a message gets `503` "no model configured" at once, and the web UI shows a notice instead of its prompt forms. Scheduled runs need a model, so they fail the same way.
- `task up` runs every check that does not need a model turn, and ends with a summary such as `Checks: 204 in all: 152 passed, 0 failed, 52 skipped`. Each skipped group is listed with its reason; nothing is left out silently.
- To switch modes on a running cluster, run `task flux:bootstrap MODEL=none` (or `MODEL=qwen3.5:9b`): Flux restarts the agent loop with the new setting.

The release gate always runs the full mode (`task down && task up`).

## Another model server

The agent loop speaks Ollama's native API by default. With `MODEL_API=openai` it speaks the OpenAI chat-completions API with tools instead, which vLLM, LM Studio, llama.cpp's server, Ollama's own `/v1` and most hosted providers serve ([ADR-0039](decisions/0039-openai-compatible-model-api.md)):

```bash
task up MODEL_API=openai                         # the same Ollama, through its /v1 endpoint
task flux:bootstrap MODEL_API=openai MODEL=…  MODEL_URL=http://…/v1   # switch a running cluster
task flux:bootstrap MODEL_API=ollama             # back to the native API
```

- **`MODEL_URL`** is the API base up to and including `/v1`; empty means the in-cluster Ollama.
- **`MODEL_REASONING_EFFORT`** (default `none`, which turns thinking off on Ollama) is sent with `openai` only. Set it empty (`MODEL_REASONING_EFFORT=`) for a server that refuses it.
- **A key:** `kubectl -n agent-control create secret generic model-api-key --from-literal=api-key=…`, then `kubectl -n agent-control rollout restart deploy/agent-loop`. The startup line shows only `model_api_key="set"`.
- **The agent loop may reach only Ollama** (`agent-control-egress`). Another server in the cluster or on the internet needs a deliberate egress rule. An `https` server also needs its CA bundle mounted and named in `MODEL_CA_FILE`: the images trust no certificate by default. A hosted provider costs money, and prompts and command output leave the machine ([security](security.md)).

## Use it from an MCP client

Any MCP client can use the sandboxes, in either mode ([ADR-0031](decisions/0031-mcp-for-any-client.md)). Each MCP session gets its own gVisor sandbox with six tools (`bash`, `read`, `write`, `edit`, `glob`, `grep`) under your identity, and releases it when the client ends the session. A named workspace keeps its files for the next session. There are two ways in.

**stdio, through `agent-cli mcp`** (works with every MCP client). Build it once with `task agent:cli`, then add it to the client's configuration. Most clients read this `mcpServers` format; use the absolute path to `agent-cli` if the client does not inherit your shell's `PATH`:

```json
{ "mcpServers": { "sandbox": { "command": "agent-cli", "args": ["mcp", "--workspace", "notes"] } } }
```

`agent-cli mcp` fetches and renews your token, trusts only the in-cluster CA, and sends `DELETE` when the client closes it. `--user NAME` picks another person's service account in `agent-users` (default `owner`); leave out `--workspace` for a throwaway sandbox. Add `--sync DIR` (with `--workspace`) to copy a local folder into the workspace before the client starts: `"args": ["mcp", "--workspace", "notes", "--sync", "/path/to/project"]` (see [Copy files in and out](#copy-files-in-and-out)).

**Streamable HTTP, direct** (for clients that let you set a header and a CA):

| Setting | Value |
|---|---|
| URL | `https://agents.localhost:8443/v1/mcp`, optionally `?workspace=NAME` (`agents.localhost` resolves to `127.0.0.1`; if your client does not resolve it, map it there) |
| Header | `Authorization: Bearer <token>`, from `kubectl create token owner -n agent-users --audience agent-loop --duration 1h` |
| CA | `kubectl -n agent-control get configmap in-cluster-ca -o jsonpath='{.data.ca\.crt}' > in-cluster-ca.crt` |

The token lasts an hour: the client has to be given a new one after that, which `agent-cli mcp` does by itself. A sandbox has no network unless the session asks for an egress profile: `agent-cli mcp --egress packages`, or `?egress=packages` on the URL (see [Network for a session](#network-for-a-session)).

## Copy files in and out

A named workspace can be filled from a local folder, and its files copied back out ([ADR-0036](decisions/0036-workspace-sync.md)):

```bash
agent-cli workspaces push ./project proj --exclude node_modules --exclude target   # creates proj if needed
agent-cli chat --workspace proj              # or: agent-cli mcp --workspace proj, the web UI, ...
agent-cli workspaces pull proj ./project-out --exclude venv
agent-cli mcp --workspace proj --sync ./project   # push, then serve MCP on stdio
```

- **Merge:** files are overwritten by their namesakes; other files stay, in the workspace and in the local folder. Nothing is deleted.
- **What travels:** regular files and directories, with their executable bit and modification time. Links and special files are skipped and listed; owners are not kept.
- **Never outside the folder:** paths that climb out (`..`) or are absolute are refused, and nothing is written through a link already in the destination. An archive that breaks a rule writes nothing.
- **Caps:** 8 MiB compressed, 128 MiB of files, 10,000 files and directories. Use `--exclude GLOB` (repeatable, relative to the folder: `venv`, `**/node_modules`, `*.pyc`) to leave out dependencies and build outputs.
- **Yours only:** another person's workspace is not found (pull) or refused (push), and a workspace a session holds is refused until the session ends.
- Each push or pull starts a sandbox on the workspace for a few seconds, without network.

Over HTTP: `PUT /v1/workspaces/NAME/files` with a gzip-compressed tar (`content-type: application/gzip`), and `GET /v1/workspaces/NAME/files?exclude=GLOB`.

## Network for a session

Every session has an **egress profile** ([ADR-0035](decisions/0035-egress-profiles.md)): what its sandbox may reach on the internet, through the egress proxy. The default is `none`, no network.

| Profile | Hosts | Cap per session |
|---|---|---|
| `none` | none | — |
| `packages` | PyPI (`pypi.org`, `files.pythonhosted.org`), npm (`registry.npmjs.org`), crates.io (`crates.io`, `index.crates.io`, `static.crates.io`), Go modules (`proxy.golang.org`, `sum.golang.org`) | 1 GiB |
| `git` | `github.com`, `gitlab.com` (git over https) | 512 MiB |

```bash
agent-cli egress-profiles                                   # list them
agent-cli run --egress packages "Install six with pip in a venv and print its version"
agent-cli chat --egress git                                 # clone from GitHub inside the session
agent-cli mcp --egress packages                             # an MCP client's sandbox, with PyPI and npm
```

In the web UI, pick the profile in the "Network" list of the new-session form. Over HTTP, add `"egress": "packages"` to `POST /v1/sessions`, or `?egress=packages` to the MCP URL (or the `x-sandbox-egress` header on `initialize`).

Inside the sandbox, `git`, `python3` (use a venv: `python3 -m venv venv && venv/bin/pip install …`), `node` and `npm` use the proxy without any setup. Every connection is logged by the proxy (`kubectl -n agent-egress logs deploy/egress-proxy`). The profiles live in ConfigMap `egress-profiles` ([`kubernetes/apps/agent-sandboxes/egress-profiles.yaml`](../kubernetes/apps/agent-sandboxes/egress-profiles.yaml)); a change reaches running sessions within about a minute.

## The demo recording

In 101 seconds, recorded live on v0.10.0. In the terminal:
- the warm pool of gVisor sandboxes;
- `task agent:run`: `agent-cli` reaches the agent loop through the Gateway on `127.0.0.1:8443` (TLS) with a 1-hour Kubernetes token; qwen3.5:9b runs `uname`, `dmesg` and `curl` in a sandbox, sees the gVisor kernel and the network refused by the egress proxy (`CONNECT tunnel failed, response 403`: the session has no egress profile), and explains both;
- that sandbox released and the pool refilled;
- `task egress:control`: blocked, opened by a temporary policy, blocked again.

Then in a browser, through `task ui`:
- a session started from the form on the named workspace `demo`, with the network profile `none`, its tool calls and answer arriving live;
- the workspaces, scheduled runs and session pages.

The [GIF](demo/demo.gif) and the [MP4 version](demo/demo.mp4) are in `docs/demo/`. Re-record it with `task demo:record` (cluster up; needs `vhs`, `ffmpeg` and the Playwright venv from `task ui:browser`). It records the terminal part from [`docs/demo/demo.tape`](demo/demo.tape) and the browser part from [`docs/demo/ui-demo.py`](demo/ui-demo.py), then joins them.
