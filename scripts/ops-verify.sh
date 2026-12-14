#!/usr/bin/env bash
# Operations checks (task ops:verify):
#   1. quota and limit range in agent-sandboxes: present, respected, and rejecting oversized pods
#   2. the egress negative control (scripts/egress-control.sh)
#   3. Hubble: the relay answers, and it recorded the control's policy drops and its allowed flows
set -uo pipefail

S=agent-sandboxes
fail=0
pass() { echo "PASS $*"; }
bad() { echo "FAIL $*"; fail=1; }

# --- 1. quota -----------------------------------------------------------------------------------
hard=$(kubectl -n $S get resourcequota agent-sandboxes -o jsonpath='{.status.hard.pods}/{.status.hard.limits\.memory}/{.status.hard.count/sandboxclaims\.extensions\.agents\.x-k8s\.io}/{.status.hard.persistentvolumeclaims}/{.status.hard.requests\.storage}')
used=$(kubectl -n $S get resourcequota agent-sandboxes -o jsonpath='{.status.used.pods}')
[ "$hard" = "8/5Gi/6/4/4Gi" ] && pass "quota: pods 8, limits.memory 5Gi, sandboxclaims 6, PVCs 4, storage 4Gi (pods in use: $used)" || bad "quota: hard limits $hard"
pod() { cat <<YAML
apiVersion: v1
kind: Pod
metadata: {name: quota-probe, namespace: $S}
spec:
  securityContext: {runAsNonRoot: true, runAsUser: 65534, seccompProfile: {type: RuntimeDefault}}
  containers:
    - name: c
      image: busybox@sha256:a7dbc319b1438115a207e11930dc4bb3e643dcb3ec0bdd694bb36cd8fad289ec
      command: ["true"]
      securityContext: {allowPrivilegeEscalation: false, capabilities: {drop: ["ALL"]}}
      resources: {limits: {cpu: "$1", memory: "$2"}}
YAML
}
small=$(pod 100m 64Mi | kubectl create --dry-run=server -f - 2>&1)
big=$(pod 4 4Gi | kubectl create --dry-run=server -f - 2>&1)
grep -q "created (server dry run)" <<<"$small" && pass "limit range: a normal pod is admitted (control)" || bad "limit range: normal pod refused: $small"
grep -q "maximum memory usage per Container is 1Gi" <<<"$big" && pass "limit range: a 4 CPU / 4Gi container is refused" || bad "limit range: oversized pod: $big"

# --- 2. egress negative control ----------------------------------------------------------------
start=$(date -u +%Y-%m-%dT%H:%M:%SZ)   # Hubble flows are read from this run only
scripts/egress-control.sh || fail=1

# --- 3. Hubble ----------------------------------------------------------------------------------
flows=$(scripts/hubble.sh observe --namespace $S --pod egress-control --since "$start" --last 2000 -o json 2>/dev/null)
n=$(grep -c . <<<"$flows")
[ "$n" -gt 0 ] && pass "hubble: relay answered with $n flows for the control pod" || bad "hubble: no flows from the relay"
denied=$(jq -r 'select(.flow.verdict=="DROPPED" and .flow.drop_reason_desc=="POLICY_DENIED" and .flow.IP.destination=="1.1.1.1") | 1' <<<"$flows" | wc -l | tr -d ' ')
[ "$denied" -gt 0 ] && pass "hubble: policy drops to 1.1.1.1 recorded ($denied flows, POLICY_DENIED)" || bad "hubble: no POLICY_DENIED flows to 1.1.1.1"
dns=$(jq -r 'select(.flow.verdict=="DROPPED" and .flow.l7.dns.query=="example.com.") | 1' <<<"$flows" | wc -l | tr -d ' ')
[ "$dns" -gt 0 ] && pass "hubble: DNS queries for example.com dropped by the L7 DNS policy ($dns flows)" || bad "hubble: no dropped DNS flows for example.com"
fwd=$(jq -r 'select(.flow.verdict=="FORWARDED" and .flow.IP.destination=="1.1.1.1") | 1' <<<"$flows" | wc -l | tr -d ' ')
[ "$fwd" -gt 0 ] && pass "hubble: the same destination FORWARDED while the control opened egress ($fwd flows): drops are the policy's doing" || bad "hubble: no forwarded flows from step 2"

exit $fail
