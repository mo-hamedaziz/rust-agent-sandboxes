# Changelog

All notable changes to this project are recorded here, newest first. The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/). Each roadmap step is one section.

## [Unreleased]

### Changed
- **The demo recording** (`docs/demo/demo.gif`, `demo.mp4`) is re-recorded on v0.10.0 (101 s, was 87 s on v0.3.0): `curl` is now refused by the egress proxy rather than at DNS, and the web UI form shows the network profile.

## [0.10.0] - 2026-12-14

Roadmap step 15, **OpenAI-compatible model API** ([step 15](docs/steps/15-openai-compatible-model-api.md), [ADR-0039](docs/decisions/0039-openai-compatible-model-api.md)). Release gate: `task down && task up` from scratch on macOS arm64 with the published images, **255 checks, 0 failures**; then `MODEL_API=openai` with the real model through Ollama's `/v1`: `agent:verify` **19 checks, 0 failures**; Linux x86_64 (`linux-proof.yml`): **258 checks, 204 passed, 0 failed, 54 skipped** without a model, then `task model:probe` with `qwen3:0.6b`; 94 Rust tests.

### Added
- **`MODEL_API=ollama|openai`** for the agent loop: `openai` speaks `POST {MODEL_URL}/chat/completions` with tools, as vLLM, LM Studio, llama.cpp's server, Ollama's `/v1` and most hosted providers do. `ollama` (native `/api/chat`) stays the default.
- Settings `MODEL_URL` (empty: the in-cluster Ollama, with `/v1` for `openai`), `MODEL_API_KEY` (from an optional Secret `model-api-key`; never logged), `MODEL_REASONING_EFFORT` (`openai` only; `none` by default from the Taskfile, which turns thinking off on Ollama), `MODEL_CA_FILE` (CA bundle for an `https` server).
- `task up MODEL_API=openai [MODEL_URL=…] [MODEL_REASONING_EFFORT=…]`, through `cluster-settings`.
- **Checks:** `agent:verify` checks the API in the Deployment and in the running agent loop's startup line (19 checks, was 17).
- 8 Rust tests (94 in total): the dialect conversion (ids made up for stored sessions, string arguments, the key kept out of `Debug`), and a strict fake `/v1/chat/completions` end to end: a turn, a refused key, a session stored under the native dialect continuing over `openai`.

### Changed
- The agent loop's `ollama` module is now `model`; the transcript keeps the model's tool-call ids (`tool_call_id` on results).
- The startup line names `model_api`, `model_url` and whether a key is set.

## [0.9.0] - 2026-12-14

Roadmap step 14, **Linux support and published images** ([step 14](docs/steps/14-linux-and-published-images.md), [ADR-0038](docs/decisions/0038-linux-and-published-images.md)), and the first release of the public repository ([ADR-0037](docs/decisions/0037-public-repository-fresh-history.md)). Release gate: `task down && task up` from scratch on macOS arm64 with the published images, **253 checks, 0 failures**; Linux x86_64 (`linux-proof.yml`): **256 checks, 202 passed, 0 failed, 54 skipped** without a model, then `task model:probe` with `qwen3:0.6b`; 86 Rust tests.

### Added
- **`HOST_ADDRESS`**, the address pods use to reach Ollama on the host, in the `cluster-settings` ConfigMap next to `MODEL`; `scripts/host-address.sh` works it out (Colima: `192.168.5.2`; Linux: the `kind` network's gateway) and Flux substitutes it into the Ollama EndpointSlice, `agent-control`'s egress rule and the loopback guard. The checks read it from the cluster.
- **Images published to ghcr.io** for `linux/amd64` and `linux/arm64`: `.github/workflows/publish-images.yml`, run by hand only, builds each architecture natively on a free runner and joins them; `task images:pin-published SHA=…` pins them; `-f version=vX.Y.Z` tags the pinned ones.
- **A ghcr.io pull-through cache** (`kind-ghcr-cache`), like quay.io's.
- **Linux `agent-cli` binaries** (x86_64 and aarch64, static) in `task release:binary`, copied out of the published image.
- **`.github/workflows/linux-proof.yml`**, run by hand: `task up MODEL=none` on an x86_64 runner, then `task model:probe` with a small model on the host address.
- `scripts/linux-tools.sh`: the pinned tools for a Linux host, each checked by SHA-256. `scripts/pinned-image.sh`: the image pinned for a name.

### Changed
- **Portable tasks and checks:** dates through `jq` (no BSD `date -j`/`-v`), `sha256sum`/`sha512sum` or `shasum`, `lsof` or `ss`, `mktemp` templates GNU accepts, the first Python 3.10+ for the MCP SDK venv; `task check` needs Colima on macOS only, and a working Docker on Linux.
- `task model:check`: Ollama must listen on one address only, `127.0.0.1` on Colima or the host address on Linux.
- Workspace version 0.9.0; the images are published for it and pinned from ghcr.io.
- `task image:NAME` pins `newName` as well as the digest; `image:ensure` checks published images on ghcr.io instead of rebuilding them; the checks no longer assume the local registry.
- **The repository is public, with a fresh history** ([ADR-0037](docs/decisions/0037-public-repository-fresh-history.md)): one commit of the tree replaces the earlier history, in a new GitHub repository; the old one is kept private as `rust-agent-sandboxes-archive`. Only `v0.8.0` is published again, on the new commit. Tags and GitHub releases before it are gone; their entries below and their notes in `docs/releases/` stay. The version links at the end of this file point to those notes.
- **`agent-cli` release binaries no longer contain the builder's home folder:** `task agent:cli` builds with `--remap-path-prefix`, and the new `task release:binary` (the last part of `release:artifacts`) refuses a binary that still names it. Shown able to fail against the earlier v0.8.0 binary.
- Roadmap: step 14 is no longer waiting on the repository's visibility.

## [0.8.0] - 2026-12-09

Roadmap step 13, **Workspace sync from a local folder**: a local folder can be copied into a named workspace and back, for its owner only, without links or paths outside the folder. Release gate: `task down && task up` from scratch, **253 checks, 0 failures**; 86 Rust tests. Details: [step 13](docs/steps/13-workspace-sync.md), [ADR-0036](docs/decisions/0036-workspace-sync.md).

### Added
- **`agent-cli workspaces push DIR NAME`** and **`agent-cli workspaces pull NAME DIR`**, with `--exclude GLOB` (repeatable): a gzip-compressed tar through the agent loop and the dispatcher, unpacked or packed in a short session on the workspace, with no network. A push creates the workspace if needed; both merge (files overwritten, others kept).
- **`agent-cli mcp --workspace NAME --sync DIR`**: push a folder before the MCP client starts.
- **API:** `PUT /v1/workspaces/{name}/files` and `GET /v1/workspaces/{name}/files?exclude=GLOB`, on the agent loop and the dispatcher; header `x-workspace-summary` on a pull.
- **Archive rules, shared by the sandbox and `agent-cli`** (module `archive` in `sandbox-protocol`): regular files and directories only (links and special files skipped and listed); no path that climbs or is absolute; nothing written through a link already in the destination; modes 0644 or 0755; caps of 8 MiB compressed, 128 MiB of files and 10,000 entries, checked over the whole archive before anything is written.
- Internal sandbox tools `workspace_unpack` and `workspace_pack`, sent only by the dispatcher; models and MCP clients are not offered them, and a call by name is refused.
- **Checks:** `task sync:verify` (21 checks, in `task up`): push and pull through the Gateway, modes and owners, links and climbing paths, a gzip bomb, the size caps with a 7.5 MiB archive both ways, another person's workspace, a busy workspace. `mcp:verify`: the MCP Inspector finds a folder pushed with `--sync` (18 checks).
- 9 Rust tests (86 in total).
- Dependencies: `tar` 0.4.46, `flate2` 1.1.11, `base64` 0.22.1 in `sandbox-protocol`; reqwest's `query` feature in `dispatcher` and `agent-protocol`.

### Changed
- The sandbox hop accepts bodies up to 16 MiB (results posted by the relay, requests read by the executor), for archives.
- README, getting started ("Copy files in and out"), architecture, security, versions, CONTRIBUTING and the roadmap updated.
- Workspace version 0.8.0; all five images rebuilt and pinned.

## [0.7.0] - 2026-12-09

Roadmap step 12, **Egress profiles in use**: a session can be given network on purpose, by naming an egress profile when it is created; without one it has none. Release gate: `task down && task up` from scratch, **231 checks, 0 failures**; model-free from scratch: **235 checks, 181 passed, 0 failed, 54 skipped**; 77 Rust tests. Details: [step 12](docs/steps/12-egress-profiles.md), [ADR-0035](docs/decisions/0035-egress-profiles.md).

### Added
- **Egress profiles:** ConfigMap `egress-profiles` in `agent-sandboxes` (JSON): `none` (always there, the default), `packages` (PyPI, npm, crates.io, Go modules; 1 GiB per session) and `git` (`github.com`, `gitlab.com`; 512 MiB). The dispatcher mounts it and reads it on every use, so a change reaches running sessions within about a minute.
- **Choosing one:** `egress` in `POST /v1/sessions` (agent loop and dispatcher); `?egress=` or `x-sandbox-egress` on the MCP `initialize`; `agent-cli run|chat|mcp --egress PROFILE`; a "Network" select in the web UI; `task agent:run|chat EGRESS=…`. An unknown name gets 400 before a sandbox is claimed.
- **Listing them:** `GET /v1/egress/profiles` (dispatcher), `GET /v1/egress-profiles` (agent loop), `agent-cli egress-profiles`.
- **Sandbox image:** `git`, `python3`, `py3-pip`, `nodejs`, `npm` (230 MB).
- **Checks:** `task egress:verify` rewritten (27 checks, was 21): a real `pip install` and `npm install` under `packages` and `git clone` under `git`; GitHub refused under `packages`, PyPI under `git`, everything under `none`; a profile added and removed through the ConfigMap, reaching a running session. `mcp:verify`: the MCP Inspector reaches PyPI with `agent-cli mcp --egress packages`, and is refused without it. `ui:verify`: the form offers the profiles, and a session started with one shows it.
- 7 Rust tests (77 in total).

### Changed
- **Egress proxy:** `ALLOW_HOSTS` and `SESSION_BYTE_CAP` are gone; each connection gets the session's profile hosts and byte cap from the dispatcher's pod lookup. The audit line gains `egress=<profile>`, and a refusal names the profile.
- **Agent loop:** sessions keep their profile (stored in a new column; sessions stored before are `none`), also when they continue on a new sandbox; the session list, the `session` event and `agent-cli sessions` show it. The model's instructions name the profile and its hosts, or say there is no network.
- The bash tool's and the MCP server's descriptions mention the egress profile instead of saying the sandbox has no network.
- README, getting started ("Network for a session"), architecture, security, versions, CONTRIBUTING and the roadmap updated; a dated note on ADR-0034.
- Workspace version 0.7.0; all five images rebuilt and pinned.

## [0.6.0] - 2026-12-08

Roadmap step 11, **Egress proxy**: a Rust egress proxy is the sandboxes' only way out; every session still has no network by default. Release gate: `task down && task up` from scratch, **221 checks, 0 failures**; 70 Rust tests. Details: [step 11](docs/steps/11-egress-proxy.md), [ADR-0034](docs/decisions/0034-egress-proxy.md).

### Added
- **`egress-proxy`** (new crate and image, namespace `agent-egress`): HTTP CONNECT (to 443) and plain HTTP (to 80) for sandbox commands. For each connection: TokenReview of the pod's `agent-egress` token, the pod's session from the dispatcher (no cache), the host allow-list (`ALLOW_HOSTS`: exact names and `*.domain`, no IP literals), public addresses only, the TLS server name must be the CONNECT host, a byte cap per session (`SESSION_BYTE_CAP`, 256 MiB), and one audit line (pod, session, owner, method, host, port, bytes each way, duration, verdict, reason). The list is **empty**: no session has network.
- **The relay's egress forwarder** on `127.0.0.1:3128`: it replaces any `Proxy-Authorization` with the pod's own token and passes the connection to the proxy over TLS. A second projected token (audience `agent-egress`, 600 s) in the relay only; the executor still mounts none.
- **Dispatcher:** `GET /v1/egress/pods/{pod}?uid=` names the pod's session and owner, for `EGRESS_CLIENTS` (the egress proxy) only; that identity gets nothing else.
- **Policies:** `agent-egress` default-deny; the proxy's CNP (ingress from sandbox pods on 3128; egress to the API server, the dispatcher's 8081, DNS, and public CIDRs on 80/443).
- **`task egress:verify`** (21 checks), part of `task up`: no network by default, around the proxy too; 407 without the relay; a warm sandbox refused; a test allow-list that works over https and http; another host, a mismatched TLS server name and an in-cluster name refused; the byte cap; the default restored. The proxy's refusals are checked in its audit log.
- 20 Rust tests (70 in total), four of them end to end through the forwarder, TLS and the proxy.

### Changed
- The executor gives every command `http_proxy`, `https_proxy` (both cases) and `no_proxy=localhost,127.0.0.1`.
- `sandbox-egress` allows DNS for the proxy's name and TCP 3128 to it; the dispatcher accepts the proxy on 8081.
- `sandbox:verify`: its direct-network checks bypass the proxy on purpose (`--noproxy '*'`).
- README, architecture (egress section, trust zones, policies), security (new credentials and risks), getting started, versions, CONTRIBUTING and the roadmap updated.
- Workspace version 0.6.0; all five images rebuilt and pinned.

### Fixed (during the step)
- Plain HTTP through the proxy no longer half-closes the request side before the response: servers that drop a half-closed client (example.com's CDN) answered nothing.

## [0.5.0] - 2026-12-06

Roadmap step 10, **Model optional**: `task up MODEL=none` runs the platform without Ollama, for MCP clients only. Release gate: `task down && task up` from scratch, **200 checks, 0 failures**; model-free, from scratch with Ollama stopped: **204 checks, 152 passed, 0 failed, 52 skipped**; 50 Rust tests. Details: [step 10](docs/steps/10-model-optional.md), [ADR-0033](docs/decisions/0033-model-optional.md).

### Added
- **`MODEL=none`:** the agent loop starts with no model client. A new session or a message gets `503` "no model configured" at once, before a sandbox is claimed and before the session is looked up (`AgentError::NoModel`). The web UI shows a notice in place of its prompt forms. MCP, the lists and authentication are unchanged.
- **ConfigMap `flux-system/cluster-settings`** (`MODEL`), written by `task flux:bootstrap` and substituted into the apps manifests by Flux (`postBuild.substituteFrom`, required). `task flux:bootstrap MODEL=…` switches a running cluster.
- **A summary at the end of `task up`:** every check group's output goes to `.checks.log` (`scripts/run-check.sh`); `scripts/check-summary.sh` prints checks in all, passed, failed and skipped, lists the skipped groups, and fails on any failure.
- **SKIP lines:** each check that needs a model turn prints `SKIP … (N checks): needs a model (MODEL=none)` in a model-free run (`model:probe`, `agent:verify`, `access:verify`, `ui:verify`, `lifecycle:verify`, `schedule:verify`).
- **New checks:** the agent loop runs with the requested `MODEL` (`agent:verify`, both modes); model-free: a new session refused within 2 s, a message refused whether or not the session exists, no sandbox claimed (`access:verify`), the UI notice and no form (`ui:verify`).
- **Getting started:** "Without a model" and "Use it from an MCP client" (stdio through `agent-cli mcp`, or Streamable HTTP with a token and the CA).
- 1 Rust test (50 in total).

### Changed
- `agent-loop`: `Agent::new` takes an optional model client; `Agent::model()` reports it.
- `agent-loop` Deployment: `MODEL` is `${MODEL:=qwen3.5:9b}`, substituted by Flux. A literal `${…}` under `kubernetes/apps` must now be written `$${…}`.
- README, roadmap, architecture, CONTRIBUTING (the SKIP convention) and versions updated.
- Workspace version 0.5.0; all four images rebuilt and pinned.

### Roadmap (2026-12-06): steps 10–15 planned
- Six new steps, in the order that makes the project usable first: **10** model optional (`task up MODEL=none`), **11** egress proxy, **12** egress profiles in use (`packages`, `git`), **13** workspace sync from a local folder, **14** Linux support and published images, **15** OpenAI-compatible model API. Full scope in [`docs/roadmap.md`](docs/roadmap.md). Not started.
- Linux support moved from the later improvements into step 14. New later improvements: read-only package mirrors, egress profiles per person. The Claude model backend item notes that step 15 covers OpenAI-compatible providers.
- README status and the handover updated.

### Changed (2026-12-05): a short README, details in `docs/`
- `README.md` (382 → 88 lines) keeps what a visitor needs: purpose, demo, features, how it works, quickstart, MCP client setup, status, documentation links, contributing, license.
- The rest moved, unchanged apart from links:
  - status, roadmap steps and later improvements → [`docs/roadmap.md`](docs/roadmap.md);
  - versioning, release process and the release list → [`docs/releasing.md`](docs/releasing.md);
  - credentials and trust, limitations and security notes → [`docs/security.md`](docs/security.md);
  - the Claude Managed Agents comparison and the `cma-sandboxes` credit → [`docs/comparison.md`](docs/comparison.md);
  - requirements, cost, every task, expected output, the demo recording → [`docs/getting-started.md`](docs/getting-started.md);
  - "What this is", trust zones and session lifecycle → [`docs/architecture.md`](docs/architecture.md) (new Overview, Trust zones and Session lifecycle sections);
  - the documentation map → [`docs/README.md`](docs/README.md);
  - repository layout and conventions → new [`CONTRIBUTING.md`](CONTRIBUTING.md), with the development checks.
- Fixed: the expected `task verify` output still showed the probe's old `api.anthropic.com` target; it is `example.com`.
- CLAUDE.md and the handover point at the new files; ADR-0016 no longer links the removed `LICENSES/`.

### Changed (2026-12-05): every file is original work
- The seven files that had been adapted from third-party Apache-2.0 work are rewritten as original work, with the same behaviour ([ADR-0032](docs/decisions/0032-original-work-only.md)):
  - `kubernetes/cluster/kind-config.yaml`, `kubernetes/cluster/cilium-values.yaml`;
  - `kubernetes/platform/gvisor-runtimeclass.yaml`, `kubernetes/platform/agent-sandbox.yaml`, `kubernetes/platform/verify.yaml`;
  - `kubernetes/verify/probe.yaml`: the egress check now targets `https://example.com`; still four checks;
  - `Taskfile.yml`: new bodies for `check`, `cluster:create`, `cilium:install`, `cilium:upgrade` (Helm `--repo`, no local repo alias), `gvisor:install` and `verify`, and `flux:install`.
- Their attribution is removed: the "Adapted from" headers, the `NOTICE.md` entry and `LICENSES/`. `NOTICE.md` keeps the project's copyright line and the note on Anthropic's `cma-sandboxes` chart.
- Every other mention of that work is removed from the README (the comparison table now compares with Claude Managed Agents only), changelog, release notes, ADRs, step logs, `docs/versions.md`, scripts, task descriptions and a code comment, at the owner's request. Git history is unchanged.
- CLAUDE.md: no file is copied or adapted from another project; commit messages do not mention Claude.
- **Verified:** `task up` from scratch, **199 checks, 0 failures**. Shown able to fail: with the probe namespace's policy deleted (Flux suspended), `task verify` gives `FAIL egress: example.com reachable` and `FAIL egress: 1.1.1.1 reachable`, 4/4 again once Flux restores it; `gvisor:install` with a wrong checksum stops on `sha512 mismatch`.

### Roadmap (2026-12-01)
- **Step 10 (Linux support) is now a later improvement**, at the owner's request. No numbered step is next. The README roadmap and the handover are updated.

## [0.4.0] - 2026-12-01

Roadmap step 9, **Interoperability**: any MCP client can use the sandboxes. Release gate: `task down && task up` from scratch, **199 checks, 0 failures**; 49 Rust tests. Details: [step 9](docs/steps/09-interoperability.md), [ADR-0031](docs/decisions/0031-mcp-for-any-client.md).

### Added
- **Dispatcher `/v1/mcp`:** a fixed MCP endpoint. `initialize` creates a sandbox session whose id is the `Mcp-Session-Id` (`?workspace=` for a named workspace). Requests with the id go to it, for its owner only (404 otherwise). `DELETE` releases it; `GET` is 405.
- **Agent loop `/v1/mcp`:** the authenticated front door, relaying a person's MCP traffic to the dispatcher acting for them.
- **`agent-cli mcp [--workspace NAME]`:** a stdio MCP server for any MCP client. It handles the token, the in-cluster CA and the session id, and sends `DELETE` on exit.
- **`ControlClient::mcp_fixed`** in the dispatcher client.
- **`task mcp:verify`** (15 checks, in `task up`): the official Python MCP SDK (`mcp` 2.3.0, venv from `task mcp:clients`) and the MCP Inspector CLI (2.17.0) through `agent-cli mcp`, release on disconnect, raw-HTTP refusals.
- 2 Rust tests (49 in total).

### Changed
- `agent-cli`: token renewal shared by `ui` and `mcp` (`tokens.rs`).
- `overview` diagram: agent-cli's sublabel names MCP.
- Workspace version 0.4.0; all four images rebuilt and pinned.

## [0.3.1] - 2026-12-01

The demo shows the web UI and `task demo:record` records it; `agent-cli ui` retries a page load after a stale connection; `lifecycle:verify` no longer leaves a session listed; step 9 is planned as interoperability ([ADR-0030](docs/decisions/0030-interoperability-over-kagent.md)). Release gate: `task down && task up` from scratch, 184 checks; 47 Rust tests. Notes: [docs/releases/v0.3.1.md](docs/releases/v0.3.1.md).

### Release (2026-12-01)
- Workspace version 0.3.1; all four images rebuilt and pinned.

### Roadmap (2026-12-01)
- **Step 9 is now Interoperability** ([ADR-0030](docs/decisions/0030-interoperability-over-kagent.md)): a fixed MCP endpoint (one sandbox per MCP session), people's MCP clients authenticated, `agent-cli mcp` as a local stdio MCP server, and proof with free MCP clients.
- **kagent and Agent Substrate move to the later improvements.** Research on kagent v1.0.1 found:
  - its Substrate gateway cannot trust a private CA (#3258, #3662);
  - the arm64 restore bug (gvisor#13542) is still open;
  - Substrate's workers run gVisor as root with `SYS_ADMIN`;
  - kagent would duplicate what step 8 built.
- **New later improvement:** a Claude model backend for the agent loop, opt-in beside Ollama.

### Changed (2026-11-29): the demo includes the web UI
- The demo (`docs/demo/demo.gif` 2.3 MB, `demo.mp4`, 87 s) now ends with the web UI. Playwright records Chromium through `agent-cli ui`: a session started on workspace `demo` runs live, then the workspaces, scheduled-runs and session pages, each with a caption. ffmpeg joins it to the VHS terminal part.
- `task demo:record` (`docs/demo/record.sh`, `docs/demo/ui-demo.py`) records both parts and joins them. The tape writes to `docs/demo/.build/` (ignored).

### Fixed (2026-11-29)
- `agent-cli ui`:
  - One recording showed "agent loop unreachable: error sending request" on its last page.
  - Changes: a GET is retried once on a connection-level failure (a pooled keep-alive connection closed by the other side); idle connections are kept 2 s; errors now carry their causes.
- `lifecycle:verify` left its first session listed, because sessions are stored since v0.3.0. It now deletes it.

### Changed (2026-11-29)
- The demo recording (`docs/demo/demo.gif`, `demo.mp4`) was re-recorded on v0.3.0 with VHS 0.12.1, 54 s. It adds one line on how `agent-cli` gets in (Gateway, TLS, a 1-hour token). `curl` now fails at DNS (exit 6, "DNS server refused query") rather than timing out, because only the dispatcher's name resolves.
- Handover corrected: v0.3.0 is tagged on `e4f6a4f`, the commit after the release commit. The runtime was shut down after this recording.

## [0.3.0] - 2026-11-29

Roadmap step 8, **Access**: the authentication and UI gaps against the article are closed, and the agent loop is reached without port-forward. Release gate: `task down && task up` from scratch, **184 checks, 0 failures**; 47 Rust tests. Details: [step 8](docs/steps/08-access.md); ADRs [0024](docs/decisions/0024-agent-loop-authentication-and-delegation.md) to [0029](docs/decisions/0029-quay-pull-through-cache.md).

### Added
- **Agent-loop authentication** (8a, [ADR-0024](docs/decisions/0024-agent-loop-authentication-and-delegation.md)).
  - Every API and UI request needs a token (audience `agent-loop`), checked with TokenReview against `AGENT_CLIENTS`.
  - People are ServiceAccounts in the new namespace `agent-users` (`owner` by default). `agent-cli` gets a 1-hour token with `kubectl create token` (`--user`, or `--token-file`).
  - Scheduled runs mount a projected token.
  - Sessions and workspaces belong to the person. The dispatcher records the person too, via `x-on-behalf-of`, accepted only from `DELEGATING_CLIENTS`.
- **TLS on the agent loop** (8b, [ADR-0025](docs/decisions/0025-tls-on-the-agent-loop.md)): certificate `agent-loop-tls`. Scheduled runs and `agent-cli` (`--ca-file`, otherwise the in-cluster CA via kubectl) trust only the in-cluster CA.
- **Durable sessions** (8c, [ADR-0027](docs/decisions/0027-durable-sessions.md)).
  - SQLite on PVC `agent-loop-sessions`. Sessions outlive their sandbox and agent-loop restarts, and continue on a new sandbox.
  - Retention 30 days (`SESSION_RETENTION_SECS`); history trimmed for the model (`HISTORY_BUDGET_CHARS`).
  - `agent-cli run --session ID`.
  - Events carry `at_ms`; summaries carry `active`, `title`, `created_unix` and `updated_unix`; `session` events name the dispatcher session.
- **Web UI** (8d, [ADR-0028](docs/decisions/0028-web-ui.md)).
  - `/ui` rendered in Rust (maud): sessions with live events, start, send, delete; workspaces; scheduled runs.
  - Hardening: CSP `default-src 'self'`; cross-site form posts refused.
  - `agent-cli ui` / `task ui`: a local proxy that adds the token, behind a secret-key cookie.
- **Gateway** (8f, [ADR-0026](docs/decisions/0026-gateway-on-loopback.md)).
  - Cilium Gateway API (Gateway API v1.6.3 CRDs) in host-network mode, TLS passthrough. Kind maps the worker's port 8443 to the host's `127.0.0.1:8443`.
  - `agent-cli`'s default URL is `https://agents.localhost:8443`.
- **quay.io pull-through cache** in Colima, `kind-quay-cache` ([ADR-0029](docs/decisions/0029-quay-pull-through-cache.md)), after `cilium:install` timed out three times on a slow connection.
- **Checks:** `task access:verify` (21) and `task ui:verify` (11, headless Chromium; `task ui:browser` creates its venv); `lifecycle:verify` gains 3 durable-session checks; 8 new Rust tests. Each new check was shown to fail against a deliberate break.

### Changed
- `scripts/agent-port-forward.sh` is removed; every script reaches the agent loop through the Gateway (`scripts/agent-https.sh`).
- `workspace-verify`, `schedule-verify` and `model:agent-eval` act for the workspace's person at the dispatcher.
- The agent loop's network policy admits the Gateway (`ingress` identity) and reaches the API server for TokenReview; `agent:verify` checks the latter.
- The agent-loop and dispatcher clients never follow redirects, and every CLI client is built after the crypto provider is installed.
- `overview` diagram: `GATEWAY :8443` in place of `PORT-FORWARD`.
- Workspace version 0.3.0; all four images rebuilt and pinned.

### Fixed during the step
- `access:verify` looked up the dispatcher session by the agent loop's own session id (they differ since durable sessions); it now matches on the sandbox pod. Found by the first v0.3.0 gate.
- The UI proxy followed redirects itself; `Referrer-Policy: no-referrer` made Chromium send `Origin: null` on form posts (now `same-origin`); the Gateway checks did not fit macOS's LibreSSL and Envoy's 404 for plain HTTP. See [step 8](docs/steps/08-access.md).

### Roadmap (2026-11-28)
- New **step 8, Access**, planned before kagent: authentication, a web UI, and access without port-forward, to match the article's Console and API keys or do better.
  - **8a:** agent-loop authentication with service-account tokens, ownership per person.
  - **8b:** TLS on the agent loop.
  - **8c:** durable sessions.
  - **8d:** a Rust server-rendered web UI behind `agent-cli ui`.
  - **8f:** a Cilium Gateway on `127.0.0.1` through a Kind port mapping.
  - **8e:** checks, docs, release v0.3.0.
- Renumbered: kagent and Agent Substrate step 8 → 9; Linux support step 9 → 10. ADRs, step logs and release notes keep the numbers of their time.
- Later improvements gain **reach beyond the host** (OIDC sign-in) and **reliability** (replicas, dispatcher state that survives a restart).

### Roadmap (2026-11-28)
- CI added to the README's later improvements. No CI for now (owner decision); the release gate stays local. A first job would run `task rust:check` only.

## [0.2.1] - 2026-11-28

A fix release. The `read` tool returns files exactly as stored, after `qwen3.5:9b` copied its line-number prefixes into files it wrote back. It also adds `task model:agent-eval`, closes step 7 with the model check ([step 7d](docs/steps/07d-model-check.md)), and updates the diagrams for step 7. Release gate: `task down && task up` from scratch, 149 checks; 39 Rust tests. Notes: [docs/releases/v0.2.1.md](docs/releases/v0.2.1.md).

### Release (2026-11-28)
- Workspace version 0.2.1 (`rust/Cargo.toml` and the path dependencies); all four images rebuilt and pinned.

### Step 7 closed (2026-11-28)
- [Step 7d](docs/steps/07d-model-check.md): the model side task. The `qwen3.5` family has no ~14B size, 27b does not fit, and the `qwen3:14b` download was aborted at the owner's request (slow mirror) and its partial files deleted. The project stays on `qwen3.5:9b`, which passed `model:eval` 30/30 and every `model:agent-eval` run: 12/12 on the six tasks the `read` fix does not touch, and `resume` 6/6 after the fix (3/6 before). A larger model is listed in the README as a later improvement.
- README roadmap: step 7 links 07a to 07d.

### Fixed (2026-11-28)
- **`read` no longer numbers lines by default.** It returned every line as `     N<TAB>text`. In a workspace-continuation task, `qwen3.5:9b` copied that prefix into the file it wrote back (`1	42` instead of `42`) in 3 of 6 runs. `read` now returns the file's text exactly as stored, so writing back what was read changes nothing. An opt-in `line_numbers: true` restores the prefixes; the tool description says they are not part of the file. After the fix: 6 of 6. A Rust test covers both modes, and `sandbox:verify` now requires an exact `read` result.

### Added (2026-11-28)
- `task model:agent-eval` (`scripts/model-eval/agent-eval.sh`): seven multi-step tasks (`fib`, `dirs`, `sum`, `fix`, `csv`, `lib`, `resume`) run through the real agent with its current model. Each runs in a fresh named workspace and is checked by reading the workspace through the dispatcher. A failure prints the model's tool calls and what the workspace holds.

### Diagrams (2026-11-28)
- Redrawn for step 7 with the diagram-design skill, default skin. All ten files pass its checks; the changed ones were inspected at real size in both skins. Details in `docs/diagrams/README.md`.
  - `overview`: the scheduled-run CronJob in agent-control, and TLS on both dispatcher connectors.
  - `sandbox-pod`: the workspace volume (emptyDir or a named PVC) and the relay's CA bundle.
  - `artifact-flow`: the platform layer includes the PKI.

## [0.2.0] - 2026-11-27

Roadmap step 7: persistent named workspaces, scheduled runs, and TLS between the sandboxes, the agent loop and the dispatcher. It also includes the documentation, diagram and demo changes made since v0.1.1. Release gate: `task down && task up` from scratch, **149 checks, 0 failures**; 39 Rust tests; the demo with the real model. Details: [step 7a](docs/steps/07a-workspaces.md), [7b](docs/steps/07b-scheduled-runs.md), [7c](docs/steps/07c-encryption.md); [ADR-0021](docs/decisions/0021-named-workspaces-on-lent-pvcs.md), [-0022](docs/decisions/0022-scheduled-runs.md), [-0023](docs/decisions/0023-tls-to-the-dispatcher.md).

### Release (2026-11-27)
- Workspace version 0.2.0 (`rust/Cargo.toml` and the path dependencies); all four images rebuilt and pinned.
- `task check` also requires `yq`, `openssl` and `nc`, which the verify scripts use.
- README: trust zones, credentials, session lifecycle, repository layout and tool list updated for step 7.

### Added (2026-11-27): step 7c, encryption to the dispatcher
- **TLS on both dispatcher APIs** ([ADR-0023](docs/decisions/0023-tls-to-the-dispatcher.md), superseding [ADR-0019](docs/decisions/0019-no-in-cluster-encryption-yet.md); [step 7c](docs/steps/07c-encryption.md)).
  - The relays, the agent loop and the probe connect with https and trust only the in-cluster CA.
  - The dispatcher reloads a renewed certificate without a restart.
  - Plain HTTP gets a TLS alert.
- Platform: cert-manager v1.21.3 and trust-manager v0.26.0 (Flux HelmReleases).
- Apps (`kubernetes/apps/pki.yaml`): a self-signed CA, ClusterIssuer `in-cluster-ca`, certificate `dispatcher-tls` (30 days, renewed after 20, new key), and Bundle `in-cluster-ca` (ConfigMap in `agent-control` and `agent-sandboxes`).
- Rust:
  - `dispatcher::tls` (reloading certificate resolver, TLS listener for `axum::serve`, CA-only HTTP client);
  - `TLS_CERT_FILE`, `TLS_KEY_FILE`, `TLS_RELOAD_SECS` on the dispatcher;
  - `DISPATCHER_CA_FILE` on the relay, the agent loop and the probe;
  - `ControlClient::with_ca`;
  - a TLS integration test with an rcgen CA (39 tests in total).
- `task tls:verify` (17 checks, in `task up`): PKI, https only, untrusted CA and wrong name refused, the chain, clients' configuration, and rotation without restart. Each check was shown to fail against a deliberate break.

### Changed (2026-11-27)
- `dispatcher:verify`, `agent:verify`, `workspace:verify` and `schedule:verify` talk https: auth checks verify against the CA, network checks use `-k`.
- Every reqwest client trusts explicitly given certificates only (`tls_certs_only`), never system roots: the images are `scratch`. One rustls provider (`ring`) for the workspace.

### Added (2026-11-27): step 7b, scheduled runs
- **Scheduled runs** ([ADR-0022](docs/decisions/0022-scheduled-runs.md), [step 7b](docs/steps/07b-scheduled-runs.md)). A CronJob in `agent-control` runs `agent-cli run --workspace NAME "<prompt>"` against the agent loop. The example `workspace-journal` (daily 06:00 UTC, appends to `journal.log` in workspace `journal`) is deployed **suspended**.
  - Runs use service account `scheduled-run`, with no token and no permissions.
  - `concurrencyPolicy: Forbid`, `backoffLimit: 0`; a run on a busy workspace fails with 409.
- `agent-cli` container image (Dockerfile target `agent-cli`, `task image:agent-cli`, digest pinned).
- Network policy: `scheduled-runs` (egress to the agent loop's port 8080 and DNS only) and `agent-loop-ingress` (the agent loop admits scheduled-run pods only).
- `task schedule:verify` (16 checks, in `task up`): CronJob settings, a busy-workspace run failing cleanly, two runs continuing one workspace (read back through the dispatcher), and network reach. Each check was shown to fail against a deliberate break.

### Changed (2026-11-27)
- `agent-control-egress` no longer selects scheduled-run pods: they reach neither Ollama nor the dispatcher.

### Added (2026-11-27): step 7a, persistent workspaces
- **Named workspaces** ([ADR-0021](docs/decisions/0021-named-workspaces-on-lent-pvcs.md), [step 7a](docs/steps/07a-workspaces.md)). `agent-cli run|chat --workspace NAME` puts `/workspace` on a PVC that later sessions with the same name continue. There is one session at a time per workspace (409 otherwise). `agent-cli workspaces [list|delete NAME]` lists and deletes them.
  - Dispatcher: optional `{"workspace": ...}` on `POST /v1/sessions`, plus `GET /v1/workspaces` and `DELETE /v1/workspaces/{name}`.
  - It creates PVC `workspace-ws-<name>` and claims `ws-<name>` with a `workspace` volume claim template. It lends the PVC to the sandbox for the session (label `agents.x-k8s.io/adoptable`), then takes it back before deleting the claim.
  - Retention: workspaces unused for `WORKSPACE_RETENTION_SECS` (7 days) are deleted.
  - Agent loop: passes the workspace and the dispatcher's refusals through with their status, and tells the model that `/workspace` persists.
- `task workspace:verify` (28 checks, in `task up`). It checks persistence across sessions and pods, the busy refusal, the ephemeral default, retention (old deleted; recent and busy kept) and the API. It drives tools without the model, through curl to the session's MCP endpoint. Each check was shown to fail against a deliberate break.
- 7 Rust tests (38 in total).

### Changed (2026-11-27)
- `SandboxTemplate`: `volumeClaimTemplatesPolicy: Allowed` (was `Disallowed`); env-var injection stays disallowed.
- The dispatcher's Role gains `persistentvolumeclaims` (get, list, create, delete, patch).
- Quota: `persistentvolumeclaims: 4` and `requests.storage: 4Gi`; `ops:verify` checks them.
- Dispatcher client: `create_session` takes an optional workspace; refusals are an `ApiError` carrying the HTTP status.

### Fixed (2026-11-27)
- The step 7 experiment (handover) concluded that a pre-created PVC is reused without being adopted. That is true only because adoption failed: the claim stayed `Ready=False` ("cannot adopt unowned PVC"). With the adoptable label the PVC is owned by the sandbox and would be deleted with it. The design was corrected to lend the PVC and take it back; see [step 7a](docs/steps/07a-workspaces.md).

### Added (2026-11-27, end of session)
- `CLAUDE.md`: the standing project rules for AI sessions.
  - New rule: refresh `docs/HANDOVER.md` when context usage reaches 60%.
  - The existing rules are written down there too: docs per change, commit and push per step, ADRs as history, checks that can fail, $0, no device details, no article references, no history rewrites.
- `docs/HANDOVER.md`: the first handover. It covers state, decisions, open questions, next steps and how to resume.
- The runtime was shut down to free the host: cluster deleted, Colima VM and Ollama stopped. To resume, follow `docs/HANDOVER.md`.

### Changed (2026-11-27)
- Removed details of the development machine from the whole repository, at the project owner's request: model, brand, device type, memory size, OS version, GPU API.
  - The docs, ADRs, step logs, changelog, release notes, comments, verify messages and diagrams now say "host".
  - Hardware is stated only as **arm64 (aarch64)** where reproducibility needs it, and memory as what the setup needs: a 12 GiB VM plus about 8 GB for the model.
  - macOS stays named only where it is a requirement: Homebrew, Colima's `vz` backend, the `aarch64-apple-darwin` release binary.
- All ten diagrams were regenerated and re-exported; they pass the skill's checks. The v0.1.0 GitHub release text was updated to match.

### Added (2026-11-27)
- PoC demo recording: `docs/demo/demo.gif` and `demo.mp4` (53 s, about 600 KB each), shown at the top of the README.
  - Scripted in `docs/demo/demo.tape`, rendered with VHS 0.12.1 against the live cluster and model.
  - It shows the warm pool, `task agent:run` (gVisor kernel, blocked curl, the model's explanation), the sandbox released and the pool refilled, and `task egress:control`.

### Fixed (2026-11-27)
- The README overview diagram was re-laid at 832 px wide. At 960 px, GitHub scaled it to 87% in its README column, about 838 px, and its smallest labels dropped to about 7 px. It is now shown at 100%. The content is unchanged; the legend labels are shorter.
- `docs/architecture.md`: the "Apps" row of the reconciliation table still listed the agent-loop workload as planned for step 5. It now lists everything the apps layer holds, checked against `kubernetes/apps/`.

### Diagrams (2026-11-27)
- All five Mermaid diagrams were redrawn with the diagram-design skill (default skin) and replaced by SVG images in light and dark variants:
  - the README overview;
  - in `docs/architecture.md`: the tool-call sequence, the sandbox pod, the path to Ollama, and the artifact flow.
- Sources are in `docs/diagrams/` (`build.py`, HTML, `svg/`). The SVGs use system fonts, so they make no network request.
- Every file passes the skill's accessibility and geometry checks, and each was inspected rendered.
- Content changes forced by the skill's complexity budget are listed in `docs/diagrams/README.md`. Main ones:
  - the overview drops Flux and the registry, shown in the artifact flow instead;
  - the sequence folds the Kubernetes API lifeline into notes;
  - added: the blocked egress paths, and the image path in the artifact flow.

### Roadmap (2026-11-27)
- New step 7, planned next: persistent, resumable workspaces; encryption between the sandbox and the dispatcher; scheduled runs. Nothing is implemented yet.
- Renumbered: extensions (kagent, Agent Substrate) step 7 → 8; Linux support step 8 → 9.
- README and architecture updated. ADRs and step logs keep the step numbers of their time: references there to "step 7" mean what is now step 8.

### Changed
- Removed every reference to the inspiration article: its URL, its title, and "the article" wording, from the README, NOTICE.md, the changelog, release notes, ADRs, step logs, scripts, task descriptions and a code comment. (Later removed too, with the files' attribution, in [Unreleased]: see ADR-0032.)

### Fixed
- `LICENSE` carried a third party's copyright appendix line, copied with the license text in the switch to Apache-2.0. `LICENSE` is now the canonical text from apache.org; this project's copyright is in NOTICE.md.

## [0.1.1] - 2026-11-27

Process limits in sandboxes. v0.1.0 listed "no PID limit" as a limitation. Measurement showed that an unlimited fork bomb OOM-killed gVisor's kernel within seconds and restarted the whole sandbox, so the call failed. Now the fork bomb fails inside its command and the sandbox survives. Details: [step 6b](docs/steps/06b-process-limits.md), [ADR-0020](docs/decisions/0020-process-limits.md).

### Added
- Executor:
  - every `bash` command runs with `RLIMIT_NPROC` = `MAX_PROCS` (256, soft and hard; gVisor enforces it);
  - after each command, every other process of the executor's user is killed (`SWEEP_USER_PROCESSES`, on in the sandbox template, off by default);
  - a command that hits the limit gets a notice in its result.
- `sandbox_worker::limits`, with tests against a fake `/proc`.
- Kubelet `podPidsLimit: 2048` on every pod, from the kind config. The running cluster got it through a kubelet restart; `task up` applies it at creation.
- `task sandbox:verify`: 5 new checks (19 in all; 88 across `task up`). They were shown able to fail by temporarily disabling the limits.

### Changed
- Workspace version 0.1.1; all three images rebuilt.
- README "Limitations": the PID-limit item is replaced by the new limits.

### Roadmap (2026-11-27)

#### Changed
- Step 8 added to the backlog: Linux support. The setup is host-specific in a few places:
  - the host address `192.168.5.2` used to reach Ollama;
  - the guard's DNS exception for Colima;
  - macOS shell commands (`date -j`, `lsof`, `shasum`, Homebrew rustup);
  - the release binary is macOS-only.
- Step 7 is no longer marked next; it was deferred by the project owner as a later improvement.

## [0.1.0] - 2026-11-27

First release. A coding agent whose commands run in gVisor-sandboxed pods on a local Kind cluster, driven by a free local model and a Rust runtime, at $0. It follows the trust model of Claude Managed Agents' self-hosted sandboxes, and replaces Anthropic's hosted half with Ollama (`qwen3.5:9b`) and four Rust services. Highlights:

- **Platform:** Kind (Kubernetes 1.37) on Colima, Cilium 1.20 with Hubble, gVisor, the agent-sandbox controller, and Flux reconciling every layer from a local OCI registry.
- **Runtime:**
  - `sandbox-worker`: relay and executor, with the token kept away from the tools.
  - `dispatcher`: a SandboxClaim per session, TokenReview on every request, MCP per session.
  - `agent-loop`: Ollama with tools taken from MCP, an SSE event stream, a turn limit.
  - `agent-cli`.
- **Isolation:**
  - Sandboxes reach only the dispatcher, and DNS answers only its name.
  - The model runs on the host's loopback and is reachable only from `agent-control`.
  - Every namespace is default-deny.
- **Operations:** session cleanup in three layers, a quota, an automated egress negative control, and Hubble flow evidence.
- **Proof:** `task up` rebuilds everything from the repository and runs 83 checks, each shown able to fail. The Rust workspace has 31 tests.
- **Release gate:** the release was cut after `task down && task up` from scratch: 9 min 22 s, 83/83 checks. The Kind cluster is renamed from `claude-sandboxes` to `rust-agent-sandboxes` (kube context `kind-rust-agent-sandboxes`).

The entries below record the work step by step.

### Step 6: operations (2026-11-27)

#### Decided
- [ADR-0018](docs/decisions/0018-session-lifecycle.md): session cleanup in three layers.
  - Agent loop: idle 15 min, plus orphan cleanup at startup.
  - Dispatcher: idle 30 min, lifetime 2 h, lost sandbox.
  - Controller: claim `shutdownTime`.
  - Sessions are bound to their pod's UID.
- [ADR-0019](docs/decisions/0019-no-in-cluster-encryption-yet.md): no in-cluster encryption while every workload is on one node.

#### Added
- Dispatcher reaper (`IDLE_TIMEOUT_SECS`, `MAX_LIFETIME_SECS`, `REAP_INTERVAL_SECS`):
  - claims carry `lifecycle.shutdownTime` and `shutdownPolicy: Delete`;
  - the pod UID from TokenReview binds each session to one pod.
- Agent loop:
  - idle reaper (`IDLE_TIMEOUT_SECS`) and a `closed` event;
  - deletes orphaned dispatcher sessions at startup, retried until the dispatcher answers;
  - closes a session whose dispatcher session has ended.
- `kubernetes/apps/agent-sandboxes/quota.yaml`: `ResourceQuota` and `LimitRange`.
- Egress negative control: `scripts/egress-control.sh`, `kubernetes/verify/egress-control.yaml`, `task egress:control`.
- Hubble relay and UI (Cilium values), `hubble` CLI, `scripts/hubble.sh`, and tasks `cilium:upgrade`, `hubble:observe`, `hubble:ui`.
- `task lifecycle:verify` (5 checks) and `task ops:verify` (10); `task up` runs both.
- Rust: 7 new tests (31 in all).

#### Fixed
- A session continued after its sandbox pod was recreated under the same name, with an empty workspace. It now ends with "sandbox replaced".

#### Changed
- `dispatcher::client`: `list_sessions`, `session_exists`. `auth::Caller` now carries `pod_uid`.
- `agent-cli` prints `session closed: <reason>`.
- Both images rebuilt.
- README (status, differences, quickstart, layout, roadmap, limitations), `docs/architecture.md` (lifecycle, Hubble, quota, encryption), `docs/versions.md`.

### Step 5: agent loop and CLI (2026-11-27)

#### Decided
- [ADR-0017](docs/decisions/0017-agent-loop-design.md):
  - sessions API with an SSE event log;
  - the turn loop over Ollama with tools taken from the dispatcher's MCP endpoint;
  - turn limit, and results capped for the model;
  - reached through `kubectl port-forward` only.

#### Added
- `rust/crates/agent-protocol`: API types, events, and `AgentClient` with an SSE decoder (`client` feature).
- `rust/crates/agent-loop`: Ollama client, MCP-to-Ollama tool conversion, sessions, transcript, turn loop (`MAX_TOOL_ROUNDS`), SSE API. 4 tests, including an end-to-end run with a scripted model, the real dispatcher, relay and executor.
- `rust/crates/agent-cli`: `run`, `chat`, `sessions`, `delete`, `--json`.
- Image `agent-loop` (`scratch`, 8.5 MB). Deployment and Service in `agent-control`, using the `agent-loop` service account and a projected token for the dispatcher.
- Tasks: `image:agent-loop`, `agent:cli`, `agent:run`, `agent:chat`, `agent:verify` (16 checks). New scripts: `scripts/agent-port-forward.sh`, `scripts/agent-verify.sh`. `task up` runs `agent:verify` last.

#### Fixed
- `agent-control` had no ingress default-deny since step 2. `enableDefaultDeny.ingress` on a CNP with egress rules only has no effect. Added `NetworkPolicy default-deny` (Ingress and Egress) to the namespace and removed the misleading field. Found by `agent:verify` (a pod in `default` got HTTP 200 from the agent loop), before the commit. Nothing listened in the namespace before this step.

#### Changed
- `dispatcher::client`: the token can be a file, re-read for every request, because projected tokens rotate. The dispatcher image was rebuilt.
- README (status, trust zones, quickstart, layout, roadmap, limitations), `docs/architecture.md` (agent loop, policies, the `enableDefaultDeny` finding), `docs/versions.md`, and a dated note in ADR-0011.

### License changed to Apache-2.0 (2026-11-27)

#### Changed
- `LICENSE` is now the Apache License 2.0, for the whole repository ([ADR-0016](docs/decisions/0016-apache-2.0-license.md), which supersedes ADR-0014). The Cargo workspace sets `license = "Apache-2.0"`.
- `NOTICE.md` has the project's copyright line; adapted files are still listed with their origin. README "Credits and license" updated.

### Step 4: dispatcher (2026-11-27)

#### Decided
- [ADR-0015](docs/decisions/0015-dispatcher-apis-and-identity.md):
  - sandbox API on 8080 and control API with MCP on 8081, separated by network policy;
  - TokenReview on every request, authorized by service account; the token's pod name selects the session;
  - a `SandboxClaim` per session;
  - an MCP endpoint per session (rmcp, stateless).

#### Added
- `rust/crates/dispatcher`, with these modules:
  - `auth`: TokenReview and per-API policy;
  - `sandboxes`: claims, plus cleanup of orphaned claims at startup;
  - `sessions`: per-session queue, long-poll wake-up, owner checks, limit of 4;
  - `api`, `mcp`: rmcp server for both MCP protocol generations;
  - `client`: control and MCP client for step 5;
  - `probe`.
  - 5 tests, including an end-to-end run with the real relay and executor and a real MCP client.
- `rust/Dockerfile`: one target per image; `dispatcher` is a static binary on `scratch`.
- `kubernetes/apps/agent-sandboxes/dispatcher.yaml`:
  - ServiceAccount;
  - `system:auth-delegator` binding;
  - Role on `sandboxclaims`;
  - Deployment (1 replica, `Recreate`);
  - Service (8080 `sandbox`, 8081 `control`).
- `CiliumNetworkPolicy dispatcher`: 8080 from sandbox pods, 8081 from `agent-control`, egress to the API server only.
- `kubernetes/apps/agent-control/serviceaccount.yaml`: `agent-loop`.
- `kubernetes/verify/dispatcher-probe.yaml`, `scripts/dispatcher-verify.sh`, `task dispatcher:verify` (28 checks).
- `task image:dispatcher`.

#### Changed
- `agent-control-egress` allows the dispatcher's 8081.
- `image:build` and `image:ensure` are generic over every image in `kubernetes/apps/kustomization.yaml`.
- `task up` builds any missing image and runs `dispatcher:verify` last.
- `sandbox-worker` image rebuilt: same code, new digest, because the workspace's `Cargo.lock` changed.
- README, `docs/architecture.md` (identity table, MCP and session lifecycle, policies), `docs/versions.md` (dispatcher crates and image).

### License (2026-11-27)

#### Added
- `LICENSE`: MIT, for the project's own code and docs ([ADR-0014](docs/decisions/0014-mit-license.md)). `license = "MIT"` in the Cargo workspace.

#### Changed
- `NOTICE.md` lists the files adapted from third-party work, which stay under Apache-2.0. README "Credits and license" updated.

### Step 3: sandboxes (2026-11-27)

#### Decided
- [ADR-0012](docs/decisions/0012-sandbox-pod-relay-executor-split.md): each sandbox pod runs a `relay` container (identity token, talks to the dispatcher) and an `executor` container (runs the tools, no token). They connect over the pod loopback, `127.0.0.1:7070`.
- [ADR-0013](docs/decisions/0013-images-built-in-colima-pinned-by-digest.md): images are built with Docker in Colima, pushed to the local registry, and pinned by digest in `kubernetes/apps/kustomization.yaml`.

#### Added
- `rust/`: Cargo workspace (toolchain 1.97.1) with two crates.
  - `sandbox-protocol`: tool-call wire types, the dispatcher API paths, the token audience, tool JSON schemas.
  - `sandbox-worker`: `executor`, `relay`, `call` and `tools` subcommands. Six tools: bash, read, write, edit, glob, grep. 14 tests, including a relay end-to-end test against a fake dispatcher.
- `rust/Dockerfile`: static musl build on `rust:1.97.1-alpine`, runtime `alpine:3.24` with bash, coreutils, curl, findutils, grep, sed and tini. Both base images pinned by digest.
- `kubernetes/apps/agent-sandboxes/`:
  - namespace (PSS restricted);
  - `sandbox` ServiceAccount (no token automount);
  - `SandboxTemplate sandbox` (gVisor, relay + executor, hardened);
  - `SandboxWarmPool sandbox` (2 replicas, `Recreate`);
  - `NetworkPolicy default-deny`;
  - `CiliumNetworkPolicy sandbox-egress`: DNS for the dispatcher's name only, and TCP 8080 to the dispatcher.
- `kubernetes/apps/kustomize/images.yaml`: lets kustomize rewrite `SandboxTemplate` images. The image pin is in `kubernetes/apps/kustomization.yaml`.
- New tasks:
  - `rust:check`;
  - `image:sandbox-worker` (build, push, pin the digest);
  - `image:ensure` (internal: rebuild if the pinned digest is missing);
  - `sandbox:verify` (`scripts/sandbox-verify.sh`, 14 checks).
- `task up` runs `image:ensure` before pushing, and `sandbox:verify` at the end.

#### Changed
- README, `docs/architecture.md` (sandbox pod, policies, artifact and image flow), `docs/versions.md` (Rust, base images, packages, crates).

### Fix: loopback guard broke cluster DNS; probes could not fail (2026-11-27)

#### Fixed
- `deny-host-loopback` denied all of `192.168.5.2`, including port 53. kind uses that address and port as every node's DNS, redirected to Docker's embedded DNS, and CoreDNS forwards to it. External lookups failed, so Flux could not reach `kind-registry` or `github.com`. The guard now denies every port except 53.
- `kubernetes/verify/probe.yaml` and `kubernetes/verify/model-probe.yaml`: reachability checks treated a successful `wget -q`, which prints nothing, as blocked. They now use a `reach` helper: exit 0 or any HTTP status means reachable.

#### Added
- Model probe DNS control: `nslookup kind-registry.` from `default` must succeed.

#### Changed
- ADR-0011: dated note on the port 53 exception (the decision is unchanged).
- Step 2 log, `docs/architecture.md`.

### Step 2: model (2026-11-27)

#### Decided
- [ADR-0011](docs/decisions/0011-ollama-through-colima-gateway.md):
  - Ollama stays on `127.0.0.1` and is reached through Colima's gateway `192.168.5.2`.
  - Only `agent-control` may reach it, enforced by a namespace default-deny policy and a cluster-wide loopback guard.
  - Clients use the full `.svc.cluster.local` name.
- Model: `qwen3.5:9b`, chosen with a tool-calling smoke test over `qwen3.5:9b`, `gemma4:12b` and `ministral-3:8b`. Results are in [docs/steps/02-model.md](docs/steps/02-model.md).

#### Added
- Ollama 0.40.18 on the host as a Homebrew service, listening on `127.0.0.1:11434`; model `qwen3.5:9b`.
- `scripts/model-eval/eval.sh` and `task model:eval`: 6 tool-calling scenarios × N runs; prints a TSV of pass rate, latency and tok/s.
- `kubernetes/flux/apps.yaml`: `OCIRepository apps` and `Kustomization apps` (depends on `platform`).
- `kubernetes/apps/`, reconciled by Flux:
  - `agent-control` namespace (PSS restricted).
  - Selectorless `ollama` Service + EndpointSlice to `192.168.5.2:11434`.
  - `CiliumNetworkPolicy agent-control-egress`.
  - `CiliumClusterwideNetworkPolicy deny-host-loopback`.
- `kubernetes/verify/model-probe.yaml` and `task model:probe`: chat from `agent-control`; egress blocked there; host loopback blocked from `default`, which keeps internet access as a control check.
- `task model:check`: fails unless Ollama listens on exactly `127.0.0.1:11434` and the model is present.
- `task push:apps`. `task up` now pushes the apps layer and ends with `task model:probe`.
- `Taskfile.yml`: `MODEL: qwen3.5:9b`.

#### Changed
- `task push:*` prints Flux output only on failure.
- README (status, differences, trust zones, credentials, cost, requirements, quickstart, layout, roadmap, limitations), `docs/architecture.md` (components, built policies, Ollama path, apps layer), `docs/versions.md` (Ollama and model pins).

#### Removed
- Candidate models `gemma4:12b` and `ministral-3:8b`, deleted from the host with `ollama rm` after testing (about 14 GB).

### Rename to rust-agent-sandboxes (2026-11-26)

#### Changed
- GitHub repository renamed `mo-hamedaziz/claude-agent-sandboxes` → `mo-hamedaziz/rust-agent-sandboxes` (still private), with a new description; local folder renamed to `~/Desktop/rust-agent-sandboxes`; `origin` updated. Claude is no longer part of the project ([ADR-0008](docs/decisions/0008-free-local-model.md)).
- Artifact repository path in the local registry: `claude-agent-sandboxes/platform` → `rust-agent-sandboxes/platform` (`Taskfile.yml` `ARTIFACT_REPO`, `kubernetes/flux/platform.yaml`). Flux re-pointed and reconciled.
- `README.md` title.
- Older changelog entries and step logs keep the old name, as history. Artifacts under the old path remain in the registry volume (a few KB); they go away with `docker volume rm kind-registry-data`.

### Switch to a free local model and an own Rust runtime (2026-11-26)

#### Decided
- [ADR-0008](docs/decisions/0008-free-local-model.md): free local model through Ollama on the host instead of Claude Managed Agents. Supersedes ADR-0001.
- [ADR-0009](docs/decisions/0009-own-agent-runtime-in-rust.md): own agent runtime in Rust (`agent-loop`, `dispatcher`, `sandbox-worker`, `agent-cli`), tools exposed over MCP at the dispatcher. Supersedes ADR-0004.
- [ADR-0010](docs/decisions/0010-sandbox-egress-dispatcher-only.md): sandbox egress limited to the dispatcher. Supersedes ADR-0006.

#### Changed
- `README.md`: rewritten for the new design (architecture, trust zones, credentials, cost $0, requirements, roadmap steps 2–7, limitations).
- `docs/architecture.md`: runtime design (tool-call path, sandbox identity, MCP), planned network policies, the `cma-sandboxes` chart kept as a reference section.
- `docs/versions.md`: Ollama, model and Rust rows added; Claude Managed Agents pins moved to a "Dropped" section.
- ADR-0001, ADR-0004, ADR-0006 marked superseded.
- Verify namespace renamed from `cma-verify` to `sandbox-verify` (`kubernetes/platform/verify.yaml`, `kubernetes/verify/probe.yaml`, `Taskfile.yml`). Flux prunes the old namespace.

#### Removed from the plan
- `cma-sandboxes` chart, `cma-dispatcher` and `cma-sandbox` images, the `ant` CLI, the Claude API key and environment key.

### Step 1: cluster platform (2026-11-26)

#### Added
- `Taskfile.yml`: self-contained tasks for check, cluster, registry, Cilium, gVisor, Flux, artifact push, verify, `up` and `down`.
- `kubernetes/cluster/kind-config.yaml`: Kind cluster `claude-sandboxes`, 1 control plane + 1 worker, node image `kindest/node:v1.37.0` pinned by digest, `runsc` runtime and registry `config_path` containerd patches.
- `kubernetes/cluster/cilium-values.yaml`: Cilium 1.20.1 values, kube-proxy replacement, `socketLB.hostNamespaceOnly=true` for gVisor, Hubble relay and UI off.
- Local OCI registry `kind-registry` (`registry:3` by digest) on `localhost:5001`, attached to the `kind` network; containerd `hosts.toml` on every node; KEP-1755 `local-registry-hosting` ConfigMap.
- `kubernetes/flux/platform.yaml`: `OCIRepository` and `Kustomization` that reconcile `kubernetes/platform` from the registry.
- `kubernetes/platform/`: `RuntimeClass gvisor`, agent-sandbox v1.0.1 (Flux `GitRepository` + `Kustomization`, controller by digest), `cma-verify` namespace with a DNS-only policy.
- `kubernetes/verify/probe.yaml`: gVisor probe with a raw-IP egress check.
- `docs/steps/01-cluster-platform.md`: step log with results, drift test and footprint.

#### Changed
- kind upgraded from v0.31.0 to v0.33.0 on the development machine, to get the Kubernetes v1.37.0 node image.
- `docs/versions.md`: filled in every step 1 pin.
- `docs/architecture.md`: artifact flow and registry resolution.
- `README.md`: status, quickstart, repository layout, roadmap, differences table.

#### Verified
- `task up` passes end to end: gVisor kernel `4.19.0-gvisor`, ClusterIP DNS under gVisor, `api.anthropic.com` and `1.1.1.1` blocked.
- Flux recreates a deleted `RuntimeClass gvisor` from the artifact.

### Step 0: documentation and repository skeleton (2026-11-26)

#### Added
- `README.md`: project overview, architecture, trust zones, credentials, cost, requirements, roadmap, limitations, documentation conventions.
- `docs/architecture.md`: components, network policy model, sandbox pod internals, reconciliation layers.
- `docs/versions.md`: table of pinned versions.
- `docs/decisions/`: ADR index and template, ADR-0001 to ADR-0007.
- `docs/steps/00-docs-and-skeleton.md`: step 0 log.
- `NOTICE.md` and `LICENSES/Apache-2.0.txt`: attribution for adapted third-party work.
- `.gitignore`.

#### Repository
- Created the private GitHub repository `mo-hamedaziz/claude-agent-sandboxes` (first named `cma-local`, renamed the same day).

[Unreleased]: https://github.com/mo-hamedaziz/rust-agent-sandboxes/compare/v0.10.0...HEAD
[0.10.0]: https://github.com/mo-hamedaziz/rust-agent-sandboxes/compare/v0.9.0...v0.10.0
[0.9.0]: https://github.com/mo-hamedaziz/rust-agent-sandboxes/compare/v0.8.0...v0.9.0
[0.8.0]: https://github.com/mo-hamedaziz/rust-agent-sandboxes/releases/tag/v0.8.0
[0.7.0]: docs/releases/v0.7.0.md
[0.6.0]: docs/releases/v0.6.0.md
[0.5.0]: docs/releases/v0.5.0.md
[0.4.0]: docs/releases/v0.4.0.md
[0.3.1]: docs/releases/v0.3.1.md
[0.3.0]: docs/releases/v0.3.0.md
[0.2.1]: docs/releases/v0.2.1.md
[0.2.0]: docs/releases/v0.2.0.md
[0.1.1]: docs/releases/v0.1.1.md
[0.1.0]: docs/releases/v0.1.0.md
