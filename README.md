# rust-agent-sandboxes

[![License: Apache-2.0](https://img.shields.io/badge/license-Apache--2.0-blue.svg)](LICENSE)
[![Rust 1.97](https://img.shields.io/badge/rust-1.97-orange.svg)](rust/rust-toolchain.toml)
[![Kubernetes 1.37](https://img.shields.io/badge/kubernetes-1.37-326ce5.svg)](docs/versions.md)

**A coding agent whose commands run in gVisor-sandboxed pods on a local Kubernetes (Kind) cluster, driven by a free local model and a Rust runtime. Total cost: $0.**

An agent has two halves: the **loop** (the model decides what to do next) and the **tools** (commands that actually run). The tools are the dangerous half, because the model writes the commands. This project runs that half in isolation: every session gets its own gVisor sandbox that can reach nothing but the dispatcher that feeds it work.

Its sandbox trust model follows Claude Managed Agents' self-hosted sandboxes, with Anthropic's hosted half (the model, the agent loop, the work queue, the dispatcher) replaced by a local model and Rust services ([comparison](docs/comparison.md)). It is a proof of concept for learning and demonstration, not a production platform.

![Demo: the warm pool, the agent running uname, dmesg and curl in a gVisor sandbox, the pool refilled, the egress negative control, then the web UI: a session started on a named workspace running live, the workspaces, scheduled runs and session pages](docs/demo/demo.gif)

<sub>101 seconds, recorded live on v0.10.0: the agent runs `uname`, `dmesg` and `curl` in a sandbox, sees the gVisor kernel and the network refused by the egress proxy, then the same in the web UI. [What it shows, and the MP4](docs/getting-started.md#the-demo-recording).</sub>

## Features

- **One gVisor pod per session**, taken from a pre-warmed pool through the [agent-sandbox](https://github.com/kubernetes-sigs/agent-sandbox) CRDs.
- **Sandboxes reach the dispatcher and the egress proxy, nothing else**: no direct internet, no model, no Kubernetes API (Cilium). The egress proxy lets a session reach the hosts of its **egress profile** only, with a byte cap and an audit line per connection: `none` by default, or `packages` (PyPI, npm, crates.io, Go) or `git` (GitHub, GitLab), chosen per session ([details](docs/getting-started.md#network-for-a-session)).
- **A free local model**: `qwen3.5:9b` on Ollama, reachable only from the agent loop. Nothing leaves the machine. Optional: `task up MODEL=none` runs everything for MCP clients only, and `MODEL_API=openai` talks to any OpenAI-compatible server instead (vLLM, LM Studio, llama.cpp, hosted providers).
- **Rust services**: the agent loop, the dispatcher, the sandbox worker and `agent-cli`.
- **Any MCP client** can use the sandboxes through `agent-cli mcp`, under the same identity and rules.
- **Named workspaces** that later sessions continue, **scheduled runs** from a CronJob, and **durable sessions** that survive a restart.
- **Workspaces from a local folder**: `agent-cli workspaces push DIR NAME` copies a folder into a named workspace and `pull NAME DIR` copies it back, without links or paths outside the folder ([details](docs/getting-started.md#copy-files-in-and-out)).
- **Identity from Kubernetes**: no API keys. Every caller proves who they are with a short-lived service-account token, sessions belong to the person who started them, and every hop that carries a token is TLS from an in-cluster CA.
- **A web UI** and an API at `https://agents.localhost:8443`, through a Gateway bound to this machine only.
- **Declarative**: Flux reconciles the cluster from a local OCI registry, and every version is pinned. The images are published on ghcr.io for amd64 and arm64, so `task up` pulls them instead of building.
- **255 automated checks** (on Linux too, proven on x86_64), each shown able to fail; a model-free run lists what it skips.

## How it works

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/diagrams/svg/overview-dark.svg">
  <img alt="Runtime and trust zones: agent-cli and Ollama on the host, agent-loop and scheduled runs in agent-control (reached through a loopback Gateway), dispatcher (TLS) and the gVisor sandbox pod in agent-sandboxes; the sandbox's egress is a TLS long-poll to the dispatcher and the egress proxy in agent-egress, which reaches allow-listed hosts only; direct internet is blocked." src="docs/diagrams/svg/overview.svg" width="832">
</picture>

1. `agent-cli`, the web UI or an MCP client reaches the **agent loop** through the Gateway with a 1-hour token.
2. The agent loop asks the **dispatcher** for a sandbox; the warm pool hands over a ready gVisor pod.
3. The **model** (Ollama on the host) decides what to run; the agent loop sends each tool call to the dispatcher over **MCP**.
4. The **sandbox** long-polls the dispatcher over TLS, runs the tool in `/workspace`, and posts the result back.
5. When the session goes idle, its sandbox is released; the session is stored and continues on a new sandbox later.

Two rules hold throughout: the component that talks to the model never runs model-written commands, and the component that runs model-written commands can reach nothing but the dispatcher. Details: [architecture](docs/architecture.md), [security model](docs/security.md).

## Quickstart

Requirements: **macOS on arm64** (aarch64) with room for a 12 GiB Colima VM plus about 8 GB for the model, or **Linux on x86_64 or arm64** with Docker; and these tools: Docker CLI (and Colima on macOS), kind, kubectl, helm, cilium, flux, task, jq, yq, zstd, openssl, hubble, Ollama and rustup. The [getting-started guide](docs/getting-started.md) has the install commands, the [Linux notes](docs/getting-started.md#linux-hosts) and every task.

```bash
colima start                                            # 6 CPU / 12 GiB profile
brew services start ollama && ollama pull qwen3.5:9b    # the model, once (7.6 GB)
task up              # cluster, registry, Cilium, gVisor, Flux, images, platform, apps, all checks
task up MODEL=none   # or: no model, no Ollama; for MCP clients only (skips the checks that need a model)
task agent:run       # the default scenario: uname, dmesg and a curl that must fail
task agent:chat      # an interactive session (EGRESS=packages: with pip and npm)
task ui              # the web UI in your browser
task down            # delete the cluster
```

Any MCP client can use the sandboxes, with or without the local model; each client run gets its own sandbox and releases it on exit ([details](docs/getting-started.md#use-it-from-an-mcp-client)):

```json
{ "mcpServers": { "sandbox": { "command": "agent-cli", "args": ["mcp", "--workspace", "notes"] } } }
```

## Status

**[v0.10.0](CHANGELOG.md#0100---2026-12-14)**: roadmap steps 0–15 are done and the runtime works end to end, with or without a model, on macOS (arm64, Colima) and Linux (x86_64, arm64); `task up` pulls the released images from ghcr.io, and the agent loop speaks Ollama's API or any OpenAI-compatible one. Sandboxes have no network unless a session picks an egress profile (`packages`, `git`), and a local folder can be copied into a workspace and back. No planned step remains; the [roadmap](docs/roadmap.md) lists later improvements, and the [changelog](CHANGELOG.md) every change.

## Documentation

| | |
|---|---|
| [Getting started](docs/getting-started.md) | Requirements, cost, every task and what the checks print |
| [Architecture](docs/architecture.md) | Trust zones, session lifecycle, components, network policies |
| [Security model](docs/security.md) | Credentials and trust, known limitations |
| [Comparison](docs/comparison.md) | How the project differs from Claude Managed Agents |
| [Roadmap](docs/roadmap.md) | Status, steps, later improvements |
| [Releasing](docs/releasing.md) | Versioning, release process, list of releases |
| [Decisions](docs/decisions/) | Architecture decision records (ADRs) |
| [All documentation](docs/README.md) | The full map, including step logs, versions and diagrams |

## Contributing

Issues and pull requests are welcome. [CONTRIBUTING.md](CONTRIBUTING.md) covers the development setup, the checks a change must pass, the conventions and the repository layout.

## License

[Apache License 2.0](LICENSE) ([ADR-0016](docs/decisions/0016-apache-2.0-license.md)). Every file is original work ([ADR-0032](docs/decisions/0032-original-work-only.md)); [NOTICE.md](NOTICE.md) holds the copyright line.
