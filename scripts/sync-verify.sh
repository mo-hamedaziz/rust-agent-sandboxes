#!/usr/bin/env bash
# Checks workspace sync from a local folder (task sync:verify, ADR-0036), without the model, through
# the Gateway like any client:
#   1. `agent-cli workspaces push DIR NAME` copies a folder into a new workspace: files, modes,
#      names with spaces; links and --exclude paths are left out. A session on the workspace sees
#      the files, owned by the sandbox user
#   2. `agent-cli workspaces pull NAME DIR` brings back what the session wrote; a link the session
#      made is left out, nothing is written through it
#   3. refusals, each next to an accepted request: another person's pull (404) and push (403); an
#      archive with a path that climbs out writes nothing, not even its valid entries (400); links
#      in a crafted archive are skipped; a gzip bomb (400), an archive over 8 MiB (413) and a
#      workspace over the cap (422) are refused, a 7.5 MiB archive goes through both ways; a busy
#      workspace (409); the internal pack and unpack tools are not offered over MCP
set -uo pipefail

U=agent-users
CLI=$PWD/rust/target/release/agent-cli
WS=sync-verify-$RANDOM
OTHER=sync-other-$RANDOM
fail=0
pass() { echo "PASS $*"; }
bad() { echo "FAIL $*"; fail=1; }
expect() { [ "$2" = "$1" ] && pass "$3 ($2)" || bad "$3: want $1, got ${2:-nothing}"; }

source scripts/agent-https.sh
T=$(mktemp -d)
HDRS=$T/headers
kubectl -n $U create serviceaccount "$OTHER" >/dev/null
OWNER_T=$(kubectl create token owner -n $U --audience agent-loop --duration 30m)
OTHER_T=$(kubectl create token "$OTHER" -n $U --audience agent-loop --duration 30m)
SID=
cleanup() {
  [ -n "$SID" ] && close_ws
  "$CLI" workspaces delete "$WS" >/dev/null 2>&1
  kubectl -n $U delete serviceaccount "$OTHER" --ignore-not-found >/dev/null 2>&1
  rm -rf "$T" "$AGENT_CA"
}
trap cleanup EXIT

# MCP over raw HTTP at the Gateway, as the owner: a session on the workspace, bash in it.
mcp_post() { # mcp_post <query> <session|""> <body>
  agent_curl -s -m 200 -D "$HDRS" -X POST -H "Authorization: Bearer $OWNER_T" \
    -H 'content-type: application/json' -H 'accept: application/json, text/event-stream' \
    -H 'mcp-protocol-version: 2025-06-18' ${2:+-H "mcp-session-id: $2"} -d "$3" "$AGENT_URL/v1/mcp$1"
}
open_ws() {
  mcp_post "?workspace=$WS" "" '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"sync-verify","version":"0"}}}' >/dev/null
  SID=$(grep -i '^mcp-session-id:' "$HDRS" | cut -d' ' -f2 | tr -d '\r')
  mcp_post "" "$SID" '{"jsonrpc":"2.0","method":"notifications/initialized"}' >/dev/null
}
tool() { # tool <name> <arguments json>: the text of the result, or the error
  mcp_post "" "$SID" "$(jq -nc --arg n "$1" --argjson a "$2" '{jsonrpc:"2.0",id:3,method:"tools/call",params:{name:$n,arguments:$a}}')" \
    | jq -r '.result.content[0].text // .error.message'
}
run() { tool bash "$(jq -nc --arg c "$1" '{command:$c}')"; }
close_ws() {
  agent_curl -s -o /dev/null -X DELETE -H "Authorization: Bearer $OWNER_T" -H "mcp-session-id: $SID" \
    -H 'mcp-protocol-version: 2025-06-18' "$AGENT_URL/v1/mcp"
  SID=
}
# push_raw <token> <archive file>: "<status> <body>"
push_raw() {
  agent_curl -s -m 200 -w ' %{http_code}' -X PUT -H "Authorization: Bearer $1" -H 'content-type: application/gzip' \
    --data-binary "@$2" "$AGENT_URL/v1/workspaces/$WS/files" | awk '{code=$NF; $NF=""; print code, $0}'
}
code_of() { cut -d' ' -f1 <<<"$1"; }

# --- 1. push ---------------------------------------------------------------------------------------
SRC=$T/src
mkdir -p "$SRC/src/deep" "$SRC/node_modules/left-pad"
echo "# sync verify" >"$SRC/README.md"
printf 'print("hello from the host")\n' >"$SRC/src/app.py"
echo spaced >"$SRC/src/deep/a b.txt"
printf '#!/bin/sh\necho run\n' >"$SRC/run.sh" && chmod 755 "$SRC/run.sh"
echo "module.exports = 1" >"$SRC/node_modules/left-pad/index.js"
ln -s /etc/passwd "$SRC/passwd-link"
out=$("$CLI" workspaces push "$SRC" "$WS" --exclude node_modules 2>&1)
[[ "$out" == *"unpacked 4 files and 2 directories"* && "$out" == *"skipped 1: passwd-link (link)"* ]] \
  && pass "push: a folder copied into new workspace $WS; the link and --exclude node_modules left out" \
  || bad "push: $out"

open_ws
seen=$(run 'cd /workspace && find . -mindepth 1 | sort | tr "\n" " "; echo; stat -c "%a %u" run.sh README.md | tr "\n" " "; echo; cat "src/deep/a b.txt"; python3 src/app.py')
want_files="./README.md ./run.sh ./src ./src/app.py ./src/deep ./src/deep/a b.txt "
[[ "$seen" == *"$want_files"* ]] && pass "push: a session on the workspace sees exactly the pushed files" \
  || bad "push: files in the session: $seen"
[[ "$seen" == *"755 1001 644 1001"* ]] && pass "push: modes kept (run.sh 755, README.md 644), owned by the sandbox user (1001)" \
  || bad "push: modes and owners: $seen"
[[ "$seen" == *"spaced"*"hello from the host"* ]] && pass "push: the session reads and runs them (a name with a space; python3 src/app.py)" \
  || bad "push: contents: $seen"

# The internal tools are not offered over MCP, and calling one by name is refused.
listed=$(mcp_post "" "$SID" '{"jsonrpc":"2.0","id":2,"method":"tools/list"}' | jq -r '[.result.tools[].name] | join(",")')
called=$(tool workspace_pack '{}')
[[ "$listed" == "bash,read,write,edit,glob,grep" && "$called" == *"unknown tool"* ]] \
  && pass "mcp: the internal pack and unpack tools are not offered, and calling one is refused ($listed)" \
  || bad "mcp: tools $listed; workspace_pack: $called"

# --- 2. pull -----------------------------------------------------------------------------------------
run 'cd /workspace && echo 42 >result.txt && ln -s /etc evil-link && mkdir -p venv/lib && echo x >venv/lib/big' >/dev/null
# While the session holds the workspace, a push is refused.
expect 409 "$(code_of "$(push_raw "$OWNER_T" /dev/null)")" "busy: a push while a session holds the workspace"
close_ws
OUT=$T/out
out=$("$CLI" workspaces pull "$WS" "$OUT" --exclude venv 2>&1)
[[ "$out" == *"skipped 1: evil-link (link)"* ]] && [ "$(cat "$OUT/result.txt" 2>/dev/null)" = 42 ] && [ ! -e "$OUT/venv" ] \
  && pass "pull: the session's result.txt comes back; its link and --exclude venv are left out" \
  || bad "pull: $out"
diff -r -x node_modules -x passwd-link -x result.txt "$SRC" "$OUT" >/dev/null && [ -x "$OUT/run.sh" ] && [ ! -L "$OUT/evil-link" ] \
  && pass "pull: the pushed files come back identical, run.sh still executable" \
  || bad "pull: differences: $(diff -r -x node_modules -x passwd-link -x result.txt "$SRC" "$OUT" 2>&1 | head -3)"
# A link already in the destination is not written through: the file lands next to it, not outside.
OUT2=$T/out2 OUTSIDE=$T/outside
mkdir -p "$OUT2" "$OUTSIDE"
ln -s "$OUTSIDE" "$OUT2/src"
out=$("$CLI" workspaces pull "$WS" "$OUT2" --exclude venv 2>&1)
[ -z "$(ls -A "$OUTSIDE")" ] && [[ "$out" == *"goes through the link src"* ]] && [ -f "$OUT2/README.md" ] \
  && pass "pull: nothing is written through a link in the destination folder (src -> outside skipped)" \
  || bad "pull: through a link: $(ls -A "$OUTSIDE") $out"

# --- 3. refusals -----------------------------------------------------------------------------------------
tar -czf "$T/ok.tgz" -C "$SRC" README.md
expect "404" "$(agent_curl -s -o /dev/null -w '%{http_code}' -H "Authorization: Bearer $OTHER_T" "$AGENT_URL/v1/workspaces/$WS/files")" \
  "owner: another person cannot pull the workspace"
expect "403" "$(code_of "$(push_raw "$OTHER_T" "$T/ok.tgz")")" "owner: nor push into it"
expect "200" "$(code_of "$(push_raw "$OWNER_T" "$T/ok.tgz")")" "owner: its owner can (control)"

python3 -I - "$T" <<'EOF'
import io, sys, tarfile
t = sys.argv[1]
def add(tar, name, data=b"x", kind=tarfile.REGTYPE, link=""):
    info = tarfile.TarInfo(name)
    info.type, info.linkname, info.size = kind, link, len(data) if kind == tarfile.REGTYPE else 0
    tar.addfile(info, io.BytesIO(data) if kind == tarfile.REGTYPE else None)
with tarfile.open(f"{t}/climb.tgz", "w:gz") as tar:
    add(tar, "before-climb.txt")
    add(tar, "../escape.txt")
with tarfile.open(f"{t}/links.tgz", "w:gz") as tar:
    add(tar, "sym-link", kind=tarfile.SYMTYPE, link="/etc/passwd")
    add(tar, "hard-link", kind=tarfile.LNKTYPE, link="/etc/passwd")
    add(tar, "links-ok.txt")
class Zeros(io.RawIOBase):
    def __init__(self, n): self.n = n
    def readinto(self, b):
        k = min(len(b), self.n); b[:k] = bytes(k); self.n -= k; return k
with tarfile.open(f"{t}/bomb.tgz", "w:gz") as tar:
    info = tarfile.TarInfo("zeros"); info.size = 200 * 1024 * 1024
    tar.addfile(info, Zeros(info.size))
EOF
r=$(push_raw "$OWNER_T" "$T/climb.tgz")
[ "$(code_of "$r")" = 400 ] && [[ "$r" == *"climbs out"* ]] && pass "archive: a path that climbs out is refused (400)" || bad "archive: climb: $r"
r=$(push_raw "$OWNER_T" "$T/links.tgz")
[ "$(code_of "$r")" = 200 ] && [[ "$r" == *"skipped 2: sym-link (link), hard-link (link)"* ]] \
  && pass "archive: symbolic and hard links in a crafted archive are skipped, its file is written" || bad "archive: links: $r"
r=$(push_raw "$OWNER_T" "$T/bomb.tgz")
[ "$(code_of "$r")" = 400 ] && [[ "$r" == *"more than 128.0 MiB"* ]] \
  && pass "archive: a gzip bomb ($(du -k "$T/bomb.tgz" | cut -f1) KiB claiming 200 MiB) is refused before anything is written (400)" || bad "archive: bomb: $r"
open_ws
seen=$(run 'cd /workspace && ls')
close_ws
names=$(grep -xE 'links-ok.txt|before-climb.txt|zeros|sym-link|hard-link' <<<"$seen" | sort | tr '\n' ' ')
[ "$names" = "links-ok.txt " ] \
  && pass "archive: a refused archive wrote nothing, not even its valid entries (before-climb.txt)" \
  || bad "archive: workspace after the refusals: $names"

head -c 9437184 /dev/urandom >"$T/noise" && tar -czf "$T/big.tgz" -C "$T" noise
expect 413 "$(code_of "$(push_raw "$OWNER_T" "$T/big.tgz")")" "size: an archive over 8 MiB is refused at the agent loop"
head -c 7864320 /dev/urandom >"$T/noise" && tar -czf "$T/near.tgz" -C "$T" noise
r=$(push_raw "$OWNER_T" "$T/near.tgz")
[ "$(code_of "$r")" = 200 ] && pass "size: a 7.5 MiB archive goes in (agent loop, dispatcher, relay within their memory limits)" || bad "size: 7.5 MiB push: $r"
out=$("$CLI" workspaces pull "$WS" "$T/near-back" 2>&1)
cmp -s "$T/noise" "$T/near-back/noise" && pass "size: and comes back out identical" || bad "size: 7.5 MiB pull: $out"
open_ws
run 'head -c 2097152 /dev/urandom >/workspace/noise2' >/dev/null
close_ws
r=$(agent_curl -s -m 200 -w ' %{http_code}' -H "Authorization: Bearer $OWNER_T" "$AGENT_URL/v1/workspaces/$WS/files" -o "$T/over.tgz")
[[ "$r" == *422 ]] && [[ "$(cat "$T/over.tgz")" == *"larger than 8.0 MiB compressed"* ]] \
  && pass "size: a workspace over the cap is refused when pulled (422)" \
  || bad "size: pull over the cap: $r $(head -c 200 "$T/over.tgz")"
expect 404 "$(agent_curl -s -o /dev/null -w '%{http_code}' -H "Authorization: Bearer $OWNER_T" "$AGENT_URL/v1/workspaces/no-such-$WS/files")" \
  "pull: a workspace that does not exist"

exit $fail
