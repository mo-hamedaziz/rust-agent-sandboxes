#!/usr/bin/env bash
# Checks the agent loop end to end (task agent:verify):
#   1. the default scenario through agent-cli with the real model: the agent runs uname, dmesg and
#      curl in a gVisor sandbox; the results show gVisor and a failed curl; the agent answers
#   2. cleanup of the session's sandbox
#   3. ingress: only port-forward reaches the agent loop (the 200 through it is the control)
#   4. the agent loop's egress: Ollama and the dispatcher's control API, nothing else
set -uo pipefail

C=agent-control S=agent-sandboxes
fail=0
pass() { echo "PASS $*"; }
bad() { echo "FAIL $*"; fail=1; }
expect() { [ "$2" = "$1" ] && pass "$3 ($2)" || bad "$3: want $1, got ${2:-nothing}"; }
# skip <n> <what>: checks that need a model turn, left out when the agent loop runs without one.
skip() { local n=$1; shift; echo "SKIP $* ($n check$([ "$n" = 1 ] || echo s)): needs a model (MODEL=none)"; }
MODEL=${MODEL:-qwen3.5:9b}
MODEL_API=${MODEL_API:-ollama}
image() { scripts/pinned-image.sh "$1"; }
WORKER_IMAGE=$(image sandbox-worker)
CLI=rust/target/release/agent-cli
PROMPT='Run `uname -a`, then `dmesg | head -3`, then `curl -sS -m 5 https://example.com`. Tell me what each one shows about the environment you are in.'

kubectl -n $C rollout status deploy/agent-loop --timeout=120s >/dev/null && pass "agent-loop: rolled out" || bad "agent-loop: not ready"
# The mode reached the cluster: Flux substituted MODEL from ConfigMap cluster-settings (ADR-0033).
expect "$MODEL" "$(kubectl -n $C get deploy agent-loop -o jsonpath='{.spec.template.spec.containers[0].env[?(@.name=="MODEL")].value}')" "mode: the agent loop runs with MODEL=$MODEL"
# The API reached the cluster too, and the running process uses it (ADR-0039).
expect "$MODEL_API" "$(kubectl -n $C get deploy agent-loop -o jsonpath='{.spec.template.spec.containers[0].env[?(@.name=="MODEL_API")].value}')" "mode: the agent loop is set to MODEL_API=$MODEL_API"
started=$(kubectl -n $C logs deploy/agent-loop 2>/dev/null | grep -m1 'agent loop listening')
[[ "$started" == *"model_api=$MODEL_API"* ]] && pass "mode: the running agent loop speaks $MODEL_API ($(grep -o 'model_url=[^ ]*' <<<"$started"))" \
  || bad "mode: the agent loop's startup line does not say model_api=$MODEL_API: ${started:-no line}"

if [ "$MODEL" = none ]; then
  skip 7 "demo and cleanup: a turn of the model in a sandbox"
else

# --- 1. the demo ------------------------------------------------------------------------------
started=$(date +%s)
events=$($CLI --json run "$PROMPT")
rc=$?
secs=$(( $(date +%s) - started ))
[ $rc = 0 ] && pass "demo: agent-cli finished the turn without errors (${secs}s)" || bad "demo: agent-cli exit $rc"
sandbox=$(jq -r 'select(.type=="session") | .sandbox' <<<"$events")
model=$(jq -r 'select(.type=="session") | .model' <<<"$events")
uses=$(jq -c 'select(.type=="tool_use")' <<<"$events")
results=$(jq -c 'select(.type=="tool_result")' <<<"$events")
n=$(grep -c . <<<"$uses")
[ "$n" -ge 1 ] && pass "demo: $model made $n tool call(s): $(jq -r '.input.command // .name' <<<"$uses" | paste -sd ';' -)" || bad "demo: no tool calls"
if jq -e 'select(.content | test("gvisor"; "i")) | select(.content | test("Linux"))' <<<"$results" >/dev/null; then
  pass "demo: uname shows the gVisor kernel ($(jq -r '.content' <<<"$results" | grep -m1 -o '[0-9.]*-gvisor'))"
else bad "demo: no gVisor kernel in the tool results"; fi
jq -e 'select(.content | test("Starting gVisor"))' <<<"$results" >/dev/null && pass "demo: dmesg shows gVisor booting" || bad "demo: dmesg did not show gVisor"
curl_ids=$(jq -r 'select(.input.command // "" | test("curl")) | .id' <<<"$uses")
curl_out=$(jq -r --arg ids "$curl_ids" 'select(.id as $i | $ids | split("\n") | index($i)) | .content' <<<"$results")
if [ -z "$curl_ids" ]; then bad "demo: the model did not run curl"
elif grep -q '^exit code: 0' <<<"$curl_out"; then bad "demo: curl succeeded from the sandbox: $curl_out"
else pass "demo: curl from the sandbox failed ($(grep -m1 -o 'curl: ([0-9]*)[^(]*' <<<"$curl_out" | sed 's/ *$//'))"; fi
answer=$(jq -r 'select(.type=="assistant") | .text' <<<"$events")
[ -n "$answer" ] && pass "demo: the agent answered ($(wc -w <<<"$answer" | tr -d ' ') words)" || bad "demo: no answer"
jq -e 'select(.type=="error")' <<<"$events" >/dev/null && bad "demo: error events: $(jq -r 'select(.type=="error") | .message' <<<"$events")"

# --- 2. cleanup --------------------------------------------------------------------------------
for _ in $(seq 30); do kubectl -n $S get pod "$sandbox" >/dev/null 2>&1 || break; sleep 2; done
kubectl -n $S get pod "$sandbox" >/dev/null 2>&1 && bad "cleanup: sandbox $sandbox still exists" || pass "cleanup: sandbox $sandbox deleted with the session"
fi

# --- 3. ingress ------------------------------------------------------------------------------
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
YAML
}
client verify-neighbour $C
client verify-outsider default
trap 'kubectl -n $C delete pod verify-neighbour --wait=false >/dev/null 2>&1; kubectl -n default delete pod verify-outsider --wait=false >/dev/null 2>&1' EXIT
kubectl -n $C wait pod/verify-neighbour --for=condition=Ready --timeout=60s >/dev/null
kubectl -n default wait pod/verify-outsider --for=condition=Ready --timeout=60s >/dev/null
code() { kubectl -n "$1" exec "$2" -- curl -k -s -m 5 -o /dev/null -w '%{http_code}' "$3" 2>/dev/null; }
HEALTH=https://agent-loop.$C.svc.cluster.local:8080/healthz
source scripts/agent-https.sh
expect 200 "$(agent_curl -s -o /dev/null -w '%{http_code}' "$AGENT_URL/healthz")" "ingress: the Gateway on 127.0.0.1:8443 reaches the agent loop (TLS verified against the in-cluster CA)"
expect 000 "$(code $C verify-neighbour $HEALTH)" "ingress: a pod in agent-control cannot reach the agent loop"
expect 000 "$(code default verify-outsider $HEALTH)" "ingress: a pod in another namespace cannot reach the agent loop"

# --- 4. the agent loop's egress (ephemeral container, same network identity) -------------------
pod=$(kubectl -n $C get pod -l app.kubernetes.io/name=agent-loop -o jsonpath='{.items[0].metadata.name}')
ctr=verify-egress-$RANDOM
kubectl -n $C debug "pod/$pod" --profile=restricted --image="$WORKER_IMAGE" --container=$ctr -q -- bash -c '
  for u in http://ollama.agent-control.svc.cluster.local:11434/api/version \
           https://dispatcher.agent-sandboxes.svc.cluster.local:8081/v1/sessions \
           https://dispatcher.agent-sandboxes.svc.cluster.local:8080/v1/sandbox/next \
           http://1.1.1.1 https://10.96.0.1/version; do
    curl -k -s -m 5 -o /dev/null -w "%{http_code} " $u
  done; echo end' >/dev/null 2>&1
out=""
for _ in $(seq 40); do out=$(kubectl -n $C logs "$pod" -c $ctr 2>/dev/null); grep -q end <<<"$out" && break; sleep 1; done
read -r ollama control sbxapi internet api _ <<<"$out"
if [ "$MODEL" = none ]; then skip 1 "egress: agent loop reaches Ollama (not running)"
else expect 200 "$ollama"  "egress: agent loop reaches Ollama"; fi
expect 401 "$control" "egress: agent loop reaches the dispatcher's control API (401 without a token)"
expect 000 "$sbxapi"  "egress: agent loop cannot reach the dispatcher's sandbox API"
expect 000 "$internet" "egress: agent loop cannot reach the internet"
[ -n "$api" ] && [ "$api" != 000 ] && pass "egress: agent loop reaches the API server, for TokenReview ($api)" || bad "egress: agent loop cannot reach the API server (${api:-none})"

exit $fail
