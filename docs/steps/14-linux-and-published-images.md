# Step 14: Linux support and published images

- Date: 2026-12-14
- Status: Done
- Decision: [ADR-0038](../decisions/0038-linux-and-published-images.md)
- Before it: the repository made public with a fresh history ([ADR-0037](../decisions/0037-public-repository-fresh-history.md))

## Goal

Run the project on a Linux host, x86_64 or arm64, as well as on macOS with Colima, and stop building the images on every `task up`: publish them for both architectures, pin them, pull them. Prove it with `task up` on x86_64 Linux.

## What was built

- **The host address as a setting.** `HOST_ADDRESS` joins `MODEL` in `cluster-settings`; `scripts/host-address.sh` gives Colima's `192.168.5.2`, or the `kind` network's gateway on Linux. Flux substitutes it into the Ollama EndpointSlice, `agent-control-egress` and `deny-host-loopback`; `model:probe` and the checks read it.
- **Portable tasks and checks.** `jq` for dates, `sha256sum`/`sha512sum` or `shasum`, `lsof` or `ss`, GNU-compatible `mktemp` templates, the first Python 3.10+ for the MCP SDK venv. `task check` needs Colima on macOS only. `model:check` wants Ollama on exactly one address: `127.0.0.1` on Colima, the host address on Linux. `scripts/pinned-image.sh` replaces six copies of `localhost:5001/…` in the checks.
- **Published images.** `.github/workflows/publish-images.yml`, run by hand: native builds on `ubuntu-24.04` and `ubuntu-24.04-arm`, joined into one multi-arch image per name, tagged with the commit. `task images:pin-published SHA=…` pins the index digests and refuses an image that lacks either architecture. `image:ensure` checks published images instead of rebuilding them; a ghcr.io pull-through cache (`kind-ghcr-cache`) serves the nodes. `task image:NAME` still builds locally, and now pins `newName` too.
- **Linux `agent-cli`.** `task release:binary` copies the static binaries for x86_64 and aarch64 out of the published `agent-cli` image and refuses any that names a home folder.
- **Linux proof.** `.github/workflows/linux-proof.yml`, run by hand: the pinned tools from `scripts/linux-tools.sh` (each checked by SHA-256), `task up MODEL=none`, then Ollama on the host address with `qwen3:0.6b` and `task model:probe`.

## Problems found on the way

- **`actions/checkout` cannot fetch a short commit.** The first publish run failed in checkout: the action fetches a short SHA as a branch or tag name. The workflows take a full SHA, a branch or a tag.
- **The roadmap planned to make the loopback guard's DNS exception Colima-only; it is needed on Linux too.** kind gives every node the host address as resolver on both kinds of host, and redirects its port 53 to Docker's embedded DNS. The Linux proof's DNS control passes with the exception in place.
- **`docker buildx imagetools inspect --format '{{.Manifest.Digest}}'`** prints the default text instead of the digest; `{{json .Manifest}}` and `jq` give it.

## Verification

- **Linux, x86_64** (GitHub runner, 4 CPUs, Docker 28): `task up MODEL=none` from nothing in 12 to 14 minutes, the images pulled from ghcr.io (amd64), `HOST_ADDRESS=172.18.0.1`: **256 checks, 202 passed, 0 failed, 54 skipped** (the model checks). Then `model:check` (Ollama on `172.18.0.1:11434` only) and `model:probe` with `qwen3:0.6b`: chat from `agent-control`, the loopback guard, and both controls pass. Same result twice: with the images built at `ac46528` ([run](https://github.com/mo-hamedaziz/rust-agent-sandboxes/actions/runs/49281256543)) and with the 0.9.0 images built at `e23e703` ([run](https://github.com/mo-hamedaziz/rust-agent-sandboxes/actions/runs/49287133676)).
- **macOS, arm64:** `task down && task up` from scratch with `qwen3.5:9b`, the images pulled from ghcr.io (arm64) through the cache: **253 checks, 253 passed**, with both image sets.
- **Shown able to fail:**
  - a wrong `HOST_ADDRESS` (`192.168.5.3`) fails `model:probe`'s Ollama and chat checks, and the right one passes them again;
  - `images:pin-published` refuses a commit with no images and a single-architecture image, leaving the pins unchanged;
  - `release:binary` refused the earlier unstripped macOS binary ([ADR-0037](../decisions/0037-public-repository-fresh-history.md)).
- **Linux binaries:** the x86_64 and aarch64 `agent-cli` taken out of the published image are static ELF files, and both run (`agent-cli --version`, each architecture's image under Docker).
- Rust: `task rust:check` passes (86 tests); no Rust code changed in this step except the version.
