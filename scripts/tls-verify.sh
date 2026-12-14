#!/usr/bin/env bash
# Checks TLS between the dispatcher and its clients (task tls:verify, ADR-0023):
#   1. PKI: cert-manager and trust-manager ready, the dispatcher's certificate issued by the
#      in-cluster CA, the CA bundle published to agent-control and agent-sandboxes
#   2. the dispatcher speaks TLS only: https with the in-cluster CA is accepted (control), plain
#      HTTP is not; a client trusting only public roots, or using another name, is refused
#   3. the relay and the agent loop use https and the CA (configuration and live connections)
#   4. rotation: a re-issued certificate (new key) is served without restarting the dispatcher, and
#      sandboxes keep working through it
set -uo pipefail

S=agent-sandboxes C=agent-control
PORT=${DISPATCHER_PORT:-18083}
HOST=dispatcher.$S.svc.cluster.local
fail=0
pass() { echo "PASS $*"; }
bad() { echo "FAIL $*"; fail=1; }
expect() { [ "$2" = "$1" ] && pass "$3 ($2)" || bad "$3: want $1, got ${2:-nothing}"; }
WORKER_IMAGE="localhost:5001/rust-agent-sandboxes/sandbox-worker@$(yq '.images[] | select(.name=="sandbox-worker") | .digest' kubernetes/apps/kustomization.yaml)"

# --- 1. PKI ---------------------------------------------------------------------------------------
expect "True True" "$(kubectl -n flux-system get helmrelease cert-manager trust-manager -o jsonpath='{range .items[*]}{.status.conditions[?(@.type=="Ready")].status} {end}' | xargs)" \
  "pki: cert-manager and trust-manager HelmReleases ready"
expect "True in-cluster-ca" "$(kubectl -n $S get certificate dispatcher-tls -o jsonpath='{.status.conditions[?(@.type=="Ready")].status} {.spec.issuerRef.name}')" \
  "pki: certificate dispatcher-tls ready, issued by ClusterIssuer in-cluster-ca"
CA=$(mktemp)
kubectl -n cert-manager get secret in-cluster-ca -o jsonpath='{.data.ca\.crt}' | base64 -d >"$CA"
for ns in $C $S; do
  if [ -s "$CA" ] && [ "$(kubectl -n $ns get configmap in-cluster-ca -o jsonpath='{.data.ca\.crt}')" = "$(cat "$CA")" ]; then
    pass "pki: ConfigMap in-cluster-ca in $ns holds the CA certificate (trust-manager Bundle)"
  else bad "pki: ConfigMap in-cluster-ca in $ns missing or different from the CA"; fi
done

# --- 2. TLS only, and only the right trust and name ------------------------------------------------
kubectl apply -f - >/dev/null <<YAML
apiVersion: v1
kind: Pod
metadata: {name: tls-client, namespace: $C, labels: {app.kubernetes.io/managed-by: task}}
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
  volumes: [{name: ca, configMap: {name: in-cluster-ca}}]
YAML
kubectl -n $S port-forward svc/dispatcher "$PORT:8081" >/dev/null 2>&1 &
pf=$!
cleanup() { kill $pf 2>/dev/null; rm -f "$CA"; kubectl -n $C delete pod tls-client --wait=false >/dev/null 2>&1; }
trap cleanup EXIT
kubectl -n $C wait pod/tls-client --for=condition=Ready --timeout=60s >/dev/null
# run <shell>: in the client pod; prints its output
run() { kubectl -n $C exec tls-client -- bash -c "$1" 2>/dev/null; }
URL=https://$HOST:8081/v1/sessions
dip=$(kubectl -n $S get pod -l app.kubernetes.io/name=dispatcher -o jsonpath='{.items[0].status.podIP}')
expect 401 "$(run "curl -s -m 5 --cacert /etc/in-cluster-ca/ca.crt -o /dev/null -w '%{http_code}' $URL")" \
  "tls: https verified against the in-cluster CA reaches the control API (401 without a token)"
expect "000 1" "$(run "curl -s -m 5 -o /dev/null -w '%{http_code}' http://$HOST:8081/v1/sessions; echo \" \$?\"" | xargs)" \
  "tls: plain HTTP to the control API gets a TLS alert, not HTTP (curl 1)"
warm=$(kubectl -n $S get pod -l app.kubernetes.io/name=sandbox,agents.x-k8s.io/warm-pool-sandbox --field-selector=status.phase=Running -o jsonpath='{.items[0].metadata.name}')
expect "204 000 1" "$(kubectl -n $S exec "$warm" -c relay -- bash -c "curl -s -m 30 --cacert /etc/in-cluster-ca/ca.crt -o /dev/null -w '%{http_code} ' -H \"Authorization: Bearer \$(cat /var/run/secrets/agent-dispatcher/token)\" 'https://$HOST:8080/v1/sandbox/next?wait=1'; curl -s -m 5 -o /dev/null -w '%{http_code}' http://$HOST:8080/v1/sandbox/next; echo \" \$?\"" 2>/dev/null | xargs)" \
  "tls: from a sandbox relay, https to the sandbox API works (204 idle) and plain HTTP gets a TLS alert"
expect 60 "$(run "curl -s -m 5 -o /dev/null $URL; echo \$?")" \
  "tls: a client trusting only public roots refuses the certificate (curl 60)"
expect 60 "$(run "curl -s -m 5 --cacert /etc/in-cluster-ca/ca.crt -o /dev/null https://$dip:8081/v1/sessions; echo \$?")" \
  "tls: the right CA but another name (the pod IP) is refused (curl 60)"

# Chain and protocol, from the host through the port-forward.
for _ in $(seq 50); do nc -z 127.0.0.1 "$PORT" 2>/dev/null && break; sleep 0.2; done
handshake() { openssl s_client -connect "127.0.0.1:$PORT" -servername "$HOST" -CAfile "$CA" </dev/null 2>/dev/null; }
hs=$(handshake)
# s_client prints "Verify return code: 0" even when no certificate came; require one.
grep -q "BEGIN CERTIFICATE" <<<"$hs" && grep -q "Verify return code: 0 (ok)" <<<"$hs" && pass "tls: chain verifies against the CA ($(grep -m1 -o 'Protocol *: *TLSv[0-9.]*' <<<"$hs" | tr -s ' '), $(grep -m1 -o 'Cipher *: *[A-Z0-9_-]*' <<<"$hs" | tr -s ' '))" \
  || bad "tls: handshake did not verify: $(grep -m1 'Verify return code' <<<"$hs")"
issuer=$(openssl x509 -noout -issuer <<<"$hs" 2>/dev/null)
grep -q "rust-agent-sandboxes in-cluster CA" <<<"$issuer" && pass "tls: issuer is the in-cluster CA ($issuer)" || bad "tls: issuer: $issuer"

# --- 3. clients ------------------------------------------------------------------------------------
expect "https://$HOST:8081 /etc/in-cluster-ca/ca.crt" \
  "$(kubectl -n $C get deploy agent-loop -o jsonpath='{.spec.template.spec.containers[0].env[?(@.name=="DISPATCHER_URL")].value} {.spec.template.spec.containers[0].env[?(@.name=="DISPATCHER_CA_FILE")].value}')" \
  "clients: the agent loop uses https and the CA bundle"
expect "https://$HOST:8080 /etc/in-cluster-ca/ca.crt" \
  "$(kubectl -n $S get pod "$warm" -o jsonpath='{.spec.containers[?(@.name=="relay")].env[?(@.name=="DISPATCHER_URL")].value} {.spec.containers[?(@.name=="relay")].env[?(@.name=="DISPATCHER_CA_FILE")].value}')" \
  "clients: sandbox relays use https and the CA bundle ($warm)"
grep -q "tls=true" <<<"$(kubectl -n $S logs "$warm" -c relay | grep 'relay started')" && pass "clients: relay of $warm started with TLS" || bad "clients: relay of $warm not on TLS"

# --- 4. rotation -----------------------------------------------------------------------------------
dpod=$(kubectl -n $S get pod -l app.kubernetes.io/name=dispatcher -o jsonpath='{.items[0].metadata.name}')
restarts=$(kubectl -n $S get pod "$dpod" -o jsonpath='{.status.containerStatuses[0].restartCount}')
serial() { handshake | openssl x509 -noout -serial 2>/dev/null; }
before=$(serial)
kubectl -n $S delete secret dispatcher-tls >/dev/null   # cert-manager issues a new certificate and key
after=$before
for i in $(seq 120); do
  sleep 2
  after=$(serial)
  [ -n "$after" ] && [ "$after" != "$before" ] && break
done
if [ -n "$before" ] && [ -n "$after" ] && [ "$after" != "$before" ]; then
  pass "rotation: a new certificate is served within $((i * 2))s ($before -> $after)"
else bad "rotation: still serving $before after 240s"; fi
expect "$dpod $restarts" "$(kubectl -n $S get pod -l app.kubernetes.io/name=dispatcher -o jsonpath='{.items[0].metadata.name} {.items[0].status.containerStatuses[0].restartCount}')" \
  "rotation: same dispatcher pod, no restart (reloaded from the renewed secret)"
TOKEN=$(kubectl create token agent-loop -n $C --audience agent-dispatcher --duration 10m)
h() { curl -s -m 60 --cacert "$CA" --resolve "$HOST:$PORT:127.0.0.1" -H "Authorization: Bearer $TOKEN" -H 'content-type: application/json' "$@"; }
sid=$(h -X POST "https://$HOST:$PORT/v1/sessions" -d '{}' | jq -r '.id // empty')
out=$(h -X POST -H 'accept: application/json, text/event-stream' -H 'mcp-protocol-version: 2025-06-18' "https://$HOST:$PORT/v1/sessions/$sid/mcp" \
  -d '{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"bash","arguments":{"command":"echo after-rotation"}}}' | jq -r '.result.content[0].text // .error.message')
[ -n "$sid" ] && h -X DELETE "https://$HOST:$PORT/v1/sessions/$sid" >/dev/null
grep -q after-rotation <<<"$out" && pass "rotation: a session and a tool call through a sandbox relay work after it" || bad "rotation: tool call failed: ${out:-no session}"

exit $fail
