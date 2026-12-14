# ADR-0003: Flux with a local OCI registry for reconciliation

- Status: Accepted
- Date: 2026-11-26

## Context

The cluster state should be declarative and continuously reconciled, not applied by hand. Flux needs a source to reconcile from. The manifests should not have to leave the machine for every change, and the setup must be free.

## Decision

- Use **Flux** as the only reconciliation loop for everything above the bootstrap layer.
- Run a **local OCI registry** (`registry:2`) as a Docker container attached to the `kind` network.
- Publish the `kubernetes/` tree with `flux push artifact`; Flux reconciles it through an `OCIRepository` and `Kustomization` objects.
- The same registry stores the project's container images, so `kind load` is not needed.
- The bootstrap layer (Colima, Kind, Cilium, gVisor binaries, registry, Flux itself) stays in the `Taskfile`, because Flux cannot install what it runs on.

## Consequences

- Drift is corrected automatically; the cluster always matches the last pushed artifact.
- A change needs one push command instead of a commit and a `git push`. Git history still records the changes because the artifacts are built from committed files.
- The registry is one more container to run; it stores data in a Docker volume.
- Helm charts can be delivered as Flux `HelmRelease` objects, with kustomize post-renderer patches instead of rendered YAML, if the `cma-sandboxes` chart works that way (checked in step 3).

## Alternatives considered

- **Git source on GitHub:** real GitOps, but every cluster change needs a push to GitHub and the cluster needs credentials for a private repository.
- **Argo CD:** heavier (UI, Redis, repo server) in a 12 GiB VM, for a dashboard that is not needed.
- **Plain `kubectl apply -k`:** no reconciliation loop.
