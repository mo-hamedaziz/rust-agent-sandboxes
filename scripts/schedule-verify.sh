#!/usr/bin/env bash
# Checks scheduled runs (task schedule:verify, ADR-0022):
#   1. the example CronJob is deployed suspended, one run at a time, as its own token-less account
#   2. a run started while another session holds its workspace fails cleanly (409, Job Failed)
#   3. two runs made from the CronJob's own job template (only the workspace name changed) complete
#      with the real model, and continue one workspace: journal.log has one line per run, read back
#      deterministically through the dispatcher
#   4. network: a scheduled-run pod reaches the agent loop (the runs above); another pod in
#      agent-control does not, and a scheduled-run pod reaches nothing else
set -uo pipefail

# Every check here needs a model turn (ADR-0033).
if [ "${MODEL:-}" = none ]; then
  echo "SKIP scheduled runs: each run is a turn of the model (16 checks): needs a model (MODEL=none)"
  exit 0
fi

C=agent-control S=agent-sandboxes
CRON=workspace-journal
PORT=${DISPATCHER_PORT:-18082}
WS=sched-verify-$RANDOM
fail=0
pass() { echo "PASS $*"; }
bad() { echo "FAIL $*"; fail=1; }
expect() { [ "$2" = "$1" ] && pass "$3 ($2)" || bad "$3: want $1, got ${2:-nothing}"; }

# --- dispatcher access (deterministic reads of the workspace) ------------------------------------
kubectl -n $S port-forward svc/dispatcher "$PORT:8081" >/dev/null 2>&1 &
pf=$!
cleanup() {
  kill $pf 2>/dev/null
  kubectl -n $C delete job sched-verify-busy sched-verify-1 sched-verify-2 --ignore-not-found --wait=false >/dev/null 2>&1
  kubectl -n $C delete pod sched-neighbour sched-impostor --ignore-not-found --wait=false >/dev/null 2>&1
  kubectl -n $S delete pvc "workspace-ws-$WS" --ignore-not-found --wait=false >/dev/null 2>&1
}
trap cleanup EXIT
TOKEN=$(kubectl create token agent-loop -n $C --audience agent-dispatcher --duration 30m)
# https through the port-forward: the certificate is for the Service name, so resolve that name
# to the forward and verify against the in-cluster CA.
HOST=dispatcher.$S.svc.cluster.local
CA=$(mktemp); kubectl -n $S get configmap in-cluster-ca -o jsonpath='{.data.ca\.crt}' >"$CA"
BASE=https://$HOST:$PORT
# Workspaces of scheduled runs belong to the scheduled-run account (ADR-0024): act for it, as the
# agent loop does.
RUNNER=system:serviceaccount:$C:scheduled-run
curl() { command curl --cacert "$CA" --resolve "$HOST:$PORT:127.0.0.1" -H "x-on-behalf-of: $RUNNER" "$@"; }
for _ in $(seq 100); do curl -s -o /dev/null "$BASE/v1/sessions" && break; sleep 0.2; done
curl -s -o /dev/null "$BASE/v1/sessions" || { bad "dispatcher not reachable through port-forward on :$PORT"; exit 1; }
api() { curl -s -m 120 -X "$1" -H "Authorization: Bearer $TOKEN" -H 'content-type: application/json' "$BASE$2" ${3:+-d "$3"}; }
bash_in() {
  curl -s -m 120 -X POST -H "Authorization: Bearer $TOKEN" -H 'content-type: application/json' \
    -H 'accept: application/json, text/event-stream' -H 'mcp-protocol-version: 2025-06-18' \
    "$BASE/v1/sessions/$1/mcp" \
    -d "$(jq -nc --arg c "$2" '{jsonrpc:"2.0",id:1,method:"tools/call",params:{name:"bash",arguments:{command:$c}}}')" |
    jq -r '.result.content[0].text // .error.message'
}
claim_gone() { for _ in $(seq 60); do kubectl -n $S get sandboxclaim "ws-$1" >/dev/null 2>&1 || return 0; sleep 1; done; return 1; }

# run_job <name>: a Job from the CronJob's template, on workspace $WS; prints its final state
run_job() {
  kubectl -n $C create job --from=cronjob/$CRON "$1" --dry-run=client -o json |
    jq --arg ws "$WS" '.spec.template.spec.containers[0].args |= map(if . == "journal" then $ws else . end)' |
    kubectl apply -f - >/dev/null
  for _ in $(seq 300); do
    st=$(kubectl -n $C get job "$1" -o jsonpath='{range .status.conditions[?(@.status=="True")]}{.type} {end}' 2>/dev/null)
    case "$st" in *Complete*) echo Complete; return ;; *Failed*) echo Failed; return ;; esac
    sleep 2
  done
  echo Timeout
}

# --- 1. the CronJob -------------------------------------------------------------------------------
expect "true Forbid scheduled-run false" \
  "$(kubectl -n $C get cronjob $CRON -o jsonpath='{.spec.suspend} {.spec.concurrencyPolicy} {.spec.jobTemplate.spec.template.spec.serviceAccountName} {.spec.jobTemplate.spec.template.spec.automountServiceAccountToken}')" \
  "cronjob: $CRON is suspended, one run at a time, service account scheduled-run without a token"
expect "" "$(kubectl -n $C get rolebinding,clusterrolebinding -A -o json | jq -r '.items[] | select(.subjects[]? | .kind=="ServiceAccount" and .name=="scheduled-run") | .metadata.name')" \
  "cronjob: no role binding grants scheduled-run anything"

# --- 2. a run on a busy workspace fails cleanly ---------------------------------------------------
hold=$(api POST /v1/sessions "{\"workspace\":\"$WS\"}" | jq -r '.id // empty')
[ -n "$hold" ] && pass "busy: session $hold holds workspace $WS" || bad "busy: could not open a session on $WS"
st=$(run_job sched-verify-busy)
logs=$(kubectl -n $C logs job/sched-verify-busy 2>&1)
[ "$st" = Failed ] && grep -q "HTTP 409.*in use" <<<"$logs" && pass "busy: the run failed with the dispatcher's refusal ($(grep -o 'HTTP 409.*' <<<"$logs" | head -1))" \
  || bad "busy: run state $st: $logs"
api DELETE "/v1/sessions/$hold" >/dev/null
claim_gone "$WS"

# --- 3. two runs continue one workspace -----------------------------------------------------------
for n in 1 2; do
  started=$(date +%s)
  st=$(run_job "sched-verify-$n")
  logs=$(kubectl -n $C logs "job/sched-verify-$n" 2>&1)
  expect Complete "$st" "run $n: Job from the CronJob's template finished in $(( $(date +%s) - started ))s"
  grep -q "workspace $WS" <<<"$logs" && grep -q 'journal.log' <<<"$logs" \
    && pass "run $n: session on workspace $WS ran the command ($(grep -m1 -o '\$ .*journal.log' <<<"$logs" | cut -c1-60)...)" \
    || bad "run $n: no command on journal.log in the output: $(tail -5 <<<"$logs")"
  claim_gone "$WS" || bad "run $n: claim ws-$WS left behind"
done
sid=$(api POST /v1/sessions "{\"workspace\":\"$WS\"}" | jq -r '.id // empty')
out=$(bash_in "$sid" "wc -l < journal.log; cat journal.log")
api DELETE "/v1/sessions/$sid" >/dev/null
lines=$(sed -n 3p <<<"$out" | tr -d ' ')
expect 2 "$lines" "runs: journal.log in workspace $WS has one line per run, read back through the dispatcher"
claim_gone "$WS"
expect 204 "$(curl -s -o /dev/null -w '%{http_code}' -X DELETE -H "Authorization: Bearer $TOKEN" "$BASE/v1/workspaces/$WS")" "runs: workspace $WS deleted"

# --- 4. network -------------------------------------------------------------------------------------
# Both probe pods use the sandbox-worker image (bash, curl). The impostor carries the scheduled-run
# label: it shows what a scheduled-run pod can reach besides the agent loop.
WORKER_IMAGE="localhost:5001/rust-agent-sandboxes/sandbox-worker@$(yq '.images[] | select(.name=="sandbox-worker") | .digest' kubernetes/apps/kustomization.yaml)"
probe_pod() { # probe_pod <name> <label value>
  kubectl apply -f - >/dev/null <<YAML
apiVersion: v1
kind: Pod
metadata: {name: $1, namespace: $C, labels: {app.kubernetes.io/name: $2, app.kubernetes.io/managed-by: task}}
spec:
  automountServiceAccountToken: false
  terminationGracePeriodSeconds: 0
  securityContext: {runAsNonRoot: true, runAsUser: 65534, seccompProfile: {type: RuntimeDefault}}
  containers:
    - name: c
      image: $WORKER_IMAGE
      command: ["sleep", "600"]
      securityContext: {allowPrivilegeEscalation: false, readOnlyRootFilesystem: true, capabilities: {drop: ["ALL"]}}
YAML
}
probe_pod sched-neighbour neighbour
probe_pod sched-impostor scheduled-run
kubectl -n $C wait pod/sched-neighbour pod/sched-impostor --for=condition=Ready --timeout=60s >/dev/null
code() { kubectl -n $C exec "$1" -- curl -k -s -m 5 -o /dev/null -w '%{http_code}' "$2" 2>/dev/null; }
HEALTH=https://agent-loop.$C.svc.cluster.local:8080/healthz
expect 200 "$(code sched-impostor $HEALTH)" "network: a scheduled-run pod reaches the agent loop"
expect 000 "$(code sched-neighbour $HEALTH)" "network: another pod in agent-control does not"
expect 000 "$(code sched-impostor http://ollama.$C.svc.cluster.local:11434/api/version)" "network: a scheduled-run pod cannot reach Ollama"
expect 000 "$(code sched-impostor https://dispatcher.$S.svc.cluster.local:8081/v1/sessions)" "network: a scheduled-run pod cannot reach the dispatcher"
expect 000 "$(code sched-impostor http://1.1.1.1)" "network: a scheduled-run pod cannot reach the internet"
expect 200 "$(code sched-neighbour http://ollama.$C.svc.cluster.local:11434/api/version)" "network: the other pod still reaches Ollama (control for the selector change)"

exit $fail
