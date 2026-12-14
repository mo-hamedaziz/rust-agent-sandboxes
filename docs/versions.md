# Pinned versions

Every external component is pinned. This file records the pin, where it is set and why that version was chosen. Update it on every bump, together with a changelog entry.

## Cluster and platform (step 1)

| Component | Version | Pinned in | Reason |
|---|---|---|---|
| Colima | Local install, `vz`, 6 CPU / 12 GiB | `~/.colima/default/colima.yaml` | Existing profile; enough for 2 nodes + platform (~1.6 GiB used at idle) |
| Docker engine (in Colima) | 29.2.1 | Colima | |
| kind (CLI) | v0.33.0 | Local install (Homebrew) | Upgraded from v0.31.0 so the default node image is Kubernetes 1.37 |
| Kind node image | `kindest/node:v1.37.0@sha256:a1ed56cfb0e7b93589bdf97c8cd566405a265939e3620fc4f5de89adff580ae5` | `kubernetes/cluster/kind-config.yaml` | kind v0.33.0 default; containerd 2.3.4 inside |
| Cilium | 1.20.1 | `Taskfile.yml` (`CILIUM_VERSION`) | Works with gVisor given `socketLB.hostNamespaceOnly` |
| cilium CLI | v0.20.3 | Local install | |
| gVisor | release-20261102.0; sha512 aarch64 `e829ca32…a7d2e`, x86_64 `3c400f72…3c0c1` | `Taskfile.yml` | Ships as `gvisor.tar.zstd` |
| Flux (controllers and CLI) | v2.10.1 | `Taskfile.yml` (`FLUX_VERSION`) | Current CLI |
| Local registry | `registry@sha256:82f6ff4a7f982960c8aa51617fea3aabc485df6e55cce80d22deb1de36f1bc3c` (`registry:3`) | `Taskfile.yml` (`REGISTRY_IMAGE`) | Distribution v3 |
| agent-sandbox controller + extensions | v1.0.1; controller `registry.k8s.io/agent-sandbox/agent-sandbox-controller@sha256:e1787f95cda406e2d81322e8637b6dfa2d77514fbbd0536a872b8e5d409b7154` | `kubernetes/platform/agent-sandbox.yaml` | Version `cma-sandboxes` 0.1.0 was validated on. v1.0.12 exists but is untested with the chart |
| Probe image | `busybox@sha256:a7dbc319b1438115a207e11930dc4bb3e643dcb3ec0bdd694bb36cd8fad289ec` | `kubernetes/verify/probe.yaml` | |
| task | 3.54.0 | Local install | |

## Model (step 2)

| Component | Version | Pinned in | Reason |
|---|---|---|---|
| Ollama | 0.40.18 (Homebrew service, `127.0.0.1:11434`, `OLLAMA_FLASH_ATTENTION=1`, `OLLAMA_KV_CACHE_TYPE=q8_0` from the formula's service) | Local install | Current release; the MLX backend runs `qwen3.5` on the GPU |
| Local model | `qwen3.5:9b`, Ollama ID `d63f830f28d5`, manifest sha256 `80bf5246d9d1ad418cce10169bb1c61a030e4c62da402274ca1ed569efd76e36`, 7.6 GB | `Taskfile.yml` (`MODEL`) | 60/60 on the tool-calling test and fastest of the candidates ([step 2](steps/02-model.md)) |
| Model probe image | Same busybox digest as step 1 | `kubernetes/verify/model-probe.yaml` | |

Tested and removed: `gemma4:12b` (27/30), `ministral-3:8b` (60/60, slower).

The Ollama registry tag `qwen3.5:9b` can move. To check the local copy against this pin, run `shasum -a 256 ~/.ollama/models/manifests/registry.ollama.ai/library/qwen3.5/9b`.

## Sandboxes (step 3)

| Component | Version | Pinned in | Reason |
|---|---|---|---|
| Rust toolchain | 1.97.1 (`stable` on the host, with clippy and rustfmt) | `rust/rust-toolchain.toml` | Current stable; same version as the build image |
| Build image | `rust:1.97.1-alpine@sha256:3c38f3f82c2f3d73da3b38e18d279393a04cb43ddded0e35088a8c3324d40900` | `rust/Dockerfile` | Native arm64 musl build in Colima ([ADR-0013](decisions/0013-images-built-in-colima-pinned-by-digest.md)) |
| Runtime base image | `alpine:3.24@sha256:f59abe656b692d901e184be3445e084786602108599d2a51d229c0f5a48c71bf` (3.24.4) | `rust/Dockerfile` | Small, has `bash` and coreutils as packages |
| Runtime packages | bash 5.3.9-r1, coreutils 9.11-r0, curl 8.23.0-r0, findutils 4.10.0-r1, grep 3.12-r0, sed 4.9-r2, tini 0.19.0-r3 | Not pinned (installed at build time; recorded here) | Shell tools for the `bash` tool; `tini` reaps orphaned processes |
| `sandbox-worker` image | Digest in `kubernetes/apps/kustomization.yaml` (`images:`), written by `task image:sandbox-worker` | `kubernetes/apps/kustomization.yaml` | Rebuilt per change; the commit records the digest that runs |
| Crates | tokio 1.54.1, reqwest 0.13.5 (no TLS, JSON only), serde 1.0.229, serde_json 1.0.154, clap 4.6.10, regex 1.13.2, globset 0.4.22, walkdir 2.5.1, tracing 0.1.44, tracing-subscriber 0.3.23, anyhow 1.0.105, libc 0.2.191; tests: axum 0.8.9, tempfile 3.27.0 | `rust/Cargo.lock` | Latest at the time; `cargo build --locked` in the image |
| agent-sandbox API | `extensions.agents.x-k8s.io/v1beta1` (`SandboxTemplate`, `SandboxWarmPool`) | `kubernetes/apps/agent-sandboxes/` | Served by the v1.0.1 controller from step 1 |

## Dispatcher (step 4)

| Component | Version | Pinned in | Reason |
|---|---|---|---|
| rmcp | 3.12.0 (features `server`, `client`, Streamable HTTP server and reqwest client) | `rust/Cargo.lock` | Official Rust MCP SDK; serves MCP `2026-07-28` (stateless) and legacy `initialize` clients |
| kube | 5.2.0 (features `client`, `rustls-tls`, `ring`; no defaults) | `rust/Cargo.lock` | TokenReview and SandboxClaims; `ring` is the rustls crypto provider |
| k8s-openapi | 0.29.0 (feature `latest`) | `rust/Cargo.lock` | Kubernetes API types (TokenReview) |
| axum | 0.8.9 | `rust/Cargo.lock` | Both HTTP APIs |
| Others | tower 0.5.3, tokio-util 0.7.20, uuid 1.29.3, thiserror 2.0.21, reqwest 0.13.5, rustls 0.23.46, ring 0.17.14 | `rust/Cargo.lock` | |
| `dispatcher` image | `scratch` + static binary (19 MB); digest in `kubernetes/apps/kustomization.yaml` | `rust/Dockerfile` (target `dispatcher`), `task image:dispatcher` | No base image to patch; needs no system certificates (in-cluster CA) |

## Agent loop and CLI (step 5)

| Component | Version | Pinned in | Reason |
|---|---|---|---|
| Crates | Same as above, plus futures-util 0.3.34 and tokio-stream 0.1.19 (SSE) | `rust/Cargo.lock` | |
| `agent-loop` image | `scratch` + static binary (8.5 MB); digest in `kubernetes/apps/kustomization.yaml` | `rust/Dockerfile` (target `agent-loop`), `task image:agent-loop` | |
| `agent-cli` image | `scratch` + static binary (3.3 MB); digest in `kubernetes/apps/kustomization.yaml` | `rust/Dockerfile` (target `agent-cli`), `task image:agent-cli` | Scheduled runs (step 7b) |
| `agent-cli` | Built on the host from the workspace (`task agent:cli`) | `rust/Cargo.lock` | Not packaged |
| Model in the agent loop | `MODEL=qwen3.5:9b` in `kubernetes/apps/agent-control/agent-loop.yaml` | Must match `MODEL` in `Taskfile.yml` | |

## Operations (step 6)

| Component | Version | Pinned in | Reason |
|---|---|---|---|
| Hubble relay | `quay.io/cilium/hubble-relay:v1.20.1` (from the Cilium 1.20.1 chart) | `kubernetes/cluster/cilium-values.yaml` (`hubble.relay.enabled`) | Same chart as Cilium |
| Hubble UI | `quay.io/cilium/hubble-ui:v0.13.5`, `hubble-ui-backend:v0.13.5` (from the chart) | `kubernetes/cluster/cilium-values.yaml` (`hubble.ui.enabled`) | |
| hubble CLI | 1.20.4 | Local install (Homebrew) | Matches Cilium 1.20 |
| jiff | 0.2.46, no default features | `rust/Cargo.lock` | Timestamps for claim `shutdownTime`; 1.0's defaults do not resolve |

## Process limits (v0.1.1)

| Setting | Value | Set in | Reason |
|---|---|---|---|
| Kubelet `podPidsLimit` | 2048 | `kubernetes/cluster/kind-config.yaml` (`KubeletConfiguration` patch) | Host-level backstop; a sandbox at its limit uses about 600 host PIDs |
| `MAX_PROCS` (`RLIMIT_NPROC` for commands) | 256 | `kubernetes/apps/agent-sandboxes/sandbox-template.yaml` | Below what the 512 MiB executor limit can hold (about 1 MiB per guest process) |
| `SWEEP_USER_PROCESSES` | `true` in the template, `false` by default | Same | Kills processes that escaped a command |
| Workspace version | 0.1.1 | `rust/Cargo.toml` | All three images rebuilt |

## Workspaces, scheduled runs, encryption (step 7)

| Component | Version | Pinned in | Reason |
|---|---|---|---|
| Workspace storage | `standard` StorageClass (`rancher.io/local-path`, Kind's default), 1Gi per PVC | `rust/crates/dispatcher/src/sandboxes.rs` | Built into Kind; reclaim policy `Delete` ([ADR-0021](decisions/0021-named-workspaces-on-lent-pvcs.md)) |
| cert-manager | Helm chart `v1.21.3` (jetstack), CRDs from the chart | `kubernetes/platform/cert-manager.yaml` | Latest release at the time; in-cluster CA and the dispatcher's certificate ([ADR-0023](decisions/0023-tls-to-the-dispatcher.md)) |
| trust-manager | Helm chart `v0.26.0` (jetstack), `defaultPackage` off | `kubernetes/platform/cert-manager.yaml` | Latest release at the time; publishes the CA bundle; `trust.cert-manager.io/v1alpha1` `Bundle` |
| rustls | 0.23.46 (`ring`, `std`, `tls12`); `tokio-rustls` 0.26.6 | `rust/Cargo.lock` | The provider kube-rs already uses; one provider for the whole workspace |
| reqwest TLS | feature `rustls-no-provider` (0.13.5) | crate manifests | No aws-lc-rs build; trust is always explicit (`tls_certs_only`) |
| rcgen (tests only) | 0.14.10 (`ring`, `pem`) | `rust/crates/dispatcher/Cargo.toml` | Test CA and certificates for the TLS integration test |
| `agent-cli` image | see the `agent-cli` row above | | |

## Release v0.2.0

| Component | Version | Pinned in | Reason |
|---|---|---|---|
| Workspace version | 0.2.0 | `rust/Cargo.toml` (and each path dependency's `version`) | All four images rebuilt |
| Workspace version (v0.2.1) | 0.2.1 | same | All four images rebuilt; `read` tool change |
| Workspace version (v0.3.0) | 0.3.0 | same | All four images rebuilt; step 8 |
| Workspace version (v0.3.1) | 0.3.1 | same | All four images rebuilt; the `agent-cli ui` retry |

## Access (step 8)

| Component | Version | Pinned in | Reason |
|---|---|---|---|
| Gateway API CRDs | v1.6.3, standard channel (gatewayclasses, gateways, httproutes, referencegrants, grpcroutes, backendtlspolicies, tlsroutes) | `Taskfile.yml` (`GATEWAY_API_VERSION`) | The version the Cilium 1.20 docs name; TLSRoute is `v1` there |
| Cilium Gateway API | `gatewayAPI.enabled`, `hostNetwork` on the node labelled `agents.rust-agent-sandboxes/gateway` | `kubernetes/cluster/cilium-values.yaml` | Envoy on the node's port 8443, mapped by Kind to `127.0.0.1:8443` ([ADR-0026](decisions/0026-gateway-on-loopback.md)) |
| quay.io pull-through cache | Same `registry` image digest as the local registry, `REGISTRY_PROXY_REMOTEURL=https://quay.io` | `Taskfile.yml` (`QUAY_CACHE_NAME`) | [ADR-0029](decisions/0029-quay-pull-through-cache.md) |
| rusqlite | 0.37.0 (feature `bundled`: SQLite compiled in) | `rust/Cargo.lock` | Durable sessions in a static `scratch` binary ([ADR-0027](decisions/0027-durable-sessions.md)) |
| maud | 0.27.0 | `rust/Cargo.lock` | Server-rendered UI, escaped by default ([ADR-0028](decisions/0028-web-ui.md)) |
| Playwright (tests only) | 1.60.0, Chromium, in `~/.cache/rust-agent-sandboxes/ui-test-venv` | `Taskfile.yml` (`ui:browser`) | Same version as the diagram tooling |

## Interoperability (step 9)

| Component | Version | Pinned in | Reason |
|---|---|---|---|
| Python MCP SDK (tests only) | `mcp` 2.3.0, Python 3.14 (Homebrew), in `~/.cache/rust-agent-sandboxes/mcp-test-venv` | `Taskfile.yml` (`mcp:clients`) | The official SDK as a stock MCP client; it needs Python 3.10 or newer |
| MCP Inspector (tests only) | `@modelcontextprotocol/inspector` 2.17.0, run with `npx` | `scripts/mcp-verify.sh` | A second stock client (its CLI mode); needs Node.js |
| Workspace version (v0.4.0) | 0.4.0 | `rust/Cargo.toml` | All four images rebuilt |

## Model optional (step 10)

| Component | Version | Pinned in | Reason |
|---|---|---|---|
| Workspace version (v0.5.0) | 0.5.0 | `rust/Cargo.toml` | All four images rebuilt |

## Egress proxy (step 11)

| Component | Version | Pinned in | Reason |
|---|---|---|---|
| `egress-proxy` image | `localhost:5001/rust-agent-sandboxes/egress-proxy@sha256:…` | `kubernetes/apps/kustomization.yaml` | New: the sandboxes' only way out ([ADR-0034](decisions/0034-egress-proxy.md)); `scratch` base, no system certificates |
| `tokio-rustls`, `rustls` in `sandbox-worker` | 0.26.6, 0.23.46 | `rust/crates/sandbox-worker/Cargo.toml` | The relay's TLS client to the egress proxy; same versions as the dispatcher |
| Workspace version (v0.6.0) | 0.6.0 | `rust/Cargo.toml` | All five images rebuilt |

## Egress profiles (step 12)

| Component | Version | Pinned in | Reason |
|---|---|---|---|
| `git`, `python3` + `py3-pip`, `nodejs` + `npm` in the sandbox image | Alpine 3.24 packages at build time (git 2.54.1, Python 3.14.11, pip 26.3, Node.js 24.22.3, npm 11.12.1 in the v0.7.0 image) | `rust/Dockerfile` (recorded, not pinned, like the other Alpine packages) | Tools for the `packages` and `git` profiles ([ADR-0035](decisions/0035-egress-profiles.md)); image 230 MB |
| Workspace version (v0.7.0) | 0.7.0 | `rust/Cargo.toml` | All five images rebuilt |

## Workspace sync (step 13)

| Component | Version | Pinned in | Reason |
|---|---|---|---|
| `tar` (default features off: no extended attributes) | 0.4.46 | `rust/crates/sandbox-protocol/Cargo.toml` | Reads and writes the workspace archives ([ADR-0036](decisions/0036-workspace-sync.md)); MIT or Apache-2.0 |
| `flate2` (pure-Rust `miniz_oxide` 0.9.1 back end) | 1.1.11 | `rust/crates/sandbox-protocol/Cargo.toml` | gzip for the archives, no C library in the `scratch` images |
| `base64` | 0.22.1 | `rust/crates/sandbox-protocol/Cargo.toml` | Archives inside the JSON of tool calls; the version already in the lock file (0.23 would add a second copy) |
| `globset`, `walkdir`, `libc` in `sandbox-protocol` | 0.4.22, 2.5.1, 0.2.191 | `rust/crates/sandbox-protocol/Cargo.toml` | `--exclude` patterns, walking the folder, `O_NOFOLLOW`; the versions `sandbox-worker` already uses |
| `reqwest` feature `query` in `dispatcher` and `agent-protocol` | 0.13.5 | their `Cargo.toml` | `?exclude=` on a pull |
| Workspace version (v0.8.0) | 0.8.0 | `rust/Cargo.toml` | All five images rebuilt |

## Linux and published images (step 14)

| Component | Version | Pinned in | Reason |
|---|---|---|---|
| Released images | `ghcr.io/mo-hamedaziz/rust-agent-sandboxes/<name>`, multi-arch index (`linux/amd64`, `linux/arm64`) by digest | `kubernetes/apps/kustomization.yaml`, written by `task images:pin-published` | Built by `publish-images.yml` on native runners ([ADR-0038](decisions/0038-linux-and-published-images.md)) |
| ghcr.io pull-through cache | Same `registry:3` digest as the local registry | `Taskfile.yml` (`GHCR_CACHE_NAME`) | Like the quay.io cache ([ADR-0029](decisions/0029-quay-pull-through-cache.md)) |
| Linux tools: kind, kubectl, helm, cilium CLI, hubble CLI, flux, task, yq | v0.33.0, v1.37.0, v4.1.4, v0.20.3, v1.20.4, v2.10.1, v3.54.0, v4.54.3; SHA-256 for amd64 and arm64 | `scripts/linux-tools.sh` | The versions used on the macOS host; kubectl matches the cluster's 1.37 |
| Ollama on Linux | v0.40.18, `ollama-linux-{amd64,arm64}.tar.zst` by SHA-256 | `scripts/linux-tools.sh` (`ollama`) | Same release as the host |
| Probe model on the Linux runner | `qwen3:0.6b` (workflow input `probe_model`) | `.github/workflows/linux-proof.yml` | About 0.5 GB, enough to answer `task model:probe` on a CPU |
| Runners | `ubuntu-24.04` (x86_64), `ubuntu-24.04-arm` (arm64) | `.github/workflows/` | Free for public repositories |
| `actions/checkout` | v7.0.1, `3d3c42e5aac5ba805825da76410c181273ba90b1` | `.github/workflows/` | Pinned by commit |
| `actions/setup-node` | v7.2.0, `8fccf151e3ba8038c300f83b40c8fd1e94f9c5ce`; Node.js 24 | `.github/workflows/linux-proof.yml` | The MCP Inspector runs through `npx` |
| `actions/upload-artifact` | v7.0.2, `cf430e030ddbb5b0abf93d22962f4752f3646cd9` | `.github/workflows/linux-proof.yml` | Keeps the checks' log |
| Workspace version (v0.9.0) | 0.9.0 | `rust/Cargo.toml` | All five images rebuilt and published |

## OpenAI-compatible model API (step 15)

| Component | Version | Pinned in | Reason |
|---|---|---|---|
| Model API | `MODEL_API=ollama` (default) or `openai`; `MODEL_REASONING_EFFORT=none` by default | `Taskfile.yml`, `kubernetes/apps/agent-control/agent-loop.yaml` | No new crate: the OpenAI dialect uses the existing `reqwest` and `serde_json` ([ADR-0039](decisions/0039-openai-compatible-model-api.md)) |
| Workspace version (v0.10.0) | 0.10.0 | `rust/Cargo.toml` | All five images rebuilt and published |

## Later steps

| Component | Version | Pinned in | Reason |
|---|---|---|---|

## Dropped

Pins from the Claude Managed Agents plan, dropped by [ADR-0008](decisions/0008-free-local-model.md). Kept for reference.

| Component | Version |
|---|---|
| `cma-sandboxes` chart | 0.1.0 |
| `cma-dispatcher` image | `sha256:237ec7884552a7c077b013e489e0ffa9a2bd8b4e863c07579f722d179a052a6e` |
| `cma-sandbox` image | `sha256:d686b816635367985352f25a28801d89a1953d0b1beff347b1a6e14e77b11956` |
| `ant` CLI | 2.12.1 |
| Claude model | `claude-haiku-5-5` |
