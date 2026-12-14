# Contributing

Thanks for your interest. This is a proof of concept for learning and demonstration; issues and pull requests are welcome.

## Before you start

- Read the [README](README.md), then [docs/architecture.md](docs/architecture.md) and [docs/security.md](docs/security.md): the design rests on a few trust rules that every change must keep.
- For anything larger than a fix, open an issue first, so the design can be agreed before the code.

## Development setup

Follow [docs/getting-started.md](docs/getting-started.md) to install the tools and bring the cluster up with `task up`. Then:

```bash
task rust:check     # cargo fmt --check, clippy -D warnings, tests (no cluster needed)
task up             # from scratch: build, deploy, and every check (~11 min)
task down           # delete the cluster
```

A change is ready when `task rust:check` passes and `task down && task up` ends with every check passing.

## Conventions

- **Rust** for the project's own code. Every file is original work: do not copy or adapt files from other projects ([ADR-0032](docs/decisions/0032-original-work-only.md)).
- **Every check must be shown able to fail.** Pair each refusal with an accepted request, and prove a new check against a deliberate break.
- **Say whether a check needs a model.** A check that needs a model turn reads `MODEL` and, when it is `none`, prints `SKIP <what> (N checks): needs a model (MODEL=none)` instead of running, so `task up MODEL=none` reports it ([ADR-0033](docs/decisions/0033-model-optional.md)).
- **Cost stays at $0.** Free, local tools and models only.
- **Pin versions** (images by digest) and record them in [docs/versions.md](docs/versions.md).
- **Document every change** where it belongs (see [docs/README.md](docs/README.md)):
  - [CHANGELOG.md](CHANGELOG.md): every change, newest first, under `[Unreleased]` until a release;
  - [docs/architecture.md](docs/architecture.md): the current design;
  - [docs/decisions/](docs/decisions/): one ADR per decision. Accepted ADRs and step logs are history: supersede an ADR with a new one instead of rewriting it;
  - [docs/steps/](docs/steps/): one log per roadmap step.
- **No details of the development machine** in the repository, commits or recordings: say "host". State hardware only as its architecture (arm64/aarch64), where reproducibility needs it.
- Releases follow [docs/releasing.md](docs/releasing.md).
- Contributions are accepted under the [Apache License 2.0](LICENSE).

## Repository layout

```
.
├── README.md                  # project overview and quickstart
├── CONTRIBUTING.md            # this file
├── CHANGELOG.md               # every change, newest first
├── NOTICE.md                  # copyright notice
├── CLAUDE.md                # standing rules for AI assistants (handover at 60% context, docs, privacy)
├── Taskfile.yml               # every command: bootstrap, push, verify, teardown
├── .github/workflows/         # run by hand only: publish-images.yml (ghcr.io, amd64 + arm64), linux-proof.yml
├── kubernetes/
│   ├── cluster/               # bootstrap only: kind-config.yaml, cilium-values.yaml
│   ├── flux/                  # bootstrap only: OCIRepository + Kustomization Flux starts from
│   ├── platform/              # reconciled by Flux: RuntimeClass, agent-sandbox, cert-manager,
│   │                          # trust-manager, verify namespace
│   ├── apps/                  # reconciled by Flux: agent-control (agent loop, Ollama Service, scheduled
│   │                          # runs), agent-sandboxes (dispatcher, template, warm pool, quota),
│   │                          # egress profiles, agent-egress (egress proxy), PKI
│   │                          # (pki.yaml), network policies, loopback guard, image pins
│   └── verify/                # one-shot probe pods: `task verify`, `task model:probe`
├── rust/                      # Cargo workspace (toolchain 1.97.1)
│   ├── Dockerfile             # one target per image: sandbox-worker (Alpine); dispatcher, agent-loop, agent-cli, egress-proxy (scratch)
│   └── crates/
│       ├── sandbox-protocol/  # wire types, API paths, tool JSON schemas, workspace archives (feature archive)
│       ├── sandbox-worker/    # relay (with the egress forwarder) + executor (one binary), tools, tests
│       ├── dispatcher/        # sessions, SandboxClaims, TokenReview, MCP server + client, probe
│       ├── agent-protocol/    # agent loop API types, events, HTTP/SSE client
│       ├── agent-loop/        # turn loop: Ollama + MCP tools, sessions API, SSE
│       ├── agent-cli/         # run, chat, sessions, delete, workspaces (host, and scheduled runs)
│       └── egress-proxy/      # the sandboxes' only way out: allow-list, TLS name, byte cap, audit
├── scripts/
│   ├── model-eval/            # tool-calling smoke test for local models (`task model:eval`)
│   ├── sandbox-verify.sh      # `task sandbox:verify`
│   ├── dispatcher-verify.sh   # `task dispatcher:verify`
│   ├── egress-verify.sh       # `task egress:verify`
│   ├── agent-verify.sh        # `task agent:verify`
│   ├── agent-https.sh         # sourced: https to the agent loop through the Gateway, CA-verified
│   ├── access-verify.sh       # `task access:verify`
│   ├── ui-verify.sh, ui-test.py  # `task ui:verify` (Playwright, headless Chromium)
│   ├── mcp-verify.sh, mcp-test.py  # `task mcp:verify` (Python MCP SDK, MCP Inspector)
│   ├── tls-verify.sh          # `task tls:verify`
│   ├── lifecycle-verify.sh    # `task lifecycle:verify`
│   ├── workspace-verify.sh    # `task workspace:verify`
│   ├── schedule-verify.sh     # `task schedule:verify`
│   ├── egress-control.sh      # `task egress:control`
│   ├── ops-verify.sh          # `task ops:verify`
│   ├── run-check.sh, check-summary.sh  # `task up`: each group's output into .checks.log, then the summary
│   ├── host-address.sh        # how pods reach the host (Ollama): Colima's gateway or the kind network's
│   ├── pinned-image.sh        # the image pinned for a name (local registry or ghcr.io)
│   ├── linux-tools.sh         # the pinned tools for a Linux host, checked by SHA-256
│   └── hubble.sh              # hubble CLI through a port-forward to the relay
└── docs/
    ├── README.md              # documentation map
    ├── getting-started.md     # requirements, cost, every task, expected output
    ├── architecture.md        # components, flows, trust zones, network policies
    ├── security.md            # credentials and trust, limitations
    ├── comparison.md          # how it differs from Claude Managed Agents
    ├── roadmap.md             # status, steps, later improvements
    ├── releasing.md           # versioning, release process, releases
    ├── versions.md            # every pinned version and digest, and why
    ├── decisions/             # architecture decision records (ADRs)
    ├── steps/                 # one implementation log per roadmap step
    ├── diagrams/              # diagram sources (build.py), HTML, and the SVGs the docs embed
    ├── demo/                  # demo recording: demo.tape (VHS script), demo.gif, demo.mp4
    ├── HANDOVER.md            # current state, decisions, next steps, how to resume
    └── releases/              # release notes, one file per version
```
