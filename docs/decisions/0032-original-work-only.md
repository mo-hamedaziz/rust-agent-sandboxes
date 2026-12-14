# ADR-0032: Every file is original work; no third-party attribution

- Status: Accepted
- Date: 2026-12-05
- Supersedes: the adapted-files parts of [ADR-0016](0016-apache-2.0-license.md) (Apache-2.0 for the whole repository stays)

## Context

Seven files had been adapted from third-party work under Apache-2.0: `Taskfile.yml`, `kubernetes/cluster/kind-config.yaml`, `kubernetes/cluster/cilium-values.yaml`, `kubernetes/platform/gvisor-runtimeclass.yaml`, `kubernetes/platform/agent-sandbox.yaml`, `kubernetes/platform/verify.yaml` and `kubernetes/verify/probe.yaml`. Apache-2.0 section 4 requires a derived file to keep its attribution, so each carried an "Adapted from" header, `NOTICE.md` listed them, and `LICENSES/Apache-2.0.txt` kept the third party's copy of the license. The project owner asked for every mention of that work to be removed from the repository.

## Decision

- **Rewrite the seven files as original work, then remove the attribution.** Each was written again from what it has to do: the cluster, Cilium, gVisor, agent-sandbox and probe settings follow the Kind, Cilium, gVisor, agent-sandbox and Flux documentation, and the Taskfile's bootstrap tasks (`check`, `cluster:create`, `cilium:install`, `cilium:upgrade`, `gvisor:install`, `flux:install`, `verify`) have new bodies. Behaviour is unchanged, and the full `task up` proves it.
- Remove the "Adapted from" headers, the `NOTICE.md` entry, and `LICENSES/`. `NOTICE.md` keeps the project's copyright line and the note on Anthropic's `cma-sandboxes` chart, whose design was studied but none of whose files are used.
- Remove every other mention from the README, changelog, release notes, ADRs, step logs, version table, scripts, task descriptions and code comments. ADRs and step logs are edited in place for this, at the owner's request.
- From now on, no file is copied or adapted from another project (CLAUDE.md).

## Consequences

- The whole repository is original work under Apache-2.0, with one copyright holder.
- Git history keeps the earlier files and their attribution; it is not rewritten.
- The probe's egress check targets `https://example.com` instead of an Anthropic host; it still counts four checks, so `task up` still reports 199.

## Alternatives considered

- **Keep the headers and the `NOTICE.md` entry, remove the other mentions:** the legal minimum while the files stay derived, but not what the owner asked.
- **Remove the attribution without rewriting the files:** breaks Apache-2.0 section 4.
