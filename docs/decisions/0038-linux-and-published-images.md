# ADR-0038: Linux hosts, and images published to ghcr.io

- Status: Accepted
- Date: 2026-12-14
- Implements: step 14
- Extends: [ADR-0011](0011-ollama-through-colima-gateway.md) (how pods reach Ollama); supersedes in part [ADR-0013](0013-images-built-in-colima-pinned-by-digest.md) (where released images come from)
- Revisits: the owner's "no CI for now" (2026-11-28), for two workflows run by hand

## Context

Until now the project ran on one kind of host: macOS on arm64, with Docker in Colima. Three things tied it there:

- **The host address.** Pods reach Ollama through Colima's gateway `192.168.5.2`, which forwards to the host's loopback. The address was written into seven files.
- **The tools.** The Taskfile and check scripts used BSD `date -j`/`-v`, `lsof`, `shasum`, a fixed Homebrew Python path, and `task check` required Colima.
- **The images.** Every `task up` built the five images in Colima for arm64 only and pushed them to a local registry.

A Linux host runs Docker natively. Its pods reach the host at the gateway of the `kind` network, and nothing there forwards to the host's loopback. An amd64 host also needs amd64 images.

## Decision

**One setting for the host address.** `HOST_ADDRESS` joins `MODEL` in the `cluster-settings` ConfigMap, which Flux substitutes into the apps manifests (the Ollama EndpointSlice, `agent-control`'s egress rule, the loopback guard). `scripts/host-address.sh` works it out:
- **On Colima:** `192.168.5.2`, as before. Ollama keeps listening on `127.0.0.1` only.
- **On Linux:** the IPv4 gateway of the `kind` network, which is the host's own address on that bridge. Ollama listens on that address only (`OLLAMA_HOST`): it is reachable from containers on the `kind` network, and not from the LAN or the host's other interfaces. `task model:check` refuses any other listener, on either host.
- **The loopback guard keeps its DNS exception on Linux too.** kind gives every node that same gateway as resolver and redirects its port 53 to Docker's embedded DNS, as on Colima. The roadmap had planned to make the exception Colima-only; it is needed on both.

**Portable commands.** Dates go through `jq`; checksums use `sha256sum`/`sha512sum` or `shasum`; listeners are found with `lsof` or `ss`; the MCP SDK venv takes the first Python 3.10+ found. `task check` requires Colima on macOS and a working Docker on Linux. Scripts read pinned images through `scripts/pinned-image.sh` instead of assuming the local registry.

**Released images come from ghcr.io.** `ghcr.io/mo-hamedaziz/rust-agent-sandboxes/<name>`, for `linux/amd64` and `linux/arm64`:
- **Built by `publish-images.yml`**, a GitHub workflow run by hand only. Each architecture builds natively on its own free runner (no emulation), from the same `rust/Dockerfile`, and the pair is joined into one multi-arch image tagged with the commit.
- **Pinned by digest** in `kubernetes/apps/kustomization.yaml` (`task images:pin-published SHA=…`), as before; only `newName` changes. `task up` pulls them through a ghcr.io pull-through cache (like quay.io's, [ADR-0029](0029-quay-pull-through-cache.md)) and builds nothing.
- **Local builds stay** for development: `task image:NAME` builds in Colima (or local Docker), pushes to the local registry and pins it there. A release pins published images again.
- **Version tags:** the same workflow with `-f version=vX.Y.Z` adds the tag to the images pinned at that ref.

**Linux `agent-cli`** in each release: the static (musl) binaries copied out of the published `agent-cli` image, for x86_64 and aarch64. `task release:binary` refuses any that names a home folder.

**Proof on Linux: `linux-proof.yml`**, also run by hand. On a free x86_64 runner it installs the pinned tools (`scripts/linux-tools.sh`, each checked by SHA-256) and runs `task up MODEL=none`. Then it starts Ollama on the host address with a small model and runs `task model:probe`, which checks the path from `agent-control` to Ollama and the loopback guard. The full gate with the real model stays local on macOS.

**No CI on push.** Both workflows have only `workflow_dispatch`. The owner's choice of no automatic CI stands; these are tools a person starts.

## Consequences

- A Linux host (x86_64 or arm64) with Docker can run the project. Running it with a model needs Ollama started on the host address. The CPU-only runner proves only that the path works; it cannot show whether a model is fast enough.
- On Linux, Ollama is reachable from every container on the `kind` network, which includes the registry and the pull-through caches, and not only from pods. Inside the cluster, the guard still limits it to `agent-control`.
- Released images depend on ghcr.io being up; the pull-through cache softens a slow pull. A missing published digest stops `task up` early with a message.
- GitHub-hosted runners and ghcr.io are free for a public repository ([ADR-0037](0037-public-repository-fresh-history.md)). The workflows hold no secret beyond the job's own `GITHUB_TOKEN`, scoped to `packages: write` for publishing.
- Third-party actions are pinned by commit: `actions/checkout`, `actions/setup-node`, `actions/upload-artifact`.
