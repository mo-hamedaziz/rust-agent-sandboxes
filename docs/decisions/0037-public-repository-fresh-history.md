# ADR-0037: Public repository with a fresh history

- Status: Accepted
- Date: 2026-12-14
- Unblocks: step 14 (published images, a free x86_64 runner)

## Context

Step 14 needs the repository public: ghcr.io packages and GitHub-hosted runners are free for public repositories only. The files on `main` are clean, but the history is not. Earlier commits, the tags `v0.1.0` to `v0.7.0` and their source archives hold wording the project no longer carries (the credit to the demo it started from, details of the development machine) and an author address the owner no longer uses for this project. The owner chose on 2026-11-27 not to rewrite history, and on 2026-12-14 asked for it.

Two ways were weighed:

- **Squash and force-push to the same GitHub repository.** Simple, but GitHub keeps replaced commits reachable by their hash, and the repository's activity page lists the force-push with the old head. Once public, the old history could still be read.
- **A new GitHub repository that only ever held the new history.** Nothing old is reachable from it.

A second finding: the released `agent-cli` binaries contain the builder's home folder, in the source paths Rust keeps for panic messages (`~/.cargo/registry/...`, written out in full).

## Decision

- **History:** one commit of the current tree, authored with the project address, replaces the history. Earlier history is described by the changelog, the step logs and the ADRs, which stay as they are.
- **GitHub:** the old repository is renamed `rust-agent-sandboxes-archive` and stays private, as a full backup with its releases. A new `rust-agent-sandboxes` gets the new commit; it is made public once its content is checked. The owner may delete the archive later.
- **Releases:** only `v0.8.0` is published again, on the new commit, with a rebuilt `agent-cli`. Its source is that of the gated v0.8.0; only documentation and the host build of `agent-cli` changed, so the gate is not repeated. Versions before it keep their changelog entries and release notes; their tags and GitHub releases are gone.
- **Binaries:** `task agent:cli` builds with `--remap-path-prefix` (the home folder becomes `~`, the repository `.`), and the new `task release:binary` refuses a binary that still contains the home folder. `release:artifacts` ends with it.

## Consequences

- Old links to tags before `v0.8.0`, such as those in the v0.1.0 and v0.1.1 release notes, no longer resolve. The changelog's version links point to the release notes in `docs/releases/` instead.
- Commit hashes named in step logs and handovers refer to the old history (kept in the archive repository).
- `release:binary` was shown able to fail: it refused the v0.8.0 binary built before the change, and accepted the rebuilt one.
- Container images are built inside Docker, away from the home folder; step 14, which publishes them, checks them the same way.

*Note, 2026-12-14:* the owner chose to keep `rust-agent-sandboxes-archive` rather than delete it; it is archived on GitHub (read-only) and stays private.
