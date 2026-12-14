#!/usr/bin/env bash
# Checks named workspaces in the cluster (task workspace:verify), without the model: tool calls go
# straight to the dispatcher's per-session MCP endpoint, with the agent loop's identity, through a
# port-forward (ADR-0021).
#   1. a file written in a session on a named workspace is there in the next session on it, which
#      runs in a new pod; the PVC is the dispatcher's, not owned by the claim
#   2. one session at a time: a second session on a busy workspace is refused (409), and deleting a
#      busy workspace too; a session on another workspace is accepted (control)
#   3. unnamed sessions stay ephemeral: warm-pool sandbox, and the file is not there
#   4. retention: a workspace unused for longer than the retention time is deleted with its PVC; a
#      recently used one (control) and a busy one past the time are kept
#   5. listing and deletion through the API
set -uo pipefail

S=agent-sandboxes
PORT=${DISPATCHER_PORT:-18081}
fail=0
pass() { echo "PASS $*"; }
bad() { echo "FAIL $*"; fail=1; }
expect() { [ "$2" = "$1" ] && pass "$3 ($2)" || bad "$3: want $1, got ${2:-nothing}"; }

kubectl -n $S port-forward svc/dispatcher "$PORT:8081" >/dev/null 2>&1 &
pf=$!
WS=verify-$RANDOM WS2=verify-ctl-$RANDOM
cleanup() {
  kill $pf 2>/dev/null
  for w in $WS $WS2; do kubectl -n $S delete pvc "workspace-ws-$w" --ignore-not-found --wait=false >/dev/null 2>&1; done
}
trap cleanup EXIT
TOKEN=$(kubectl create token agent-loop -n agent-control --audience agent-dispatcher --duration 30m)
# https through the port-forward: the certificate is for the Service name, so resolve that name
# to the forward and verify against the in-cluster CA.
HOST=dispatcher.$S.svc.cluster.local
CA=$(mktemp); kubectl -n $S get configmap in-cluster-ca -o jsonpath='{.data.ca\.crt}' >"$CA"
BASE=https://$HOST:$PORT
curl() { command curl --cacert "$CA" --resolve "$HOST:$PORT:127.0.0.1" "$@"; }
kubectl -n $S rollout status deploy/dispatcher --timeout=120s >/dev/null
for _ in $(seq 100); do curl -s -o /dev/null "$BASE/v1/sessions" && break; sleep 0.2; done
curl -s -o /dev/null "$BASE/v1/sessions" || { bad "dispatcher not reachable through port-forward on :$PORT"; exit 1; }

# api <method> <path> [body]: prints "<status> <body>"
api() {
  local out
  out=$(curl -s -m 120 -X "$1" -H "Authorization: Bearer $TOKEN" -H 'content-type: application/json' \
    -w '\n%{http_code}' "$BASE$2" ${3:+-d "$3"})
  echo "$(tail -1 <<<"$out") $(sed '$d' <<<"$out")"
}
# open <workspace|""> : prints "<status> <id> <sandbox>"
open() {
  local body='{}' r
  [ -n "$1" ] && body="{\"workspace\":\"$1\"}"
  r=$(api POST /v1/sessions "$body")
  echo "${r%% *} $(jq -r '.id // "-"' <<<"${r#* }" 2>/dev/null) $(jq -r '.sandbox // "-"' <<<"${r#* }" 2>/dev/null)"
}
close() { api DELETE "/v1/sessions/$1" | cut -d' ' -f1; }
# bash_in <session> <command>: the tool's text output
bash_in() {
  curl -s -m 120 -X POST -H "Authorization: Bearer $TOKEN" -H 'content-type: application/json' \
    -H 'accept: application/json, text/event-stream' -H 'mcp-protocol-version: 2025-06-18' \
    "$BASE/v1/sessions/$1/mcp" \
    -d "$(jq -nc --arg c "$2" '{jsonrpc:"2.0",id:1,method:"tools/call",params:{name:"bash",arguments:{command:$c}}}')" |
    jq -r '.result.content[0].text // .error.message'
}
pvc() { kubectl -n $S get pvc "workspace-ws-$1" -o jsonpath="$2" 2>/dev/null; }
claim_gone() { for _ in $(seq 60); do kubectl -n $S get sandboxclaim "ws-$1" >/dev/null 2>&1 || return 0; sleep 1; done; return 1; }

# --- 1. persistence ------------------------------------------------------------------------------
MARK=kept-$RANDOM$RANDOM
started=$(date +%s)
read -r code a sbx_a < <(open "$WS")
expect 201 "$code" "persistence: session on new workspace $WS created in $(( $(date +%s) - started ))s"
expect "ws-$WS" "$sbx_a" "persistence: its sandbox is a cold-started pod named after the claim, not a warm one"
out=$(bash_in "$a" "echo $MARK > note.txt && stat -c '%u %a' . note.txt && df -h /workspace | tail -1")
grep -q '^1001 ' <<<"$(sed -n 4p <<<"$out")" && pass "persistence: the executor (uid 1001) wrote note.txt on the volume ($(sed -n 3,4p <<<"$out" | paste -sd' ' -))" \
  || bad "persistence: write failed: $out"
expect "Bound dispatcher $WS" "$(pvc "$WS" '{.status.phase} {.metadata.labels.app\.kubernetes\.io/managed-by} {.metadata.labels.agents\.rust-agent-sandboxes/workspace}')" \
  "persistence: PVC workspace-ws-$WS is bound and labelled by the dispatcher"
expect "Sandbox/ws-$WS true" "$(pvc "$WS" '{.metadata.ownerReferences[0].kind}/{.metadata.ownerReferences[0].name} {.metadata.labels.agents\.x-k8s\.io/adoptable}')" \
  "persistence: during the session the PVC is lent to the sandbox (adopted: owner reference, adoptable label)"

# --- 2. one session at a time --------------------------------------------------------------------
read -r code _ _ < <(open "$WS")
expect 409 "$code" "busy: a second session on $WS is refused"
expect 409 "$(api DELETE "/v1/workspaces/$WS" | cut -d' ' -f1)" "busy: deleting $WS while in use is refused"
read -r code c sbx_c < <(open "$WS2")
expect 201 "$code" "busy: a session on another workspace ($WS2) is accepted (control)"
expect 204 "$(close "$c")" "busy: session on $WS2 ended"

# --- the file survives into the next session -----------------------------------------------------
expect 204 "$(close "$a")" "persistence: first session ended"
[ "$sbx_a" = "ws-$WS" ] && claim_gone "$WS" && pass "persistence: claim ws-$WS and its pod deleted" || bad "persistence: claim ws-$WS still there"
expect "Bound <>" "$(pvc "$WS" '{.status.phase} <{.metadata.ownerReferences}{.metadata.labels.agents\.x-k8s\.io/adoptable}>')" \
  "persistence: PVC kept after the session, taken back (no owner reference, no adoptable label)"
read -r code b sbx_b < <(open "$WS")
expect 201 "$code" "persistence: a new session on $WS is accepted once the first ended"
out=$(bash_in "$b" "cat note.txt")
grep -q "$MARK" <<<"$out" && [ "$b" != "$a" ] && pass "persistence: session $b read note.txt written by session $a ($MARK)" \
  || bad "persistence: note.txt not found in the next session: $out"

# --- 3. unnamed sessions stay ephemeral ----------------------------------------------------------
read -r code e sbx_e < <(open "")
expect 201 "$code" "ephemeral: unnamed session created"
[ "$code" = 201 ] && [[ "$sbx_e" == sandbox-* ]] && pass "ephemeral: it got a warm-pool sandbox ($sbx_e)" || bad "ephemeral: sandbox $sbx_e"
out=$(bash_in "$e" "cat note.txt")
grep -q "No such file" <<<"$out" && pass "ephemeral: note.txt is not in an unnamed session's workspace" || bad "ephemeral: $out"
close "$e" >/dev/null

# --- 4. retention --------------------------------------------------------------------------------
# $WS is busy (session b), $WS2 is free and recent. Make both look 8 days unused, plus a third,
# free one ($WS3); wait for the reaper (every 30 s).
WS3=verify-old-$RANDOM
read -r _ x _ < <(open "$WS3"); close "$x" >/dev/null; claim_gone "$WS3"
[ -n "$(pvc "$WS3" '{.metadata.name}')" ] || bad "retention: could not create $WS3"
old=$(jq -nr 'now - 8 * 86400 | floor | todate')
for w in $WS $WS3; do kubectl -n $S annotate pvc "workspace-ws-$w" --overwrite "agents.rust-agent-sandboxes/last-used=$old" >/dev/null; done
deleted=0
for i in $(seq 60); do
  [ -z "$(pvc "$WS3" '{.metadata.name}')" ] && { deleted=$i; break; }
  sleep 1
done
[ $deleted -gt 0 ] && pass "retention: $WS3, unused for 8 days (> 7), deleted with its PVC within ${deleted}s" || bad "retention: $WS3 still there after 60s"
expect Bound "$(pvc "$WS2" '{.status.phase}')" "retention: $WS2, used minutes ago, kept (control)"
expect Bound "$(pvc "$WS" '{.status.phase}')" "retention: $WS, 8 days old but in use, kept"

# --- 5. listing and deletion ---------------------------------------------------------------------
list=$(api GET /v1/workspaces)
expect 200 "${list%% *}" "api: workspaces listed"
expect "true false" "$(jq -r --arg a "$WS" --arg b "$WS2" '[.[] | select(.name==$a or .name==$b)] | sort_by(.name) | map(.in_use) | join(" ")' <<<"${list#* }" 2>/dev/null)" \
  "api: $WS in use, $WS2 free"
expect 204 "$(close "$b")" "api: session on $WS ended"
claim_gone "$WS"
recent=$(( $(date +%s) - $(jq -n --arg t "$(pvc "$WS" '{.metadata.annotations.agents\.rust-agent-sandboxes/last-used}')" '$t | fromdateiso8601' 2>/dev/null || echo 0) ))
[ "$recent" -ge 0 ] && [ "$recent" -lt 120 ] && pass "api: ending the session recorded its last use (${recent}s ago)" || bad "api: last-used not updated (${recent}s)"
for w in $WS $WS2; do expect 204 "$(api DELETE "/v1/workspaces/$w" | cut -d' ' -f1)" "api: workspace $w deleted"; done
expect 404 "$(api DELETE "/v1/workspaces/$WS" | cut -d' ' -f1)" "api: deleting it again is 404"
gone=1
for _ in $(seq 30); do
  [ -z "$(pvc "$WS" '{.metadata.name}')$(pvc "$WS2" '{.metadata.name}')" ] && { gone=0; break; }
  sleep 1
done
[ $gone = 0 ] && [ "$fail" = 0 ] && pass "api: both PVCs gone" || bad "api: PVCs left"

exit $fail
