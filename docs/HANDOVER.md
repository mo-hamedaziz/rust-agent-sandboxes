# Handover

- **Date:** 2026-12-14
- **Last commit:** see `git log -1`; it carries this handover (step 15, workspace version 0.10.0).
- **Latest release:** `v0.9.0`. **`v0.10.0` (step 15, OpenAI-compatible model API) is in progress:** code, tests, docs and the cluster proof through Ollama's `/v1` are done; the release steps remain (Next steps).
- **Read this first, then [`CLAUDE.md`](../CLAUDE.md)** for the standing rules.

## Current state

- **Step 15, OpenAI-compatible model API** ([step log](steps/15-openai-compatible-model-api.md), [ADR-0039](decisions/0039-openai-compatible-model-api.md)): `MODEL_API=ollama|openai`, `MODEL_URL`, `MODEL_API_KEY` (Secret `model-api-key`), `MODEL_REASONING_EFFORT` (default `none`), `MODEL_CA_FILE`; module `model` in the agent loop; 94 Rust tests; `agent:verify` 19 checks (full mode 255). Proven in the cluster with `qwen3.5:9b` through Ollama's `/v1`. Hosted providers are documented, not set up (egress rule, CA bundle, key).
- **Step 14, Linux support and published images** ([step log](steps/14-linux-and-published-images.md), [ADR-0038](decisions/0038-linux-and-published-images.md)):
  - `HOST_ADDRESS` in `cluster-settings` (`scripts/host-address.sh`): Colima `192.168.5.2`, Linux the `kind` network's gateway; the loopback guard's port-53 exception is needed on both;
  - portable tasks and checks; `task check` needs Colima on macOS only;
  - images on ghcr.io for amd64 + arm64 from `publish-images.yml` (run by hand), pinned with `task images:pin-published SHA=<short>`; `kind-ghcr-cache` pull-through cache; `task up` builds nothing;
  - `linux-proof.yml` (run by hand): `task up MODEL=none` on x86_64 then `model:probe` with `qwen3:0.6b`;
  - Linux `agent-cli` (x86_64, aarch64, static) from the published image in `task release:binary`.
- **Proven for v0.9.0:** Linux x86_64 (`linux-proof.yml`) 256 checks, 202 passed, 0 failed, 54 skipped, plus `model:probe` with `qwen3:0.6b`; macOS gate 253/253, both with the 0.9.0 images from ghcr.io.
- **The repository is public, with a fresh history** ([ADR-0037](decisions/0037-public-repository-fresh-history.md)); the old one is `rust-agent-sandboxes-archive`, private and archived (read-only) on GitHub, kept by the owner's choice; a full git bundle is on the owner's machine outside the repository.
- **Checks:** full mode **253** on macOS; Linux model-free **256** (202 passed, 54 skipped). Rust has **86 tests**.
- **Runtime:** the cluster is up and Ollama is running (`brew services`), kept running by the owner's choice; `task down` and `brew services stop ollama` free the memory.
- **Local clone cleaned (2026-12-14):** the old history's objects were purged from `.git` (reflog expired, `git gc --prune=now`), and `cargo clean` freed the Rust build cache; `agent-cli` was rebuilt. Colima keeps running: the owner's other containers use it.
- **Owner decisions still standing:**
  - no CI on push; the two workflows are run by hand only (ADR-0038, owner's choice 2026-12-14);
  - Linux with a model: the path is proven with a tiny model, the full agent checks with a model stay macOS-proven;
  - the larger model and a Claude backend are later improvements; kagent and Agent Substrate are deferred (ADR-0030);
  - the handover always goes into the step's commit; commit messages never mention Claude;
  - no file is copied or adapted from another project, and the demo the project started from is never named;
  - commits use `mohamedaziz0801@gmail.com` (repo-local `git config user.email`).

## Open questions for the owner

- None.

## Next steps

- **Finish v0.10.0:**
  1. `gh workflow run publish-images.yml -f ref=$(git rev-parse HEAD)`; `task images:pin-published SHA=<short>`; commit, push;
  2. `gh workflow run linux-proof.yml -f ref=<full SHA of the pin commit>`;
  3. `task down && task up` (the gate, `MODEL_API=ollama`), and `task flux:bootstrap MODEL_API=openai` + `task agent:verify MODEL_API=openai` with the published images;
  4. changelog `[Unreleased]` → `[0.10.0]`, release notes, releasing table, README status, handover; commit, push, `task push:platform push:apps`;
  5. `task agent:cli --force`, `task release:artifacts VERSION=v0.10.0`, tag, `gh release create`, `gh workflow run publish-images.yml -f ref=v0.10.0 -f version=v0.10.0`.
- **After it:** no planned step remains; the later improvements in [docs/roadmap.md](roadmap.md) are candidates for the owner to pick.
- Each step: its own ADR, step log, new checks shown able to fail (and SKIP lines for what needs a model), full `task down && task up` gate, release.
- **Later improvements** ([docs/roadmap.md](roadmap.md)): a larger model; reach beyond the host; reliability; a Claude model backend, opt-in; kagent and Agent Substrate (ADR-0030); CI; read-only package mirrors; egress profiles per person; possibly a ghcr.io pull-through cache.

## Resume

```bash
colima start                       # 6 CPU / 12 GiB profile
brew services start ollama         # model qwen3.5:9b is already pulled (skip with MODEL=none)
cd rust-agent-sandboxes && task up # about 12 min: cluster, images, every check and the summary; task up MODEL=none without a model
task agent:run                     # the demo (agent-cli reaches https://agents.localhost:8443; no port-forward)
```

Session tooling outside the repo (all free):
- **Rust:** Homebrew rustup is keg-only, so cargo is at `/opt/homebrew/opt/rustup/bin`; `task rust:check` adds it to `PATH`.
- **Diagrams:** the diagram-design skill is at `~/.claude/skills/diagram-design` (commit `795eec4`, MIT). Playwright for preview and export is in the venv `~/.cache/diagram-design-venv`, with its browser in `~/Library/Caches/ms-playwright`. Rebuild steps are in [`docs/diagrams/README.md`](diagrams/README.md).
- **Demo video:** recorded with VHS 0.12.1 (`brew install vhs`): `vhs docs/demo/demo.tape`, with the cluster up.

## Decisions this session (all recorded)

- **Runtime:** free local model and own Rust runtime instead of Claude Managed Agents (ADR-0008, -0009). Sandbox egress to the dispatcher only (ADR-0010). Ollama reached through the Colima gateway, guarded by Cilium (ADR-0011).
- **Sandbox design:** relay/executor split (ADR-0012); images built in Colima and pinned by digest (ADR-0013).
- **License:** Apache-2.0 for the whole repository (ADR-0016, superseding MIT, ADR-0014).
- **Dispatcher and agent loop:** two APIs with service-account identity and MCP per session (ADR-0015); agent loop reached through port-forward only (ADR-0017).
- **Operations:** session lifecycle in three layers, with sessions bound to their pod UID (ADR-0018). No in-cluster encryption on a single node (ADR-0019), now planned for step 7. Process limits: `RLIMIT_NPROC` 256, a sweep after each command, kubelet `podPidsLimit` 2048 (ADR-0020).
- **Diagrams:** diagram-design skill, default skin, SVGs with system fonts in `<picture>` for light and dark.
- **Git history:** the owner first chose not to rewrite it (2026-11-27), then asked for it on 2026-12-14: a new repository with one commit ([ADR-0037](decisions/0037-public-repository-fresh-history.md)).

## Owner decisions (2026-11-27, latest)

- **macOS:** keep it named where it is a real requirement (Homebrew, Colima `vz`, the `aarch64-apple-darwin` binary). Nothing else to generalize.
- **Unreleased changes** on `main` ship with **v0.2.0**, together with step 7. No v0.1.2.
- **Go ahead with step 7**, then run a **full end-to-end verification** of everything built so far:
  - a clean `task down && task up`;
  - every check task;
  - the demo;
  - the Rust tests;
  - a review of the docs against reality.
