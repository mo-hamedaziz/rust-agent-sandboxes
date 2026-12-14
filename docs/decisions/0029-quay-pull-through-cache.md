# ADR-0029: A pull-through cache for quay.io in Colima

- Status: Accepted
- Date: 2026-11-29

## Context

`task up` pulls the Cilium, Hubble, cert-manager and trust-manager images from quay.io into new Kind nodes on every run. On a slow connection, `cilium:install` timed out (5 minutes) three times on 2026-11-28/29, before any check ran.

## Decision

- **Cache:**
  - `task registry:up` also runs `kind-quay-cache`: the pinned registry image in proxy mode for `https://quay.io`, on the kind network, data in the Docker volume `kind-quay-cache-data`.
  - `task registry:hosts` points every node's containerd at it for quay.io, with quay.io itself as the fallback.
- **Integrity:** images are still referenced by digest, so the cache cannot change what runs.

## Consequences

- After the first run, quay.io images come from the VM: the next `task up` got through Cilium at once.
- The cache keeps growing until its volume is removed (`docker volume rm kind-quay-cache-data`).
- Other registries (registry.k8s.io, Docker Hub, GitHub) are not cached. They hold few images here.

## Alternatives considered

- **A longer Helm timeout:** it only waits longer on the same slow pulls.
- **`kind load docker-image`:** it handles images pinned by digest poorly, and must be repeated for every image.
