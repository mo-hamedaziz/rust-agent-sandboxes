#!/usr/bin/env bash
# Prints the image the cluster runs for NAME, as pinned in kubernetes/apps/kustomization.yaml:
# <newName>@<digest>, from the local registry (built here) or ghcr.io (published, ADR-0038).
set -euo pipefail
[ $# -eq 1 ] || { echo "usage: $0 NAME" >&2; exit 2; }
k="$(dirname "$0")/../kubernetes/apps/kustomization.yaml"
ref=$(yq ".images[] | select(.name == \"$1\") | .newName + \"@\" + .digest" "$k")
[ -n "$ref" ] && [ "$ref" != "@" ] || { echo "ERROR: no pinned image named $1" >&2; exit 1; }
echo "$ref"
