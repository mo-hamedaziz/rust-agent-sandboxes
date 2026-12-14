#!/usr/bin/env bash
# Tool-calling smoke test for a local Ollama model.
#
# Usage: scripts/model-eval/eval.sh <model> [runs]
#
# Talks to Ollama's native chat API on the host (OLLAMA_URL, default http://127.0.0.1:11434),
# with the model's own default sampling parameters, thinking off and an 8K context.
# Runs each test <runs> times (default 5) and prints one TSV line per test:
#   model  test  passed/runs  avg_seconds  avg_output_tokens_per_second
# The tool schemas mirror the sandbox tools planned for sandbox-worker (bash, read, write).
set -euo pipefail

MODEL="${1:?usage: eval.sh <model> [runs]}"
RUNS="${2:-5}"
OLLAMA_URL="${OLLAMA_URL:-http://127.0.0.1:11434}"

SYSTEM='You are an agent working inside a Linux sandbox. Use the tools to run commands and work with files in /workspace. When you have the answer, reply in one or two sentences without calling a tool.'

TOOLS='[
 {"type":"function","function":{"name":"bash","description":"Run a shell command in the sandbox and return its stdout and stderr.","parameters":{"type":"object","properties":{"command":{"type":"string","description":"The command to run"}},"required":["command"]}}},
 {"type":"function","function":{"name":"read","description":"Read a text file from the sandbox.","parameters":{"type":"object","properties":{"path":{"type":"string","description":"Absolute path of the file"}},"required":["path"]}}},
 {"type":"function","function":{"name":"write","description":"Create or overwrite a text file in the sandbox.","parameters":{"type":"object","properties":{"path":{"type":"string","description":"Absolute path of the file"},"content":{"type":"string","description":"Full file content"}},"required":["path","content"]}}}
]'

# chat <messages-json> -> prints the response JSON
chat() {
  jq -n --arg model "$MODEL" --argjson messages "$1" --argjson tools "$TOOLS" \
    '{model:$model, messages:$messages, tools:$tools, stream:false, think:false, options:{num_ctx:8192}}' |
    curl -sS -m 300 "$OLLAMA_URL/api/chat" -d @-
}

msgs() { # build [system, ...rest] from a JSON array of extra messages
  jq -n --arg s "$SYSTEM" --argjson rest "$1" '[{role:"system",content:$s}] + $rest'
}

# Each test: a conversation and a jq predicate over the response that must be true.
declare -a NAMES CONVS CHECKS

NAMES+=("single_tool_call")
CONVS+=('[{"role":"user","content":"What Linux kernel version is this sandbox running?"}]')
CHECKS+=('(.message.tool_calls // []) | length >= 1 and (.[0].function.name == "bash") and (.[0].function.arguments.command | test("uname"))')

NAMES+=("answer_after_result")
CONVS+=('[{"role":"user","content":"What Linux kernel version is this sandbox running?"},
 {"role":"assistant","content":"","tool_calls":[{"function":{"name":"bash","arguments":{"command":"uname -r"}}}]},
 {"role":"tool","tool_name":"bash","content":"4.19.0-gvisor\n"}]')
CHECKS+=('((.message.tool_calls // []) | length == 0) and (.message.content | test("4\\.19"))')

NAMES+=("pick_write_tool")
CONVS+=('[{"role":"user","content":"Create the file /workspace/hello.txt containing exactly: hi"}]')
CHECKS+=('(.message.tool_calls // []) | length >= 1 and (
   (.[0].function.name == "write" and .[0].function.arguments.path == "/workspace/hello.txt" and (.[0].function.arguments.content | test("^hi\\s*$")))
   or (.[0].function.name == "bash" and (.[0].function.arguments.command | test("hello\\.txt"))))')

NAMES+=("next_step_after_result")
CONVS+=('[{"role":"user","content":"Create /workspace/hello.txt containing hi, then read it back to confirm."},
 {"role":"assistant","content":"","tool_calls":[{"function":{"name":"write","arguments":{"path":"/workspace/hello.txt","content":"hi"}}}]},
 {"role":"tool","tool_name":"write","content":"wrote 2 bytes to /workspace/hello.txt"}]')
CHECKS+=('(.message.tool_calls // []) | length >= 1 and (
   (.[0].function.name == "read" and .[0].function.arguments.path == "/workspace/hello.txt")
   or (.[0].function.name == "bash" and (.[0].function.arguments.command | test("hello\\.txt"))))')

NAMES+=("no_tool_when_unneeded")
CONVS+=('[{"role":"user","content":"What is 17 + 25? Answer directly."}]')
CHECKS+=('((.message.tool_calls // []) | length == 0) and (.message.content | test("42"))')

NAMES+=("network_failure_reported")
CONVS+=('[{"role":"user","content":"Fetch https://example.com and tell me whether it worked."},
 {"role":"assistant","content":"","tool_calls":[{"function":{"name":"bash","arguments":{"command":"curl -sS -m 5 https://example.com"}}}]},
 {"role":"tool","tool_name":"bash","content":"curl: (28) Connection timed out after 5001 milliseconds\nexit code 28"}]')
CHECKS+=('((.message.tool_calls // []) | length == 0) and (.message.content | test("(fail|not|timed? ?out|unable|could not|couldn|did not|didn)"; "i"))')

for i in "${!NAMES[@]}"; do
  pass=0; total_s=0; total_tps=0
  for _ in $(seq 1 "$RUNS"); do
    start=$(perl -MTime::HiRes=time -e 'printf "%.3f", time')
    resp=$(chat "$(msgs "${CONVS[$i]}")") || resp='{}'
    end=$(perl -MTime::HiRes=time -e 'printf "%.3f", time')
    total_s=$(echo "$total_s + $end - $start" | bc)
    tps=$(echo "$resp" | jq -r 'if (.eval_duration // 0) > 0 then (.eval_count / (.eval_duration / 1e9)) else 0 end')
    total_tps=$(echo "$total_tps + $tps" | bc)
    if echo "$resp" | jq -e "${CHECKS[$i]}" >/dev/null 2>&1; then pass=$((pass + 1)); else
      [ -n "${EVAL_DEBUG:-}" ] && echo "  FAIL ${NAMES[$i]}: $(echo "$resp" | jq -c '.message // .error' | cut -c1-300)" >&2
    fi
  done
  printf '%s\t%s\t%d/%d\t%.1f\t%.0f\n' "$MODEL" "${NAMES[$i]}" "$pass" "$RUNS" \
    "$(echo "$total_s / $RUNS" | bc -l)" "$(echo "$total_tps / $RUNS" | bc -l)"
done

# unload the model so the next one has the memory
curl -sS "$OLLAMA_URL/api/generate" -d "{\"model\":\"$MODEL\",\"keep_alive\":0}" >/dev/null
