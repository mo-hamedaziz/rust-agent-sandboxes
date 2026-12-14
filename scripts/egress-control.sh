#!/usr/bin/env bash
# Egress negative control (task egress:control), automated and failing closed:
#   1. a pod selected by the sandbox policies cannot reach the internet         (blocked)
#   2. with a temporary policy opening the internet for that pod, it can        (the probe works)
#   3. with that policy removed again, it cannot                                (blocked again)
# Step 2 proves the blocks in 1 and 3 are the policy, not a broken probe or a dead network.
# Any unexpected or missing answer is a FAIL. The pod and the temporary policy are always removed.
set -uo pipefail

S=agent-sandboxes
fail=0
pass() { echo "PASS $*"; }
bad() { echo "FAIL $*"; fail=1; }
IMAGE="localhost:5001/rust-agent-sandboxes/sandbox-worker@$(yq '.images[] | select(.name=="sandbox-worker") | .digest' kubernetes/apps/kustomization.yaml)"
MANIFEST=$(sed "s|\${IMAGE}|$IMAGE|" kubernetes/verify/egress-control.yaml)
pod_doc() { yq 'select(.kind == "Pod")' <<<"$MANIFEST"; }
open_doc() { yq 'select(.kind == "CiliumNetworkPolicy")' <<<"$MANIFEST"; }

cleanup() {
  kubectl -n $S delete cnp egress-control-open --ignore-not-found >/dev/null 2>&1
  kubectl -n $S delete pod egress-control --ignore-not-found --wait=false >/dev/null 2>&1
}
trap cleanup EXIT
cleanup
kubectl -n $S wait --for=delete pod/egress-control --timeout=60s >/dev/null 2>&1
pod_doc | kubectl apply -f - >/dev/null
kubectl -n $S wait pod/egress-control --for=condition=Ready --timeout=90s >/dev/null || { bad "control pod not ready"; exit 1; }

# probe -> "name=<rc> ip=<rc>": curl exit codes for a name (DNS + HTTPS) and a bare IP; 0 = reachable
probe() {
  kubectl -n $S exec egress-control -- bash -c '
    curl -s -m 5 -o /dev/null https://example.com; n=$?
    curl -s -m 5 -o /dev/null http://1.1.1.1; i=$?
    echo "name=$n ip=$i"' 2>/dev/null
}
# blocked: both probes answered and neither reached its target; open: both reached it
blocked() { [[ "$1" =~ ^name=([0-9]+)\ ip=([0-9]+)$ ]] && [ "${BASH_REMATCH[1]}" != 0 ] && [ "${BASH_REMATCH[2]}" != 0 ]; }
open() { [ "$1" = "name=0 ip=0" ]; }

r1=$(probe)
blocked "$r1" && pass "1. sandbox policy in force: internet blocked ($r1)" || bad "1. expected blocked, got: ${r1:-no answer}"

open_doc | kubectl apply -f - >/dev/null
r2=""
for _ in $(seq 15); do r2=$(probe); open "$r2" && break; sleep 2; done
open "$r2" && pass "2. temporary allow-world policy: the same probe reaches the internet ($r2)" \
  || bad "2. with egress opened the probe should succeed, got: ${r2:-no answer} (probe or network broken: steps 1 and 3 prove nothing)"

kubectl -n $S delete cnp egress-control-open >/dev/null
r3=""
for _ in $(seq 15); do r3=$(probe); blocked "$r3" && break; sleep 2; done
blocked "$r3" && pass "3. temporary policy removed: internet blocked again ($r3)" || bad "3. expected blocked again, got: ${r3:-no answer}"

exit $fail
