#!/usr/bin/env bash
# Multi-step tasks through the real agent (task model:agent-eval): the agent loop's current model,
# the real dispatcher and gVisor sandboxes. Each task runs in a fresh named workspace; its outcome is
# then checked deterministically by reading the workspace through the dispatcher, not by trusting
# the model's answer.
#   scripts/model-eval/agent-eval.sh [RUNS]
# Prints one TSV line per run: model, task, pass, seconds, tool calls, error events.
set -uo pipefail

RUNS=${1:-2}
S=agent-sandboxes C=agent-control
CLI=rust/target/release/agent-cli
PORT=${DISPATCHER_PORT:-18084}
HOST=dispatcher.$S.svc.cluster.local
MODEL=$(kubectl -n $C get deploy agent-loop -o jsonpath='{.spec.template.spec.containers[0].env[?(@.name=="MODEL")].value}')

kubectl -n $S port-forward svc/dispatcher "$PORT:8081" >/dev/null 2>&1 &
pf=$!
CA=$(mktemp)
trap 'kill $pf 2>/dev/null; rm -f "$CA"' EXIT
kubectl -n $S get configmap in-cluster-ca -o jsonpath='{.data.ca\.crt}' >"$CA"
TOKEN=$(kubectl create token agent-loop -n $C --audience agent-dispatcher --duration 60m)
# The workspaces belong to the person agent-cli acts as (ADR-0024): act for them, as the agent loop does.
PERSON=system:serviceaccount:agent-users:${AGENT_USER:-owner}
api() { curl -s -m 120 --cacert "$CA" --resolve "$HOST:$PORT:127.0.0.1" -H "Authorization: Bearer $TOKEN" -H "x-on-behalf-of: $PERSON" -H 'content-type: application/json' "$@"; }
for _ in $(seq 100); do api -o /dev/null "https://$HOST:$PORT/v1/sessions" && break; sleep 0.2; done

# check <workspace> <command>: run the command in a session on the workspace; prints its stdout
check() {
  local sid out
  sid=$(api -X POST "https://$HOST:$PORT/v1/sessions" -d "{\"workspace\":\"$1\"}" | jq -r '.id // empty')
  [ -n "$sid" ] || { echo "no-session"; return; }
  out=$(api -X POST -H 'accept: application/json, text/event-stream' -H 'mcp-protocol-version: 2025-06-18' \
    "https://$HOST:$PORT/v1/sessions/$sid/mcp" \
    -d "$(jq -nc --arg c "$2" '{jsonrpc:"2.0",id:1,method:"tools/call",params:{name:"bash",arguments:{command:$c}}}')" |
    jq -r '.result.content[0].text // .error.message')
  api -X DELETE "https://$HOST:$PORT/v1/sessions/$sid" -o /dev/null
  sed -n '/^--- stdout ---$/,/^--- stderr ---$/p' <<<"$out" | sed '1d;/^--- stderr ---$/d'
}
gone() { for _ in $(seq 60); do kubectl -n $S get sandboxclaim "ws-$1" >/dev/null 2>&1 || return 0; sleep 1; done; }

TASKS=(${TASKS:-fib dirs sum fix csv lib resume})
prompt() {
  case $1 in
    fib) echo 'Write a bash script fib.sh that prints the first 15 Fibonacci numbers, starting with 0 and 1, one per line. Make it executable, run it, and save its output to fib.txt.' ;;
    dirs) echo 'Create directories a, b and c. In each one, create a file n.txt that contains only the name of its directory. Then concatenate a/n.txt, b/n.txt and c/n.txt, in that order, into all.txt.' ;;
    sum) echo 'Create a file nums.txt with the integers from 1 to 100, one per line. Then compute the sum of the numbers in nums.txt that are divisible by 3 or by 5, and write only that sum to result.txt.' ;;
    fix) echo 'Save this script as count.sh, run it with bash, find and fix its bug so that it prints 10, and run it again: for i in $(seq 1 10) do echo $i; done | wc -l' ;;
    csv) echo 'Create sales.csv with the header line region,amount and these rows: north,120 / south,80 / north,45 / east,200 / south,15. Then write totals.txt with one line per region: the region name, a space, and its total amount, sorted by total from highest to lowest.' ;;
    lib) echo 'Write lib.sh defining a bash function greet that prints "hello, " followed by its first argument. Write main.sh that sources lib.sh and calls greet once for each line of names.txt. Create names.txt with the lines ada, linus and grace. Run main.sh and save its output to out.txt.' ;;
    resume) echo 'An earlier session left a number in counter.txt in your workspace. Add 7 to it and write the result back to counter.txt, replacing the old number.' ;;
  esac
}
verify() { # prints OK when the workspace holds the right result
  case $1 in
    fib) echo '[ -x fib.sh ] && [ "$(wc -l < fib.txt)" -eq 15 ] && [ "$(head -1 fib.txt)" = 0 ] && [ "$(tail -1 fib.txt)" = 377 ] && echo OK' ;;
    dirs) echo '[ "$(tr -d "\n " < all.txt)" = abc ] && echo OK' ;;
    sum) echo '[ "$(tr -d "\n " < result.txt)" = 2418 ] && echo OK' ;;
    fix) echo '[ "$(bash count.sh 2>/dev/null | tr -d " ")" = 10 ] && echo OK' ;;
    csv) echo '[ "$(cat totals.txt)" = "$(printf "east 200\nnorth 165\nsouth 95")" ] && echo OK' ;;
    lib) echo '[ "$(cat out.txt)" = "$(printf "hello, ada\nhello, linus\nhello, grace")" ] && grep -q lib.sh main.sh && echo OK' ;;
    resume) echo '[ "$(tr -d "\n " < counter.txt)" = 42 ] && echo OK' ;;
  esac
}
seed() { # state an earlier session leaves behind, written without the model
  case $1 in
    resume) check "$2" 'echo 35 > counter.txt' >/dev/null; gone "$2" ;;
  esac
}

for run in $(seq "$RUNS"); do
  for t in "${TASKS[@]}"; do
    ws="eval-$t-$run-$RANDOM"
    seed "$t" "$ws"
    started=$(date +%s)
    events=$($CLI --json run --workspace "$ws" "$(prompt "$t")" 2>/dev/null)
    secs=$(( $(date +%s) - started ))
    tools=$(jq -c 'select(.type=="tool_use")' <<<"$events" | grep -c .)
    errors=$(jq -c 'select(.type=="error")' <<<"$events" | grep -c .)
    gone "$ws"
    ok=$(check "$ws" "$(verify "$t")")
    note=""
    if [ "$ok" = OK ]; then pass=pass; else
      pass=FAIL
      # What the model did instead: its tool calls, and what the workspace holds.
      note="$(jq -r 'select(.type=="tool_use") | .input.command // (.name + " " + (.input.path // ""))' <<<"$events" | paste -sd ';' - | cut -c1-160) | $(check "$ws" 'ls; head -c 120 counter.txt totals.txt out.txt result.txt all.txt 2>/dev/null' | paste -sd ' ' - | cut -c1-120)"
    fi
    printf '%s\t%s\t%s\t%s\t%s\t%s\t%s\n' "$MODEL" "$t" "$pass" "$secs" "$tools" "$errors" "$note"
    gone "$ws"
    api -X DELETE "https://$HOST:$PORT/v1/workspaces/$ws" -o /dev/null
  done
done
