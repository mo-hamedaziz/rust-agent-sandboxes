#!/usr/bin/env bash
# Checks the dispatcher end to end (task dispatcher:verify):
#   1. probe Job in agent-control, with the agent loop's identity: sessions, MCP (both lifecycles),
#      tools in the gVisor sandbox, egress blocked from the sandbox, isolation between sessions
#   2. cleanup: claims and sandboxes of finished sessions are gone, the warm pool refills
#   3. authentication and authorization with real TokenReview; every refusal is paired with an
#      accepted request from the same place, so a broken check cannot pass
#   4. network: who can reach which dispatcher port, and the dispatcher's own egress, with controls
set -uo pipefail

S=agent-sandboxes C=agent-control
fail=0
pass() { echo "PASS $*"; }
bad() { echo "FAIL $*"; fail=1; }
image() { scripts/pinned-image.sh "$1"; }
DISPATCHER_IMAGE=$(image dispatcher)
WORKER_IMAGE=$(image sandbox-worker)
DISP=dispatcher.$S.svc.cluster.local
# How pods reach the host (Ollama), as task flux:bootstrap set it (ADR-0038).
HOST_ADDRESS=$(kubectl -n flux-system get configmap cluster-settings -o jsonpath='{.data.HOST_ADDRESS}')

kubectl -n $S rollout status deploy/dispatcher --timeout=120s >/dev/null && pass "dispatcher: rolled out" || bad "dispatcher: not ready"

# --- 1. probe ----------------------------------------------------------------------------------
kubectl -n $C delete job dispatcher-probe --ignore-not-found --wait >/dev/null
sed "s|\${IMAGE}|$DISPATCHER_IMAGE|" kubernetes/verify/dispatcher-probe.yaml | kubectl apply -f - >/dev/null
kubectl -n $C wait job/dispatcher-probe --for=condition=Complete --timeout=180s >/dev/null 2>&1 || bad "probe: job did not complete"
out=$(kubectl -n $C logs job/dispatcher-probe 2>&1)
sed -nE 's/^(PASS|FAIL) /\1 probe: /p' <<<"$out"
grep -q '^FAIL' <<<"$out" && fail=1
read -r _ sbx_a sbx_b < <(grep '^SANDBOXES' <<<"$out" || echo "SANDBOXES none none")

# --- 2. cleanup --------------------------------------------------------------------------------
left=1 claims=1
for _ in $(seq 30); do
  left=$(kubectl -n $S get sandbox,pod -o name 2>/dev/null | grep -cE "/($sbx_a|$sbx_b)$")
  claims=$(kubectl -n $S get sandboxclaim -l app.kubernetes.io/managed-by=dispatcher -o name 2>/dev/null | wc -l | tr -d ' ')
  [ "$left" -eq 0 ] && [ "$claims" -eq 0 ] && break
  sleep 2
done
[ "$left" -eq 0 ] && [ "$claims" -eq 0 ] && pass "cleanup: claims, sandboxes and pods of both sessions deleted" \
  || bad "cleanup: $left sandbox objects and $claims claims left"
want=$(kubectl -n $S get sandboxwarmpool sandbox -o jsonpath='{.spec.replicas}')
for _ in $(seq 30); do
  [ "$(kubectl -n $S get sandboxwarmpool sandbox -o jsonpath='{.status.readyReplicas}')" = "$want" ] && break
  sleep 2
done
[ "$(kubectl -n $S get sandboxwarmpool sandbox -o jsonpath='{.status.readyReplicas}')" = "$want" ] \
  && pass "cleanup: warm pool refilled to $want ready sandboxes" || bad "cleanup: warm pool not refilled"

# --- client pods -------------------------------------------------------------------------------
# One curl-capable pod in agent-control (allowed to the control API) and one in default (no access).
client() { # client <name> <namespace>
  kubectl apply -f - >/dev/null <<YAML
apiVersion: v1
kind: Pod
metadata: {name: $1, namespace: $2, labels: {app.kubernetes.io/managed-by: task}}
spec:
  automountServiceAccountToken: false
  terminationGracePeriodSeconds: 0
  securityContext: {runAsNonRoot: true, runAsUser: 65534, seccompProfile: {type: RuntimeDefault}}
  containers:
    - name: c
      image: $WORKER_IMAGE
      command: ["sleep", "600"]
      securityContext: {allowPrivilegeEscalation: false, readOnlyRootFilesystem: true, capabilities: {drop: ["ALL"]}}
      volumeMounts: [{name: ca, mountPath: /etc/in-cluster-ca, readOnly: true}]
  # The CA bundle, where trust-manager publishes it (agent-control); optional elsewhere.
  volumes: [{name: ca, configMap: {name: in-cluster-ca, optional: true}}]
YAML
}
client verify-client $C
client verify-outsider default
kubectl -n $C wait pod/verify-client --for=condition=Ready --timeout=60s >/dev/null
kubectl -n default wait pod/verify-outsider --for=condition=Ready --timeout=60s >/dev/null
cleanup() { kubectl -n $C delete pod verify-client --wait=false >/dev/null 2>&1; kubectl -n default delete pod verify-outsider --wait=false >/dev/null 2>&1; }
trap cleanup EXIT

warm=$(kubectl -n $S get pod -l app.kubernetes.io/name=sandbox,agents.x-k8s.io/warm-pool-sandbox --field-selector=status.phase=Running -o jsonpath='{.items[0].metadata.name}')

# status <ns> <pod> <container> <url> [token-or-@file]: HTTP status of a GET, 000 when no connection.
# The certificate is verified against the in-cluster CA where the pod has it, and not checked
# otherwise (-k), so that 000 always means "no connection", not "untrusted certificate".
status() {
  local ns=$1 pod=$2 ctr=$3 url=$4 token=${5:-}
  local auth=""
  case "$token" in
    "") ;;
    @*) auth="-H \"Authorization: Bearer \$(cat ${token#@})\"" ;;
    *) auth="-H 'Authorization: Bearer $token'" ;;
  esac
  kubectl -n "$ns" exec "$pod" -c "$ctr" -- bash -c "tls=-k; [ -f /etc/in-cluster-ca/ca.crt ] && tls='--cacert /etc/in-cluster-ca/ca.crt'; curl -s -m 5 \$tls -o /dev/null -w '%{http_code}' $auth '$url'" 2>/dev/null
}
expect() { [ "$2" = "$1" ] && pass "$3 ($2)" || bad "$3: want $1, got ${2:-nothing}"; }

# --- 3. authentication and authorization ---------------------------------------------------------
tok() { kubectl create token "$@" --duration 10m; }
LOOP=$(tok agent-loop -n $C --audience agent-dispatcher)
LOOP_API_AUD=$(tok agent-loop -n $C)                               # audience: the API server
OTHER=$(tok default -n $C --audience agent-dispatcher)             # right audience, wrong account
SBX_POD=$(tok sandbox -n $S --audience agent-dispatcher --bound-object-kind Pod --bound-object-name "$warm")
SBX_NOPOD=$(tok sandbox -n $S --audience agent-dispatcher)         # sandbox account, not bound to a pod

CTL=https://$DISP:8081/v1/sessions
expect 200 "$(status $C verify-client c $CTL "$LOOP")"         "auth control API: agent-loop token accepted"
expect 401 "$(status $C verify-client c $CTL)"                 "auth control API: no token"
expect 401 "$(status $C verify-client c $CTL "$LOOP_API_AUD")" "auth control API: agent-loop token for another audience"
expect 403 "$(status $C verify-client c $CTL "$OTHER")"        "auth control API: another service account"
expect 403 "$(status $C verify-client c $CTL "$SBX_POD")"      "auth control API: stolen sandbox token"

NEXT="https://$DISP:8080/v1/sandbox/next?wait=1"
expect 204 "$(status $S "$warm" relay "$NEXT" @/var/run/secrets/agent-dispatcher/token)" "auth sandbox API: relay's own token accepted (idle)"
expect 401 "$(status $S "$warm" relay "$NEXT")"                "auth sandbox API: no token"
expect 403 "$(status $S "$warm" relay "$NEXT" "$SBX_NOPOD")"   "auth sandbox API: sandbox token not bound to a pod"
expect 403 "$(status $S "$warm" relay "$NEXT" "$LOOP")"        "auth sandbox API: agent-loop token"

# --- 4. network --------------------------------------------------------------------------------
# Same URLs as the accepted requests above, so 000 here is the policy, not a dead port.
expect 000 "$(status $C verify-client c "https://$DISP:8080/v1/sandbox/next")" "network: agent-control cannot reach the sandbox API"
expect 000 "$(status $S "$warm" executor "$CTL")"              "network: sandboxes cannot reach the control API"
expect 000 "$(status default verify-outsider c "$CTL")"        "network: other namespaces cannot reach the control API"
expect 000 "$(status default verify-outsider c "https://$DISP:8080/v1/sandbox/next")" "network: other namespaces cannot reach the sandbox API"

# The dispatcher's own egress, from an ephemeral container in its pod (same network identity).
# Note: each run adds one finished ephemeral container to the dispatcher pod spec.
dpod=$(kubectl -n $S get pod -l app.kubernetes.io/name=dispatcher -o jsonpath='{.items[0].metadata.name}')
# The command often finishes before `kubectl debug -i` attaches, so read its logs instead.
ctr=verify-egress-$RANDOM
kubectl -n $S debug "pod/$dpod" --profile=restricted --image="$WORKER_IMAGE" --container=$ctr -q -- \
  bash -c 'for u in https://10.96.0.1/version http://1.1.1.1 http://'"$HOST_ADDRESS"':11434; do curl -k -s -m 5 -o /dev/null -w "%{http_code} " $u; done; echo end' >/dev/null 2>&1
dbg=""
for _ in $(seq 30); do
  dbg=$(kubectl -n $S logs "$dpod" -c $ctr 2>/dev/null)
  grep -q end <<<"$dbg" && break
  sleep 1
done
read -r api internet mac _ <<<"$dbg"
[ -n "$api" ] && [ "$api" != 000 ] && pass "network: dispatcher reaches the API server ($api)" || bad "network: dispatcher cannot reach the API server (${api:-none})"
expect 000 "$internet" "network: dispatcher cannot reach the internet"
expect 000 "$mac"      "network: dispatcher cannot reach the host address ($HOST_ADDRESS)"

exit $fail
