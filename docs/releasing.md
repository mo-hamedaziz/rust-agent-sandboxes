# Versioning and releases

The project follows [Semantic Versioning](https://semver.org/). Before 1.0, a minor version may change anything. A release is:

- a git tag `vX.Y.Z` and a GitHub release, whose notes come from the [changelog](../CHANGELOG.md);
- `agent-cli` binaries attached to the release, each with its SHA-256: arm64 macOS (`aarch64-apple-darwin`), built on the host, and Linux x86_64 and aarch64 (`*-unknown-linux-musl`, static), copied out of the published `agent-cli` image;
- the five images on ghcr.io for amd64 and arm64, pinned by digest and tagged `vX.Y.Z` (since v0.9.0, [ADR-0038](decisions/0038-linux-and-published-images.md));
- the Flux artifacts of that commit, tagged `vX.Y.Z` in the local registry by `task release:artifacts VERSION=vX.Y.Z`.

The workflows are run by hand; nothing runs on a push. `task up` pulls the pinned published images and builds nothing; an image pinned to the local registry (during development) is rebuilt if its digest is missing.

Release steps:
0. Publish the images: commit and push the code, then `gh workflow run publish-images.yml -f ref=$(git rev-parse HEAD)`; when it is done, `task images:pin-published SHA=$(git rev-parse --short HEAD)` (the short commit it ran on), commit and push. Prove Linux: `gh workflow run linux-proof.yml -f ref=$(git rev-parse HEAD)`.
1. `task down && task up`: a clean build and every check, from the repository alone.
2. Move the changelog's `[Unreleased]` entries under the new version.
3. Commit and push, then `task push:platform push:apps`.
4. `task release:artifacts VERSION=vX.Y.Z`. It ends with `task release:binary`, which packages `agent-cli` and refuses a binary that contains the builder's home folder (`task agent:cli` builds with `--remap-path-prefix`; [ADR-0037](decisions/0037-public-repository-fresh-history.md)).
5. `git tag -a vX.Y.Z` and push the tag.
6. `gh release create`, attaching `dist/agent-cli-*`.
7. `gh workflow run publish-images.yml -f ref=vX.Y.Z -f version=vX.Y.Z`: tags the pinned images `vX.Y.Z` on ghcr.io.

The history was replaced by a single commit on 2026-12-14, in a new public repository ([ADR-0037](decisions/0037-public-repository-fresh-history.md)). Only `v0.8.0` has a tag and a GitHub release there; the versions before it are listed for the record, with their changelog entries and release notes.

| Version | Date | Contents |
|---|---|---|
| [v0.1.0](../CHANGELOG.md#010---2026-11-27) | 2026-11-27 | Steps 0–6: platform, model, sandboxes, dispatcher, agent loop and CLI, operations |
| [v0.1.1](../CHANGELOG.md#011---2026-11-27) | 2026-11-27 | Process limits in sandboxes: a fork bomb fails inside its command instead of killing the sandbox ([step 6b](steps/06b-process-limits.md)) |
| [v0.2.0](../CHANGELOG.md#020---2026-11-27) | 2026-11-27 | Step 7: persistent named workspaces, scheduled runs, TLS to the dispatcher from an in-cluster CA ([release notes](releases/v0.2.0.md)) |
| [v0.2.1](../CHANGELOG.md#021---2026-11-28) | 2026-11-28 | `read` returns files as stored (line numbers opt-in); `task model:agent-eval`; step 7 closed; diagrams for step 7 ([release notes](releases/v0.2.1.md)) |
| [v0.3.0](../CHANGELOG.md#030---2026-11-29) | 2026-11-29 | Step 8, Access: service-account tokens and per-person ownership, TLS on the agent loop, durable sessions, a web UI, a Gateway on 127.0.0.1 in place of port-forward ([release notes](releases/v0.3.0.md)) |
| [v0.3.1](../CHANGELOG.md#031---2026-12-01) | 2026-12-01 | The demo shows the web UI (`task demo:record`); `agent-cli ui` retries after a stale connection; step 9 planned as interoperability ([release notes](releases/v0.3.1.md)) |
| [v0.4.0](../CHANGELOG.md#040---2026-12-01) | 2026-12-01 | Step 9, Interoperability: any MCP client uses the sandboxes through `agent-cli mcp` ([release notes](releases/v0.4.0.md)) |
| [v0.5.0](../CHANGELOG.md#050---2026-12-06) | 2026-12-06 | Step 10, Model optional: `task up MODEL=none` runs the platform for MCP clients only; checks report what they skip ([release notes](releases/v0.5.0.md)) |
| [v0.6.0](../CHANGELOG.md#060---2026-12-08) | 2026-12-08 | Step 11, Egress proxy: the sandboxes' only way out, per-session check, allow-list (empty by default), TLS name, byte cap, audit ([release notes](releases/v0.6.0.md)) |
| [v0.7.0](../CHANGELOG.md#070---2026-12-09) | 2026-12-09 | Step 12, Egress profiles in use: `none`, `packages`, `git`, chosen per session; pip, npm and git in the sandbox ([release notes](releases/v0.7.0.md)) |
| [v0.8.0](../CHANGELOG.md#080---2026-12-09) | 2026-12-09 | Step 13, Workspace sync: `agent-cli workspaces push` and `pull`, `agent-cli mcp --sync`; no links or paths outside the folder ([release notes](releases/v0.8.0.md)) |
| [v0.9.0](../CHANGELOG.md#090---2026-12-14) | 2026-12-14 | Step 14, Linux support and published images: Linux hosts (x86_64, arm64), images on ghcr.io for both architectures, Linux `agent-cli`; first release of the public repository ([release notes](releases/v0.9.0.md)) |
| [v0.10.0](../CHANGELOG.md#0100---2026-12-14) | 2026-12-14 | Step 15, OpenAI-compatible model API: `MODEL_API=openai` for vLLM, LM Studio, llama.cpp, Ollama's `/v1` and hosted providers; key from a Secret ([release notes](releases/v0.10.0.md)) |
