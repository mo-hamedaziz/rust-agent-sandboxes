#!/usr/bin/env bash
# Checks the egress proxy and the egress profiles in the cluster (task egress:verify, ADR-0034,
# ADR-0035), without the model: sessions are opened at the dispatcher (as the agent loop, for a
# person), and commands run in their sandboxes through the real path (relay -> executor), with the
# proxy settings every command gets.
#   1. profile `none` (the default): the session reaches nothing, through the proxy or around it;
#      a command that skips the relay gets 407; a warm sandbox without a session gets nothing; the
#      refusal has an audit line naming the session, its owner and its profile; an unknown profile
#      is refused before a sandbox is claimed
#   2. the shipped profiles: `packages` runs a real pip install and npm install, but cannot clone
#      from GitHub; `git` clones from GitHub, but cannot reach PyPI; a tunnel to an allowed host
#      carrying TLS for another name is closed
#   3. a test profile added to the ConfigMap (Flux suspended for the change): plain http, an allowed
#      name that resolves inside the cluster, the byte cap; then the ConfigMap is restored, and the
#      running session loses its hosts
set -uo pipefail

S=agent-sandboxes E=agent-egress
PORT=${DISPATCHER_PORT:-18082}
PERSON=egress-verify
fail=0
pass() { echo "PASS $*"; }
bad() { echo "FAIL $*"; fail=1; }
expect() { [ "$2" = "$1" ] && pass "$3 ($2)" || bad "$3: want $1, got ${2:-nothing}"; }

kubectl -n $S port-forward svc/dispatcher "$PORT:8081" >/dev/null 2>&1 &
pf=$!
SESSIONS=()
suspended=""
restore() {
  # Undo the test profile even when a check failed half way.
  if [ -n "$suspended" ]; then
    flux resume kustomization apps >/dev/null 2>&1
    suspended=""
  fi
}
cleanup() {
  for s in ${SESSIONS[@]+"${SESSIONS[@]}"}; do api DELETE "/v1/sessions/$s" >/dev/null 2>&1; done
  restore
  kill $pf 2>/dev/null
}
trap cleanup EXIT
TOKEN=$(kubectl create token agent-loop -n agent-control --audience agent-dispatcher --duration 30m)
HOST=dispatcher.$S.svc.cluster.local
CA=$(mktemp); kubectl -n $S get configmap in-cluster-ca -o jsonpath='{.data.ca\.crt}' >"$CA"
BASE=https://$HOST:$PORT
curl() { command curl --cacert "$CA" --resolve "$HOST:$PORT:127.0.0.1" "$@"; }
kubectl -n $E rollout status deploy/egress-proxy --timeout=120s >/dev/null || { bad "egress proxy not ready"; exit 1; }
for _ in $(seq 100); do curl -s -o /dev/null "$BASE/v1/sessions" && break; sleep 0.2; done

api() { curl -s -m 120 -X "$1" -H "Authorization: Bearer $TOKEN" -H "x-on-behalf-of: $PERSON" -H 'content-type: application/json' "$BASE$2" ${3:+-d "$3"}; }
# open [profile]: a new session for $PERSON; prints "<id> <sandbox pod>" (runs in a subshell: the
# caller records the id for cleanup)
open() {
  local body='{}'
  [ -n "${1:-}" ] && body="{\"egress\":\"$1\"}"
  local r; r=$(api POST /v1/sessions "$body")
  echo "$(jq -r '.id // empty' <<<"$r") $(jq -r '.sandbox // empty' <<<"$r")"
}
close() { api DELETE "/v1/sessions/$1" >/dev/null; }
# in_pod <pod> <command> [timeout]: run a command through relay -> executor, as the bash tool does
in_pod() { kubectl -n $S exec "$1" -c relay -- sandbox-worker call bash "$(jq -nc --arg c "$2" --argjson t "${3:-60}" '{command: $c, timeout_secs: $t}')" 2>&1; }
# code <pod> <curl args...>: "<CONNECT status> <HTTP status>" through the proxy settings the command
# has: "403 000" is a refused CONNECT, "000 403" a refused plain HTTP request, "200 200" and
# "000 200" pass. (curl's exit code for a refused CONNECT varies between versions.)
code() { local pod=$1; shift; in_pod "$pod" "curl -s -m 15 -o /dev/null -w '%{http_connect} %{http_code}' $*; echo" | grep -E '^[0-9]{3} [0-9]{3}$' | tail -1; }
# rc <pod> <curl args...>: curl's exit code
rc() { local pod=$1; shift; in_pod "$pod" "curl -s -m 15 -o /dev/null $*; echo rc=\$?" | grep -o 'rc=[0-9]*' | cut -d= -f2; }
# audit <session> <pattern>: the proxy's audit line for that session matching the pattern
audit() { kubectl -n $E logs deploy/egress-proxy --since=15m 2>/dev/null | grep -F "session=$1 " | grep -E -- "$2" | tail -1; }
field() { grep -o "$1=[^ ]*" <<<"$2" | head -1 | cut -d= -f2 | tr -d '"'; }

read -r SID POD <<<"$(open)"
[ -n "$SID" ] && SESSIONS+=("$SID")
[ -n "$POD" ] || { bad "could not open a session"; exit 1; }
echo "     (session $SID on $POD, for $PERSON, no profile named)"

# --- 1. profile none: no network ---------------------------------------------------------------
out=$(in_pod "$POD" 'env | grep -i _proxy | sort | tr "\n" " "')
grep -q 'https_proxy=http://127.0.0.1:3128' <<<"$out" && pass "commands get https_proxy=http://127.0.0.1:3128 (the relay's forwarder)" || bad "no proxy settings in commands: $out"
expect "403 000" "$(code "$POD" https://example.com)" "none: https://example.com refused at CONNECT"
expect "000 403" "$(code "$POD" http://example.com)" "none: http://example.com refused by the proxy"
line=$(audit "$SID" 'host=example.com .*verdict="?denied')
if grep -q 'host not on the allow-list of egress profile none' <<<"$line" && [ "$(field owner "$line")" = "$PERSON" ] \
  && [ "$(field pod "$line")" = "$POD" ] && [ "$(field egress "$line")" = none ]; then
  pass "audit: denied, with session, owner $PERSON, pod, profile none and reason"
else bad "audit: no denied line for session $SID: ${line:-none}"; fi
expect 6 "$(rc "$POD" --noproxy "'*'" https://example.com)" "around the proxy: example.com does not even resolve (curl 6)"
expect 28 "$(rc "$POD" --noproxy "'*'" http://1.1.1.1)" "around the proxy: 1.1.1.1 is dropped by Cilium (curl 28)"
expect "000 407" "$(code "$POD" --noproxy "'*'" -k https://egress-proxy.$E.svc.cluster.local:3128/)" "skipping the relay: the proxy wants a token the command does not have (407)"
warm=$(kubectl -n $S get pod -l app.kubernetes.io/name=sandbox --field-selector=status.phase=Running -o name | sed 's|pod/||' | grep -vx "$POD" | head -1)
if [ -n "$warm" ]; then
  expect "403 000" "$(code "$warm" https://example.com)" "a warm sandbox without a session is refused ($warm)"
  wline=$(kubectl -n $E logs deploy/egress-proxy --since=2m 2>/dev/null | grep -F "pod=$warm " | tail -1)
  grep -q 'the sandbox has no session' <<<"$wline" && pass "audit: the warm sandbox's refusal says it has no session" || bad "audit: warm sandbox: ${wline:-none}"
else bad "no warm sandbox to check"; fi
names=$(api GET /v1/egress/profiles | jq -r '[.[].name] | join(",")')
expect "git,none,packages" "$names" "profiles offered: the ConfigMap's, and none"
before=$(api GET /v1/sessions | jq length)
r=$(api POST /v1/sessions '{"egress":"pakages"}')
grep -q 'unknown egress profile' <<<"$r" && [ "$(api GET /v1/sessions | jq length)" = "$before" ] \
  && pass "an unknown profile is refused, and no sandbox is claimed" || bad "unknown profile: $r"
close "$SID"

# --- 2. the shipped profiles -----------------------------------------------------------------------
read -r SIDP PODP <<<"$(open packages)"
[ -n "$SIDP" ] && SESSIONS+=("$SIDP")
echo "     (session $SIDP on $PODP, profile packages)"
out=$(in_pod "$PODP" 'cd /workspace && python3 -m venv venv && venv/bin/pip install -q --disable-pip-version-check six && venv/bin/python -c "import six; print(\"six\", six.__version__)"' 240)
grep -q '^six [0-9]' <<<"$out" && pass "packages: pip install six from PyPI ($(grep -o '^six [0-9.]*' <<<"$out"))" || bad "packages: pip install: $(tail -c 400 <<<"$out")"
out=$(in_pod "$PODP" 'mkdir -p /workspace/js && cd /workspace/js && npm install --no-audit --no-fund --loglevel=error is-number@7 && node -e "console.log(\"is-number\", require(\"is-number\")(7))"' 240)
grep -q '^is-number true' <<<"$out" && pass "packages: npm install is-number from the npm registry" || bad "packages: npm install: $(tail -c 400 <<<"$out")"
line=$(audit "$SIDP" 'host=files.pythonhosted.org .*verdict="?allowed')
down=$(field bytes_down "$line")
[ "${down:-0}" -gt 0 ] && [ "$(field egress "$line")" = packages ] && pass "audit: allowed, profile packages, $down bytes down from files.pythonhosted.org" || bad "audit: no allowed line for $SIDP: ${line:-none}"
out=$(in_pod "$PODP" 'git clone -q https://github.com/octocat/Hello-World.git /workspace/hw 2>&1; echo rc=$?' 60)
grep -q 'rc=128' <<<"$out" && grep -q '403' <<<"$out" && pass "packages: git clone from github.com refused (not in the profile)" || bad "packages: git clone: $(tail -c 300 <<<"$out")"
r=$(code "$PODP" --connect-to github.com:443:pypi.org:443 https://github.com)
line=$(audit "$SIDP" 'server name github.com')
if [ "$r" = "200 000" ] && grep -q 'is not pypi.org' <<<"$line"; then pass "CONNECT pypi.org carrying TLS for github.com: accepted, then closed before it reached the host ($r)"
else bad "TLS server name check: curl $r, audit ${line:-none}"; fi
close "$SIDP"

read -r SIDG PODG <<<"$(open git)"
[ -n "$SIDG" ] && SESSIONS+=("$SIDG")
echo "     (session $SIDG on $PODG, profile git)"
out=$(in_pod "$PODG" 'git clone -q https://github.com/octocat/Hello-World.git /workspace/hw && cat /workspace/hw/README' 120)
grep -q 'Hello World' <<<"$out" && pass "git: git clone https://github.com/octocat/Hello-World" || bad "git: git clone: $(tail -c 300 <<<"$out")"
expect "403 000" "$(code "$PODG" https://pypi.org/simple/six/)" "git: pypi.org refused (not in the profile)"

# --- 3. a test profile -------------------------------------------------------------------------------
# Flux would put the ConfigMap back; suspend it for the change, resume it after (or on exit).
flux suspend kustomization apps >/dev/null && suspended=1
kubectl -n $S get configmap egress-profiles -o json \
  | jq '.data["profiles.json"] |= (fromjson | .verify = {"description": "egress:verify", "hosts": ["example.com", "kubernetes.default.svc.cluster.local"], "byte_cap": 98304} | tojson)' \
  | kubectl apply -f - >/dev/null
# The kubelet updates the mounted file within about a minute; the dispatcher reads it on every use.
SIDV="" PODV=""
for _ in $(seq 40); do
  read -r SIDV PODV <<<"$(open verify)"
  [ -n "$SIDV" ] && break
  sleep 5
done
if [ -n "$SIDV" ]; then
  SESSIONS+=("$SIDV")
  pass "a profile added to the ConfigMap is offered without a restart (session $SIDV)"
  expect "000 200" "$(code "$PODV" http://example.com)" "verify: http://example.com (plain HTTP) through the proxy"
  expect "403 000" "$(code "$PODV" -k https://kubernetes.default.svc.cluster.local)" "verify: an allowed name inside the cluster is refused"
  line=$(audit "$SIDV" 'host=kubernetes.default')
  grep -q 'non-public' <<<"$line" && pass "audit: refused because it resolves to a non-public address" || bad "audit: ${line:-none}"
  # The cap (96 KiB in this profile) holds about a dozen requests; then the session is refused.
  n=0
  for _ in $(seq 40); do
    r=$(code "$PODV" https://example.com)
    [ "$r" = "200 200" ] || break
    n=$((n + 1))
  done
  line=$(audit "$SIDV" 'byte cap')
  if [ "$n" -lt 40 ] && [ -n "$line" ]; then pass "byte cap: session $SIDV cut off after $n requests (96 KiB)"
  else bad "byte cap: $n requests passed, audit ${line:-none}"; fi
  expect "403 000" "$(code "$PODV" https://example.com)" "byte cap: the next request of that session is refused"
  expect "200 200" "$(code "$PODG" https://github.com)" "byte cap: another session is not affected"
else bad "the test profile was not offered within 200 s"; fi

restore
flux reconcile kustomization apps --with-source >/dev/null 2>&1
names=$(kubectl -n $S get configmap egress-profiles -o jsonpath='{.data.profiles\.json}' | jq -r 'keys | join(",")')
expect "git,none,packages" "$names" "Flux restored the profiles"
if [ -n "$PODV" ]; then
  # Once the file is updated, the running session's profile is gone: it reaches nothing. (It is over
  # its cap too, but the proxy checks the host first, so the reason tells which refused it.)
  line=""
  for _ in $(seq 40); do
    code "$PODV" http://example.com >/dev/null
    line=$(audit "$SIDV" 'host=example.com .*verdict="?denied')
    grep -q 'not on the allow-list of egress profile verify' <<<"$line" && break
    sleep 5
  done
  grep -q 'not on the allow-list of egress profile verify' <<<"$line" \
    && pass "after the restore: the running session's profile is gone, example.com refused as not on its list" \
    || bad "after the restore: ${line:-no audit line}"
fi

exit $fail
