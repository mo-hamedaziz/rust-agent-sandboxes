# ADR-0013: Build images in Colima, push to the local registry, pin by digest in git

- Status: Accepted; superseded in part by [ADR-0038](0038-linux-and-published-images.md) (released images are published to ghcr.io; local builds remain for development)
- Date: 2026-11-27

## Context

Step 3 adds the project's first container image, `sandbox-worker`. The image has to be:

- built for arm64 Linux, from macOS;
- reachable by the Kind nodes;
- deployed through Flux like everything else, with the exact image a manifest runs recorded in git.

## Decision

- **Build** with `docker build` against Colima's Docker engine. It runs natively on arm64, so no cross-compiler or emulation is needed.
- The Dockerfile is multi-stage: `rust:1.97.1-alpine` builds a static musl binary, and `alpine:3.24` is the runtime. Both base images are pinned by digest. BuildKit cache mounts keep the cargo registry and `target/` between builds.
- **Push** to the local registry as `localhost:5001/rust-agent-sandboxes/<name>:<short-sha>`, with `-dirty` added when `rust/` has uncommitted changes. Kind nodes already map `localhost:5001` to the registry (step 1).
- **Pin:** `task image:sandbox-worker` writes the pushed digest into the `images:` list of `kubernetes/apps/kustomization.yaml`.
  - The manifests name the image `sandbox-worker`, and kustomize rewrites it to `localhost:5001/...@sha256:...`.
  - A kustomize `configurations` entry teaches the image transformer where `SandboxTemplate` keeps its containers.
- **Deploy** with `task push:apps`, as for any manifest change. The digest change is committed with the code that produced it.
- **Rebuild only when missing:** `task up` checks that the pinned digest exists in the registry (`image:ensure`). It rebuilds only if the image is gone, for example after deleting the registry volume.

## Consequences

- Git records exactly which image runs. Rolling back a commit rolls back the image.
- Builds are not bit-for-bit reproducible. A rebuild from the same commit yields a different digest, which must then be committed.
- The Alpine packages (`bash`, `coreutils`, `curl`, `findutils`, `grep`, `sed`, `tini`) are not version-pinned. The base image digest fixes the Alpine release; the installed versions are recorded in `docs/versions.md`.
- No CI and no remote registry, consistent with the $0 rule.

## Alternatives considered

- **`kind load docker-image`:** skips the registry, but there is then no digest for Flux to pin, and the load must be redone for every node.
- **Cross-compiling on macOS** (`cargo zigbuild` or a musl cross toolchain): extra tooling for the same arm64 output that Colima already builds natively.
- **Flux image automation** (`ImageRepository`, `ImagePolicy`, `ImageUpdateAutomation`): designed to write commits back to a Git remote. Here the source is an OCI artifact pushed from the working tree, so a task that edits the file is simpler.
- **Tag-only references (`:latest`):** nothing in git would say which image runs, and nodes cache tags.
