# ADR-0007: No inner-loop tool (Tilt)

- Status: Accepted
- Date: 2026-11-26

## Context

Tilt (or Skaffold) automates the edit, build, load and redeploy loop for services under development. The question was whether the project needs one to orchestrate its services declaratively. The project owner only wants a reconciliation loop.

## Decision

Do not use Tilt or Skaffold. Flux is the only reconciliation loop ([ADR-0003](0003-flux-with-local-oci-registry.md)); building and pushing images is a `task` target.

## Consequences

- One fewer tool. Redeploying a Rust component is: build, push the image to the local registry, push the manifest artifact; Flux applies it.
- If the Rust inner loop becomes painful, revisit with a new ADR. Known constraints for that case: sandbox pods are created by the agent-sandbox controller, so Tilt would need `k8s_kind('SandboxTemplate', image_json_path=...)`; `live_update` does not work with read-only root filesystems; `tilt down` must not manage the platform layer.

## Alternatives considered

- **Tilt:** good multi-service dashboard and rebuild loop, but it is a development-time tool, not a reconciler.
- **Skaffold:** same category.
