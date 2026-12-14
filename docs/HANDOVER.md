# Handover

- **Date:** 2026-12-14
- **Last commit:** the single commit of the new public history (ADR-0037); it carries this handover. `git log` shows only it.
- **Latest release:** `v0.8.0` (step 13, workspace sync), republished on the new commit with a rebuilt `agent-cli`.
- **Read this first, then [`CLAUDE.md`](../CLAUDE.md)** for the standing rules.

## Current state

- **The repository is public, with a fresh history** ([ADR-0037](decisions/0037-public-repository-fresh-history.md), 2026-12-14): one commit in a new `mo-hamedaziz/rust-agent-sandboxes`; the old repository is private as `mo-hamedaziz/rust-agent-sandboxes-archive` (all 53 commits, 11 tags and releases), and a full git bundle is on the owner's machine outside the repository. `task agent:cli` strips the home folder from the binary; `task release:binary` refuses one that names it.
- **Roadmap steps 0 to 13 are done.** Step 13, Workspace sync ([`docs/steps/13-workspace-sync.md`](steps/13-workspace-sync.md), [ADR-0036](decisions/0036-workspace-sync.md)):
  - `agent-cli workspaces push DIR NAME`, `pull NAME DIR` (`--exclude`), `agent-cli mcp --workspace NAME --sync DIR`;
  - `PUT`/`GET /v1/workspaces/{name}/files` on the agent loop and the dispatcher; the dispatcher runs a short session on the workspace with one internal tool (`workspace_unpack`/`workspace_pack`, refused when called by name);
  - shared archive rules in `sandbox-protocol` (feature `archive`): no links, no climbing paths, never through a link, caps 8 MiB compressed / 128 MiB / 10,000 entries, checked before writing;
  - `task sync:verify` (21 checks) in `task up`.
- Step 12 (v0.7.0): egress profiles `none`, `packages`, `git` ([ADR-0035](decisions/0035-egress-profiles.md)).
- Step 11 (v0.6.0) built the egress proxy itself ([ADR-0034](decisions/0034-egress-proxy.md)).
- **Checks:** full mode **253** (the release gate). Rust has **86 tests**.
- **Runtime:** shut down after the gate (cluster deleted, Ollama stopped). Colima keeps running: the owner's other containers use it.
- **Owner decisions still standing:**
  - no CI for now;
  - the larger model and a Claude backend are later improvements;
  - kagent and Agent Substrate are deferred (ADR-0030);
  - the handover always goes into the step's commit;
  - commit messages never mention Claude (no `Co-Authored-By: Claude` trailer);
  - no file is copied or adapted from another project, and the demo the project started from is never named;
  - the repository is public (2026-12-14), with one fresh commit; the archive repository stays private until the owner deletes it;
  - commits use `mohamedaziz0801@gmail.com` (repo-local `git config user.email`); earlier commits show the university address.
- **Watch item:** gates failed on slow ghcr.io and quay.io pulls; quay.io is cached ([ADR-0029](decisions/0029-quay-pull-through-cache.md)), ghcr.io is not. Step 11's first run hit a Cilium install timeout on a cold quay.io pull; rerunning `task up` resumes.

## Open questions for the owner

- **Deleting the archive repository** `rust-agent-sandboxes-archive` once the owner no longer wants it on GitHub (it is private; nothing depends on it).

## Next steps

- **Step 14, Linux support and published images (v0.9.0)** is next, when the owner says go; the repository being public was its prerequisite, now met. Check published images for the home folder the way `release:binary` checks `agent-cli`.
- Then step 15: OpenAI-compatible model API (v0.10.0).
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
