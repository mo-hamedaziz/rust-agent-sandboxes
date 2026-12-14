#!/usr/bin/env bash
# Installs the command-line tools `task up` needs on a Linux host, at the versions in
# docs/versions.md, each checked against the SHA-256 below before it is kept (ADR-0038).
#   scripts/linux-tools.sh DIR            kind, kubectl, helm, cilium, hubble, flux, task, yq into DIR
#   scripts/linux-tools.sh DIR ollama     also Ollama (1.5 GB), unpacked to DIR/ollama/
# Docker, jq, zstd, openssl, nc, curl, Python 3.10+, Node.js and a Rust toolchain (rustup) are
# expected from the distribution. Used by .github/workflows/linux-proof.yml.
set -euo pipefail
[ $# -ge 1 ] || { echo "usage: $0 DIR [ollama]" >&2; exit 2; }
dir=$1; mkdir -p "$dir"
case "$(uname -m)" in
  x86_64) arch=amd64 ;;
  aarch64 | arm64) arch=arm64 ;;
  *) echo "unsupported architecture $(uname -m)" >&2; exit 1 ;;
esac

# name, url (ARCH is replaced), sha256 for amd64, sha256 for arm64, path inside the archive ("" = the file itself)
tools=(
  "kind|https://github.com/kubernetes-sigs/kind/releases/download/v0.33.0/kind-linux-ARCH|aee6151561422756b764a4ae28e7f44cda5af5a9eead3cc9985112b1de8d8e0d|20022bee6cfcd5086cb7234d218e3454e6090022f2a8f55d1fa7fcf42c3867a2|"
  "kubectl|https://dl.k8s.io/release/v1.37.0/bin/linux/ARCH/kubectl|6129359f4e1f3848a5572ccb0b26cf28b8ca08cef38c95a765b2f64a2c961a2f|922df28df248cc00a9e025f947704f1d1482de64ece54cfe57e61f19eaf1eef3|"
  "helm|https://get.helm.sh/helm-v4.1.4-linux-ARCH.tar.gz|70b2c30a19da4db264dfd68c8a3664e05093a361cefd89572ffb36f8abfa3d09|13d03672be289045d2ff00e4e345d61de1c6f21c1257a45955a30e8ae036d8f1|linux-ARCH/helm"
  "cilium|https://github.com/cilium/cilium-cli/releases/download/v0.20.3/cilium-linux-ARCH.tar.gz|b987ad0d195310d3fc96553aa7bcd41d1e97b64713ecdfee3eb48dd27e1ec7d7|fa1bd66b407ec205e88746fc0b17590a247f255bf71bb9dfb0008b14d158f68d|cilium"
  "hubble|https://github.com/cilium/hubble/releases/download/v1.20.4/hubble-linux-ARCH.tar.gz|78ed68bd56d244bf2691ae4ba186d78e87e6814df58573d6de6089d0e5d7ddd8|cccecf20e204c0bcbb2635c5efc9672fea0e33a58d01f04e94324caddb572250|hubble"
  "flux|https://github.com/fluxcd/flux2/releases/download/v2.10.1/flux_2.10.1_linux_ARCH.tar.gz|967365ff84aabc97871827ff33713ef0c09f62dd83c18759e3a5e39adcea9285|da18ddb25c9614405d9e2f13ad014fd660bfcbe7218674cabf9325db73f811e2|flux"
  "task|https://github.com/go-task/task/releases/download/v3.54.0/task_linux_ARCH.tar.gz|680859dbb4d881a9c72d4d9a8f510825450849af8567deacd7302c01124416fb|d7189d439d4a6058e39e1b2acd7c8b27acd4856691b408f23b242e4294e1df5b|task"
  "yq|https://github.com/mikefarah/yq/releases/download/v4.54.3/yq_linux_ARCH|129534601871538efe0ba4c5e62a34fb1d5f469bcb975c4fddeb467d82974973|89f69310b61b68d1245065a1241d1fc843f7a36cd6103ffd77ad987613bd1b67|"
)
ollama="ollama|https://github.com/ollama/ollama/releases/download/v0.40.18/ollama-linux-ARCH.tar.zst|b82649006cb5b54ed1237fa2d1a26a7f939a4fd03150033759acbff7ff315adf|63f01dae3b65641866991e75e2aecb7aed8a4041f4c2c3c7d92862c5a47ebed6|"
[ "${2:-}" = ollama ] && tools+=("$ollama")

work=$(mktemp -d); trap 'rm -rf "$work"' EXIT
for entry in "${tools[@]}"; do
  IFS='|' read -r name url sum_amd64 sum_arm64 inner <<<"$entry"
  url=${url//ARCH/$arch}; inner=${inner//ARCH/$arch}
  want=$sum_amd64; [ "$arch" = arm64 ] && want=$sum_arm64
  file="$work/$(basename "$url")"
  curl -fsSL --retry 3 -o "$file" "$url"
  got=$(sha256sum "$file" | cut -d' ' -f1)
  [ "$got" = "$want" ] || { echo "ERROR: $name: sha256 $got, expected $want" >&2; exit 1; }
  case "$file" in
    *.tar.zst) mkdir -p "$dir/$name"; zstd -q -d -c "$file" | tar -x -f - -C "$dir/$name" ;;
    *.tar.gz) tar -x -z -f "$file" -C "$work" "$inner"; install -m 0755 "$work/$inner" "$dir/$name" ;;
    *) install -m 0755 "$file" "$dir/$name" ;;
  esac
  echo "$name: $(basename "$url") sha256 OK"
done
