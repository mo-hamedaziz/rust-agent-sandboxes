#!/usr/bin/env bash
# Run the hubble CLI against the in-cluster relay through a temporary port-forward.
#   scripts/hubble.sh observe --namespace agent-sandboxes --verdict DROPPED
set -euo pipefail
PORT=${HUBBLE_PORT:-4245}
kubectl -n kube-system port-forward svc/hubble-relay "$PORT:80" >/dev/null 2>&1 &
pf=$!
trap 'kill $pf 2>/dev/null || true' EXIT
for _ in $(seq 50); do nc -z 127.0.0.1 "$PORT" 2>/dev/null && break; sleep 0.2; done
hubble --server "127.0.0.1:$PORT" "$@"
