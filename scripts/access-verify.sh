#!/usr/bin/env bash
# Checks who may use the agent loop (task access:verify, ADR-0024), without the model:
#   1. authentication: no token, a token for another audience, an account not on the list are
#      refused; a person's token from `kubectl create token` is accepted (control)
#   2. isolation: a second person cannot see, follow, use or delete the first person's session,
#      and the first person can (control)
#   3. ownership reaches the dispatcher: the sandbox session belongs to the person, not the agent loop
#   4. the network rule is not the only gate: a pod labelled scheduled-run, without a token, is
#      refused by the agent loop, though the network lets it through
#   5. TLS and the Gateway (ADR-0025, ADR-0026): the agent loop speaks https only, in the cluster and
#      through the Gateway; the Gateway passes TLS through (the certificate is the agent loop's, for
#      agents.localhost, from the in-cluster CA); the port is on the host's loopback, not the LAN
set -uo pipefail

C=agent-control S=agent-sandboxes U=agent-users
fail=0
pass() { echo "PASS $*"; }
bad() { echo "FAIL $*"; fail=1; }
expect() { [ "$2" = "$1" ] && pass "$3 ($2)" || bad "$3: want $1, got ${2:-nothing}"; }
# skip <n> <what>: checks that need a model turn, left out when the agent loop runs without one.
skip() { local n=$1; shift; echo "SKIP $* ($n check$([ "$n" = 1 ] || echo s)): needs a model (MODEL=none)"; }
MODEL=${MODEL:-qwen3.5:9b}
OTHER=verify-other-$RANDOM

token() { kubectl create token "$1" -n "$2" --audience "${3:-agent-loop}" --duration 15m; }
kubectl -n $U create serviceaccount "$OTHER" >/dev/null
OWNER_T=$(token owner $U)
OTHER_T=$(token "$OTHER" $U)
WRONG_AUD=$(token owner $U agent-dispatcher)
OUTSIDER=$(token default default)

source scripts/agent-https.sh
cleanup() {
  rm -f "$AGENT_CA"
  kubectl -n $U delete serviceaccount "$OTHER" --ignore-not-found >/dev/null 2>&1
  kubectl -n $C delete pod access-impostor --ignore-not-found --wait=false >/dev/null 2>&1
}
trap cleanup EXIT
BASE=$AGENT_URL
# code <method> <path> [token] [body]: HTTP status
code() { agent_curl -s -m 60 -o /dev/null -w '%{http_code}' -X "$1" ${3:+-H "Authorization: Bearer $3"} -H 'content-type: application/json' ${4:+-d "$4"} "$BASE$2"; }
body() { agent_curl -s -m 60 -X "$1" ${3:+-H "Authorization: Bearer $3"} -H 'content-type: application/json' ${4:+-d "$4"} "$BASE$2"; }

# --- 1. authentication ---------------------------------------------------------------------------
expect 200 "$(code GET /healthz)" "auth: the health probe needs no token"
expect 401 "$(code GET /v1/sessions)" "auth: no token"
expect 401 "$(code GET /v1/sessions "$WRONG_AUD")" "auth: a person's token for another audience (agent-dispatcher)"
expect 403 "$(code GET /v1/sessions "$OUTSIDER")" "auth: a valid token of an account outside agent-users"
expect 200 "$(code GET /v1/sessions "$OWNER_T")" "auth: a person's token from kubectl create token (control)"

# --- 2. isolation, or without a model the fast refusal ----------------------------------------------
if [ "$MODEL" = none ]; then
  claims() { kubectl -n $S get sandboxclaims --no-headers 2>/dev/null | wc -l | tr -d ' '; }
  before=$(claims)
  started=$(date +%s%N)
  refusal=$(agent_curl -s -m 60 -w ' %{http_code}' -X POST -H "Authorization: Bearer $OWNER_T" -H 'content-type: application/json' -d '{}' "$BASE/v1/sessions")
  ms=$(( ($(date +%s%N) - started) / 1000000 ))
  [[ "$refusal" == *" 503" && "$refusal" == *"no model configured"* ]] && [ "$ms" -lt 2000 ] \
    && pass "model-free: a new session is refused at once (503 \"no model configured\", ${ms} ms)" \
    || bad "model-free: new session answered in ${ms} ms: $refusal"
  expect 503 "$(code POST /v1/sessions/0123456789ab/messages "$OWNER_T" '{"text":"hi"}')" "model-free: a message is refused, whether or not the session exists"
  expect "$before" "$(claims)" "model-free: the refused session claimed no sandbox"
  skip 8 "isolation and ownership of agent-loop sessions (MCP sessions: mcp:verify)"
else
sid=$(body POST /v1/sessions "$OWNER_T" '{}' | jq -r '.id // empty')
[ -n "$sid" ] && pass "isolation: owner started session $sid" || bad "isolation: owner could not start a session"
expect 0 "$(body GET /v1/sessions "$OTHER_T" | jq 'length')" "isolation: $OTHER lists no sessions"
expect 1 "$(body GET /v1/sessions "$OWNER_T" | jq --arg s "$sid" '[.[] | select(.id==$s)] | length')" "isolation: owner lists it (control)"
expect 404 "$(code GET "/v1/sessions/$sid/events" "$OTHER_T")" "isolation: $OTHER cannot follow it"
expect 404 "$(code POST "/v1/sessions/$sid/messages" "$OTHER_T" '{"text":"hi"}')" "isolation: $OTHER cannot send to it"
expect 404 "$(code DELETE "/v1/sessions/$sid" "$OTHER_T")" "isolation: $OTHER cannot delete it"

# --- 3. ownership at the dispatcher ----------------------------------------------------------------
DT=$(token agent-loop $C agent-dispatcher)
DPORT=18091
kubectl -n $S port-forward svc/dispatcher "$DPORT:8081" >/dev/null 2>&1 &
dpf=$!
CA=$(mktemp); kubectl -n $S get configmap in-cluster-ca -o jsonpath='{.data.ca\.crt}' >"$CA"
DH=dispatcher.$S.svc.cluster.local
# Wait for the port-forward instead of guessing (a fixed 2 s sleep made this check flaky).
for _ in $(seq 50); do
  [ "$(curl -s -o /dev/null -w '%{http_code}' --cacert "$CA" --resolve "$DH:$DPORT:127.0.0.1" "https://$DH:$DPORT/v1/sessions")" != 000 ] && break
  sleep 0.2
done
# The agent loop's session id is its own (durable sessions, ADR-0027); the sandbox pod links it to
# the dispatcher's session.
sbx=$(body GET /v1/sessions "$OWNER_T" | jq -r --arg s "$sid" '.[] | select(.id==$s) | .sandbox')
owner=""
for _ in 1 2 3; do
  owner=$(curl -s --cacert "$CA" --resolve "$DH:$DPORT:127.0.0.1" -H "Authorization: Bearer $DT" "https://$DH:$DPORT/v1/sessions" | jq -r --arg b "$sbx" '.[] | select(.sandbox==$b) | .owner')
  [ -n "$owner" ] && break
  sleep 1
done
kill $dpf 2>/dev/null; rm -f "$CA"
expect "system:serviceaccount:$U:owner" "$owner" "ownership: the dispatcher records the person as the sandbox session's owner, not the agent loop"
expect 204 "$(code DELETE "/v1/sessions/$sid" "$OWNER_T")" "isolation: owner deletes it (control)"
fi

# --- 4. a network label alone is not enough ----------------------------------------------------------
WORKER_IMAGE="localhost:5001/rust-agent-sandboxes/sandbox-worker@$(yq '.images[] | select(.name=="sandbox-worker") | .digest' kubernetes/apps/kustomization.yaml)"
kubectl apply -f - >/dev/null <<YAML
apiVersion: v1
kind: Pod
metadata: {name: access-impostor, namespace: $C, labels: {app.kubernetes.io/name: scheduled-run, app.kubernetes.io/managed-by: task}}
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
kubectl -n $C wait pod/access-impostor --for=condition=Ready --timeout=60s >/dev/null
in_pod() { kubectl -n $C exec access-impostor -- curl -k -s -m 5 -o /dev/null -w '%{http_code}' "https://agent-loop.$C.svc.cluster.local:8080$1" 2>/dev/null; }
expect 200 "$(in_pod /healthz)" "label: a pod labelled scheduled-run reaches the agent loop over the network (control)"
expect 401 "$(in_pod /v1/sessions)" "label: without a token it is refused by the agent loop"

# --- 5. TLS and the Gateway ---------------------------------------------------------------------------
plain=$(kubectl -n $C exec access-impostor -- bash -c "curl -s -m 5 -o /dev/null -w '%{http_code}' http://agent-loop.$C.svc.cluster.local:8080/healthz; echo \" \$?\"" 2>/dev/null | xargs)
expect "000 1" "$plain" "tls: plain HTTP to the agent loop in the cluster gets a TLS alert, not HTTP (curl 1)"
hs=$(openssl s_client -connect 127.0.0.1:8443 -servername agents.localhost -CAfile "$AGENT_CA" </dev/null 2>/dev/null)
if grep -q "BEGIN CERTIFICATE" <<<"$hs" && grep -q "Verify return code: 0 (ok)" <<<"$hs"; then
  pass "gateway: TLS on 127.0.0.1:8443 verifies against the in-cluster CA"
else bad "gateway: no verified TLS on 127.0.0.1:8443: $(grep -m1 'Verify return code' <<<"$hs")"; fi
cert=$(openssl x509 -noout -text <<<"$hs" 2>/dev/null | grep -E 'Issuer:|DNS:' | tr -s ' \n' ' ')
grep -q "rust-agent-sandboxes in-cluster CA" <<<"$cert" && grep -q "agents.localhost" <<<"$cert" && grep -q "agent-loop.agent-control.svc" <<<"$cert" \
  && pass "gateway: passthrough, the certificate is the agent loop's own (agents.localhost and agent-loop.agent-control.svc)" \
  || bad "gateway: unexpected certificate: $cert"
# Envoy answers plain HTTP itself (404) and never forwards it; the agent loop would say 200 "ok".
plain_gw=$(curl -s -m 5 -w ' %{http_code}' --resolve agents.localhost:8443:127.0.0.1 http://agents.localhost:8443/healthz)
[[ "$plain_gw" != *"ok"* ]] && [[ "$plain_gw" != *" 200" ]] && pass "gateway: plain HTTP on 127.0.0.1:8443 never reaches the agent loop (Envoy answers ${plain_gw##* })" \
  || bad "gateway: plain HTTP reached the agent loop: $plain_gw"
expect "127.0.0.1:8443" "$(docker port rust-agent-sandboxes-worker 8443/tcp 2>/dev/null | head -1)" "gateway: the node port is published on the host's loopback only"
lan=$(ipconfig getifaddr en0 2>/dev/null || ipconfig getifaddr en1 2>/dev/null)
if [ -n "$lan" ]; then
  expect 000 "$(curl -k -s -m 3 -o /dev/null -w '%{http_code}' "https://$lan:8443/healthz")" "gateway: not reachable on the LAN address"
fi

exit $fail
