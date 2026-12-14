# Project rules for AI assistants

Standing rules for any Claude session working in this repository. They come from the project owner and override defaults.

## Handover at 60% context

- **When context usage reaches 60%**, proactively write or refresh [`docs/HANDOVER.md`](docs/HANDOVER.md) before doing more work, so the owner can resume in a new session or after context compaction without loss.
- Cover:
  - current state: what is running, the last commit and release;
  - progress since the last handover;
  - decisions made and their reasons;
  - open questions waiting on the owner;
  - the exact next steps;
  - how to resume (commands, and the tools the session depends on).
- Keep it one file, overwritten each time, dated at the top. **Never commit it on its own:** include it in the commit of the step or change it describes (the next commit you make), and push.
- A new session starts by reading `docs/HANDOVER.md`, then this file.

## Working rules

- **Commit and push after each step**, or after each self-contained change.
- **Document every change, decision and implementation** in its file:
  - README: overview, features, quickstart (kept short; details go to `docs/`, mapped in `docs/README.md`);
  - `docs/roadmap.md`: status and roadmap; `docs/getting-started.md`: requirements and tasks; `docs/security.md`: credentials and limitations; `CONTRIBUTING.md`: layout and conventions;
  - `CHANGELOG.md`: every change, newest first, under `[Unreleased]` until a release;
  - `docs/architecture.md`: current design;
  - `docs/versions.md`: every pin;
  - `docs/decisions/`: one ADR per decision;
  - `docs/steps/`: one log per roadmap step;
  - `docs/releases/`: release notes.
- **ADRs and step logs are history.** Never rewrite an accepted ADR: supersede it with a new one. Corrections may be added as dated notes.
- **Every check must be shown able to fail.** Pair each refusal with an accepted request, and prove new checks against a deliberate break.
- **Cost stays at $0.** No paid services or models. Free, local tools only.
- **Rust** for the project's own code. Apache-2.0 for the whole repository, and every file is original work: do not copy or adapt files from other projects (ADR-0032).
- **No details of the development machine** in the repository, commits, diagrams, recordings or release texts: no model, brand, device type, memory size or OS version. Say "host" or "development machine". State hardware only as its architecture (arm64/aarch64), and only where reproducibility needs it. Name macOS only where it is a real requirement.
- **No references to the inspiration article or to the demo the project started from** (names, URLs, titles, authors).
- **No mention of Claude in commit messages**: no `Co-Authored-By: Claude` trailer, no other Claude wording.
- **Do not rewrite git history** unless the owner asks.
- Releases follow the process in [`docs/releasing.md`](docs/releasing.md): the release gate is `task down && task up` from scratch.
