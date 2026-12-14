#!/usr/bin/env bash
# Checks session lifecycle in the cluster (task lifecycle:verify):
#   1. every claim carries a controller-side expiry (shutdownTime = max lifetime + margin)
#   2. a sandbox pod recreated under the same name ends its session (its workspace is gone), and
#      the agent session is closed with that reason on its next turn
#   3. a restarted agent loop deletes the dispatcher sessions its previous process left behind
#   4. durable sessions (ADR-0027): the session itself survives that restart, closed, with its
#      history, and a new message continues it on a new sandbox
# Idle and maximum-lifetime timeouts are covered by Rust tests (they take 30 minutes and 2 hours
# with the deployed settings).
set -uo pipefail

# Every check here needs a model turn (ADR-0033).
if [ "${MODEL:-}" = none ]; then
  echo "SKIP lifecycle: claim expiry, replaced pods, restart and durable sessions of agent-loop sessions (8 checks): needs a model (MODEL=none)"
  exit 0
fi

S=agent-sandboxes C=agent-control
CLI=rust/target/release/agent-cli
fail=0
pass() { echo "PASS $*"; }
bad() { echo "FAIL $*"; fail=1; }
# The agent loop's own API needs a person's token (ADR-0024).
source scripts/agent-https.sh
USER_TOKEN=$(kubectl create token owner -n agent-users --audience agent-loop --duration 30m)
claims() { kubectl -n $S get sandboxclaim -l app.kubernetes.io/managed-by=dispatcher -o name 2>/dev/null | wc -l | tr -d ' '; }

# open_session: starts a session that stays open; prints "<session> <sandbox> <dispatcher session>"
open_session() {
  $CLI --json run --keep 'Reply with the single word OK.' 2>/dev/null |
    jq -r 'select(.type=="session") | "\(.id) \(.sandbox) \(.sandbox_session // .id)"' | head -1
}

# --- 1. claim expiry ---------------------------------------------------------------------------
read -r sid sbx dsid < <(open_session)
[ -n "${sid:-}" ] || { bad "could not open a session"; exit 1; }
shutdown=$(kubectl -n $S get sandboxclaim "session-$dsid" -o jsonpath='{.spec.lifecycle.shutdownTime}')
policy=$(kubectl -n $S get sandboxclaim "session-$dsid" -o jsonpath='{.spec.lifecycle.shutdownPolicy}')
in=$(( $(date -j -u -f '%Y-%m-%dT%H:%M:%SZ' "$shutdown" +%s 2>/dev/null || echo 0) - $(date +%s) ))
if [ "$policy" = Delete ] && [ $in -gt 7600 ] && [ $in -le 7800 ]; then
  pass "claim session-$dsid expires in $((in / 60)) min (shutdownPolicy Delete): controller-side backstop"
else bad "claim expiry: policy=$policy shutdownTime=$shutdown (in ${in}s)"; fi

# --- 2. sandbox replaced -----------------------------------------------------------------------
kubectl -n $S delete pod "$sbx" --wait=false >/dev/null
gone=0
for i in $(seq 30); do
  kubectl -n $S get sandboxclaim "session-$dsid" >/dev/null 2>&1 || { gone=$i; break; }
  sleep 1
done
[ $gone -gt 0 ] && pass "replaced pod: dispatcher ended session $dsid within ${gone}s and released its claim" \
  || bad "replaced pod: session $dsid still claimed after 30s"
reason=$(kubectl -n $S logs deploy/dispatcher --since=2m | grep "session=\"$dsid\"" | grep -o 'reason="[^"]*"' | tail -1)
grep -q 'sandbox replaced' <<<"$reason" && pass "replaced pod: reason logged ($reason)" || bad "replaced pod: unexpected reason: ${reason:-none}"
# The agent session learns it on its next turn.
closed=$(
  agent_curl -s -o /dev/null -X POST -H "Authorization: Bearer $USER_TOKEN" -H 'content-type: application/json' -d '{"text":"Run `ls`."}' "$AGENT_URL/v1/sessions/$sid/messages"
  agent_curl -s -N -m 60 -H "Authorization: Bearer $USER_TOKEN" "$AGENT_URL/v1/sessions/$sid/events" | grep -m1 '"type":"closed"')
grep -q "ended this session's sandbox" <<<"$closed" && pass "replaced pod: agent session closed on its next turn ($(jq -r .reason <<<"${closed#data:}"))" \
  || bad "replaced pod: agent session not closed: ${closed:-no event}"
# Sessions are stored now (ADR-0027): delete this one too, or it stays listed.
$CLI delete "$sid" >/dev/null 2>&1

# --- 3. orphans after an agent-loop restart ----------------------------------------------------
read -r sid2 _ dsid2 < <(open_session)
before=$(claims)
kubectl -n $C rollout restart deploy/agent-loop >/dev/null
kubectl -n $C rollout status deploy/agent-loop --timeout=120s >/dev/null
for _ in $(seq 30); do [ "$(claims)" = 0 ] && break; sleep 1; done
after=$(claims)
[ "$before" -ge 1 ] && [ "$after" = 0 ] && pass "restart: the new agent loop deleted $before orphaned session(s) (session-$dsid2 released)" \
  || bad "restart: claims before=$before after=$after"

# --- 4. durable sessions ---------------------------------------------------------------------------
listed=$(agent_curl -s -H "Authorization: Bearer $USER_TOKEN" "$AGENT_URL/v1/sessions" | jq -c --arg s "$sid2" '.[] | select(.id==$s)')
[ -n "$listed" ] && [ "$(jq -r .active <<<"$listed")" = false ] && [ "$(jq -r .events <<<"$listed")" -ge 5 ] \
  && pass "durable: session $sid2 survived the restart, closed, with its $(jq -r .events <<<"$listed") events" \
  || bad "durable: session $sid2 after the restart: ${listed:-not listed}"
cont=$($CLI --json run --session "$sid2" 'Reply with the single word OK.' 2>/dev/null)
new_sbx=$(jq -r 'select(.type=="session") | .sandbox' <<<"$cont" | tail -1)
answer=$(jq -r 'select(.type=="assistant") | .text' <<<"$cont")
[ -n "$new_sbx" ] && [ -n "$answer" ] && pass "durable: a new message continued it on a new sandbox ($new_sbx) and the agent answered" \
  || bad "durable: continuing $sid2 failed: $(tail -3 <<<"$cont")"
$CLI delete "$sid2" >/dev/null 2>&1
expect_gone=$(agent_curl -s -o /dev/null -w '%{http_code}' -H "Authorization: Bearer $USER_TOKEN" "$AGENT_URL/v1/sessions/$sid2/events")
[ "$expect_gone" = 404 ] && pass "durable: deleting it removes it for good (404)" || bad "durable: deleted session still answers $expect_gone"

exit $fail
