#!/usr/bin/env bash
# Checks that any MCP client can use the sandboxes (task mcp:verify, ADR-0031):
#   1. the official Python MCP SDK launches `agent-cli mcp` over stdio: tools, gVisor, files, one
#      sandbox per client, a named workspace kept and refused while busy
#   2. every sandbox is released when its client goes away
#   3. the MCP Inspector's CLI, another stock client, runs a tool through `agent-cli mcp`; with
#      `--egress packages` its sandbox reaches PyPI through the egress proxy, without it nothing;
#      with `--workspace NAME --sync DIR` it finds the folder's files in its sandbox
#   4. raw HTTP at the Gateway: no token 401; another person cannot use an MCP session (404), its
#      owner can (control); DELETE releases it
set -uo pipefail
S=agent-sandboxes U=agent-users
VENV=${MCP_TEST_VENV:-$HOME/.cache/rust-agent-sandboxes/mcp-test-venv}
CLI=$PWD/rust/target/release/agent-cli
INSPECTOR=@modelcontextprotocol/inspector@2.17.0
WS=mcp-verify-$RANDOM
OTHER=mcp-other-$RANDOM
fail=0
pass() { echo "PASS $*"; }
bad() { echo "FAIL $*"; fail=1; }
expect() { [ "$2" = "$1" ] && pass "$3 ($2)" || bad "$3: want $1, got ${2:-nothing}"; }
[ -x "$VENV/bin/python" ] || { echo "FAIL mcp: no MCP SDK venv at $VENV (task mcp:clients)"; exit 1; }
source scripts/agent-https.sh
kubectl -n $U create serviceaccount "$OTHER" >/dev/null
cleanup() {
  kubectl -n $U delete serviceaccount "$OTHER" --ignore-not-found >/dev/null 2>&1
  "$CLI" workspaces delete "$WS" >/dev/null 2>&1
  rm -f "$AGENT_CA"
}
trap cleanup EXIT

# --- 1. the Python SDK -------------------------------------------------------------------------------
out=$("$VENV/bin/python" scripts/mcp-test.py "$CLI" "$WS" 2>/dev/null)
grep -E '^(PASS|FAIL)' <<<"$out"
grep -q '^FAIL' <<<"$out" && fail=1
grep -q '^PASS' <<<"$out" || bad "sdk: the Python client did not run"
pods=()
read -r -a pods <<<"$(grep '^SANDBOXES' <<<"$out" | cut -d' ' -s -f2-)"

# --- 2. release on disconnect ---------------------------------------------------------------------------
left=1
for _ in $(seq 60); do
  left=0
  for p in ${pods[@]+"${pods[@]}"}; do kubectl -n $S get pod "$p" >/dev/null 2>&1 && left=$((left + 1)); done
  [ $left = 0 ] && break
  sleep 1
done
[ ${#pods[@]} -ge 4 ] && [ $left = 0 ] && pass "release: all ${#pods[@]} sandboxes deleted once their clients went away" \
  || bad "release: $left of ${#pods[@]} sandboxes left"

# --- 3. the MCP Inspector CLI ----------------------------------------------------------------------------
insp=$(npx -y "$INSPECTOR" --cli "$CLI" mcp --method tools/call --tool-name bash --tool-arg 'command=uname -r' 2>/dev/null)
grep -q gvisor <<<"$insp" && pass "inspector: MCP Inspector $INSPECTOR ran bash through agent-cli mcp ($(grep -o '[0-9.]*-gvisor' <<<"$insp" | head -1))" \
  || bad "inspector: no gVisor kernel in: $(head -c 300 <<<"$insp")"
# An egress profile chosen by the MCP client's command line (ADR-0035): the same request to PyPI is
# answered with the profile, and refused by the proxy without it.
pypi() { npx -y "$INSPECTOR" --cli "$CLI" mcp "$@" --method tools/call --tool-name bash \
  --tool-arg "command=echo pypi=\$(curl -s -m 20 -o /dev/null -w '%{http_connect}-%{http_code}' https://pypi.org/simple/six/)" 2>/dev/null \
  | grep -o 'pypi=[0-9]*-[0-9]*' | head -1; }
expect "pypi=200-200" "$(pypi --egress packages)" "inspector: with --egress packages, the sandbox reaches pypi.org through the egress proxy"
expect "pypi=403-000" "$(pypi)" "inspector: without a profile, the same request is refused by the proxy"
# --sync pushes a local folder into the workspace before the client starts (ADR-0036).
SYNC=$(mktemp -d)
echo "synced $RANDOM" >"$SYNC/hello.txt"
synced=$(npx -y "$INSPECTOR" --cli "$CLI" mcp --workspace "$WS" --sync "$SYNC" --method tools/call --tool-name bash \
  --tool-arg 'command=cat /workspace/hello.txt' 2>/dev/null | grep -o 'synced [0-9]*' | head -1)
expect "$(cat "$SYNC/hello.txt")" "$synced" "inspector: --sync pushes a local folder into the workspace before the client starts"
rm -rf "$SYNC"

# --- 4. raw HTTP at the Gateway ---------------------------------------------------------------------------
OWNER_T=$(kubectl create token owner -n $U --audience agent-loop --duration 10m)
OTHER_T=$(kubectl create token "$OTHER" -n $U --audience agent-loop --duration 10m)
INIT='{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"curl","version":"0"}}}'
PING='{"jsonrpc":"2.0","id":2,"method":"ping"}'
mcp() { # mcp <method> <token|-> [session] [body]: prints "<status> <session-id header>"
  local hdrs args
  hdrs=$(mktemp)
  args=(-s -o /dev/null -D "$hdrs" -w '%{http_code}' -X "$1"
        -H 'content-type: application/json' -H 'accept: application/json, text/event-stream'
        -H 'mcp-protocol-version: 2025-06-18')
  [ "$2" != - ] && args+=(-H "Authorization: Bearer $2")
  [ -n "${3:-}" ] && args+=(-H "mcp-session-id: $3")
  [ -n "${4:-}" ] && args+=(-d "$4")
  local code; code=$(agent_curl "${args[@]}" "$AGENT_URL/v1/mcp")
  echo "$code $(grep -i '^mcp-session-id:' "$hdrs" | cut -d' ' -f2 | tr -d '\r')"
  rm -f "$hdrs"
}
expect 401 "$(mcp POST - "" "$INIT" | cut -d' ' -f1)" "http: initialize without a token"
read -r code sid <<<"$(mcp POST "$OWNER_T" "" "$INIT")"
[ "$code" = 200 ] && [ -n "$sid" ] && pass "http: initialize as owner opens MCP session $sid" || bad "http: initialize: $code"
expect 404 "$(mcp POST "$OTHER_T" "$sid" "$PING" | cut -d' ' -f1)" "http: another person cannot use that session"
expect 200 "$(mcp POST "$OWNER_T" "$sid" "$PING" | cut -d' ' -f1)" "http: its owner can (control)"
expect 204 "$(mcp DELETE "$OWNER_T" "$sid" | cut -d' ' -f1)" "http: DELETE releases it"
expect 404 "$(mcp POST "$OWNER_T" "$sid" "$PING" | cut -d' ' -f1)" "http: the released session is gone"

exit $fail
