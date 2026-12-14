#!/usr/bin/env bash
# Prints the address pods use to reach a service on the host (Ollama), for `task flux:bootstrap`,
# which hands it to the apps manifests as ${HOST_ADDRESS} (ADR-0038). HOST_ADDRESS overrides it.
#   - Colima: its user-mode gateway 192.168.5.2 (host.lima.internal), which forwards to the host's
#     127.0.0.1, so Ollama keeps listening on loopback only.
#   - Docker on Linux: the IPv4 gateway of the `kind` network, the host's own address on that
#     bridge (and the resolver kind gives every node). Ollama listens on that address.
set -euo pipefail
if [ -n "${HOST_ADDRESS:-}" ]; then echo "$HOST_ADDRESS"; exit 0; fi
if [ "$(docker context show 2>/dev/null)" = colima ]; then echo 192.168.5.2; exit 0; fi
gw=$(docker network inspect kind -f '{{range .IPAM.Config}}{{.Gateway}} {{end}}' 2>/dev/null \
  | tr ' ' '\n' | grep -m1 -E '^[0-9]+\.[0-9]+\.[0-9]+\.[0-9]+$' || true)
if [ -z "$gw" ]; then
  echo "ERROR: the docker network 'kind' has no IPv4 gateway (create the cluster first, or set HOST_ADDRESS)" >&2
  exit 1
fi
echo "$gw"
