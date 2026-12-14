#!/usr/bin/env bash
# Checks one warm sandbox pod end to end (task sandbox:verify).
#
# Tool calls go through the real path inside the pod: `sandbox-worker call` in the relay container
# sends them to the executor container over the pod's loopback. Every network check is paired with a
# control that shows the check could have passed (DNS answers for the allowed name, the executor
# answers the relay), so a broken probe cannot report PASS.
set -uo pipefail

NS=agent-sandboxes
fail=0
pass() { echo "PASS $*"; }
bad() { echo "FAIL $*"; fail=1; }

ready=$(kubectl -n "$NS" get sandbox -l agents.x-k8s.io/warm-pool-sandbox \
  -o jsonpath='{range .items[*]}{.status.conditions[?(@.type=="Ready")].status}{"\n"}{end}' | grep -c True)
want=$(kubectl -n "$NS" get sandboxwarmpool sandbox -o jsonpath='{.spec.replicas}')
if [ "$ready" -ge "$want" ]; then pass "warm pool: $ready/$want sandboxes ready"; else bad "warm pool: $ready/$want sandboxes ready"; fi

pod=$(kubectl -n "$NS" get pod -l app.kubernetes.io/name=sandbox --field-selector=status.phase=Running -o jsonpath='{.items[0].metadata.name}')
[ -n "$pod" ] || { bad "no running sandbox pod"; exit 1; }
echo "     (checking pod $pod)"

# call <tool> <json>: run a tool through relay -> executor; prints the result, returns 1 on a tool error
call() { kubectl -n "$NS" exec "$pod" -c relay -- sandbox-worker call "$1" "$2" 2>&1; }
sh_in() { call bash "$(jq -nc --arg c "$1" '{command: $c}')"; }

# --- runtime and identity ----------------------------------------------------------------------
rc=$(kubectl -n "$NS" get pod "$pod" -o jsonpath='{.spec.runtimeClassName}')
out=$(sh_in 'dmesg | head -1; uname -r')
if [ "$rc" = gvisor ] && grep -q "Starting gVisor" <<<"$out"; then pass "gvisor: runtimeClass gvisor, guest kernel $(tail -1 <<<"$out")"; else bad "gvisor: runtimeClass=$rc, $out"; fi

if grep -q "relay-path-ok" <<<"$(sh_in 'echo relay-path-ok')"; then pass "relay -> executor: tool call answered over the pod loopback"; else bad "relay -> executor: no answer"; fi

out=$(sh_in 'id -u; ls /var/run/secrets 2>&1; touch /usr/probe 2>&1')
if grep -qx 1001 <<<"$out" && grep -q "No such file" <<<"$out"; then pass "executor: runs as uid 1001 and mounts no token"; else bad "executor identity: $out"; fi
if grep -q "Permission denied\|Read-only" <<<"$out"; then pass "executor: root filesystem is read-only"; else bad "executor: root filesystem writable: $out"; fi

claims=$(kubectl -n "$NS" exec "$pod" -c relay -- cat /var/run/secrets/agent-dispatcher/token | cut -d. -f2 | tr '_-' '/+' |
  awk '{ while (length($0) % 4) $0 = $0 "="; print }' | base64 -d 2>/dev/null)
aud=$(jq -r '.aud | join(",")' <<<"$claims" 2>/dev/null)
bound=$(jq -r '."kubernetes.io".pod.name' <<<"$claims" 2>/dev/null)
if [ "$aud" = agent-dispatcher ] && [ "$bound" = "$pod" ]; then pass "relay: token audience agent-dispatcher, bound to pod $bound"; else bad "relay token: aud=$aud pod=$bound"; fi

# --- tools ----------------------------------------------------------------------------------------
call write '{"path":"verify/hello.txt","content":"hello sandbox\n"}' >/dev/null
call edit '{"path":"verify/hello.txt","old_string":"sandbox","new_string":"gVisor"}' >/dev/null
r=$(call read '{"path":"/workspace/verify/hello.txt"}')
g=$(call glob '{"pattern":"**/*.txt"}')
s=$(call grep '{"pattern":"gvisor","case_insensitive":true}')
# read returns the file exactly as stored: no line-number prefixes (step 7d).
if [ "$r" = "hello gVisor" ] && grep -qx "verify/hello.txt" <<<"$g" && grep -q "verify/hello.txt:1:hello gVisor" <<<"$s"; then
  pass "tools: write, edit, read, glob, grep round trip in /workspace"
else bad "tools: read=$r glob=$g grep=$s"; fi
if out=$(call read '{"path":"/etc/passwd"}'); then bad "tools: read /etc/passwd allowed"; elif grep -q "outside the workspace" <<<"$out"; then pass "tools: paths outside /workspace rejected"; else bad "tools: unexpected: $out"; fi
call bash '{"command":"rm -rf verify"}' >/dev/null

# --- network (ADR-0010: the dispatcher only) ------------------------------------------------------
out=$(sh_in 'nslookup dispatcher.agent-sandboxes.svc.cluster.local 2>&1; nslookup example.com 2>&1')
allowed=$(grep "dispatcher.agent-sandboxes" <<<"$out" | head -1)
if grep -q REFUSED <<<"$allowed"; then bad "dns: dispatcher name refused: $allowed"
elif [ -n "$allowed" ] || grep -q "^Name:" <<<"$out"; then pass "dns control: dispatcher name is answered (${allowed:-resolved})"
else bad "dns control: no answer for the dispatcher name: $out"; fi
if grep -q "example.com: REFUSED" <<<"$out"; then pass "dns: other names refused by the DNS policy"; else bad "dns: example.com not refused: $out"; fi

# Each target is reachable from a pod without policy (checked from the default namespace in step 3),
# so a timeout here is the policy, not a dead target. -k: a TLS error must not count as "blocked".
# --noproxy: commands have http(s)_proxy set to the egress forwarder (ADR-0034); these checks are
# about the direct path, which Cilium closes (the proxied path: task egress:verify).
node_ip=$(kubectl get pod -n "$NS" "$pod" -o jsonpath='{.status.hostIP}')
host=$(kubectl -n flux-system get configmap cluster-settings -o jsonpath='{.data.HOST_ADDRESS}')   # ADR-0038
for target in "http://1.1.1.1 internet" "http://$host:11434 host-address(Ollama)" \
              "https://10.96.0.1 kubernetes-API" "https://$node_ip:10250/pods kubelet"; do
  set -- $target
  out=$(sh_in "curl --noproxy '*' -k -sS -m 5 -o /dev/null $1; echo rc=\$?")
  if grep -q "rc=0" <<<"$out"; then bad "egress: $2 ($1) reachable"; else pass "egress: $2 blocked ($(grep -o 'rc=[0-9]*' <<<"$out"))"; fi
done

# --- process limits (docs/steps/06b-process-limits.md) -------------------------------------------
# Before the limits, a fork bomb OOM-killed gVisor's kernel and restarted the whole sandbox
# (restart counts went up): the restart check below is what catches a missing limit.
uid=$(kubectl -n "$NS" get pod "$pod" -o jsonpath='{.metadata.uid}')
node=$(kubectl -n "$NS" get pod "$pod" -o jsonpath='{.spec.nodeName}')
pids_max=$(docker exec "$node" sh -c "cat \$(find /sys/fs/cgroup -maxdepth 6 -type d -name '*pod${uid//-/_}*' | head -1)/pids.max" 2>/dev/null)
[ "$pids_max" = 2048 ] && pass "limits: kubelet caps the sandbox pod at 2048 host PIDs" || bad "limits: pod pids.max is ${pids_max:-unknown}, want 2048"
out=$(sh_in 'ulimit -u; ulimit -H -u')
[ "$(grep -E '^[0-9]+$' <<<"$out" | paste -sd' ' -)" = "256 256" ] && pass "limits: commands run with RLIMIT_NPROC 256 (soft and hard)" || bad "limits: ulimit -u: $out"

restarts() { kubectl -n "$NS" get pod "$pod" -o jsonpath='{range .status.containerStatuses[*]}{.restartCount}{" "}{end}'; }
before=$(restarts)
out=$(call bash '{"command":"bomb() { bomb | bomb & }; bomb; sleep 10","timeout_secs":20}')
# A dead sandbox takes a few seconds to show up in the restart count: wait before reading it.
for _ in $(seq 10); do after=$(restarts); [ "$after" != "$before" ] && break; sleep 1; done
if grep -q "allows 256 processes" <<<"$out" && [ "$before" = "$after" ]; then
  pass "limits: a fork bomb hits the process limit and the sandbox survives (restarts $after)"
else bad "limits: fork bomb: restarts $before -> $after; $(tail -c 200 <<<"$out")"; fi
grep -q alive <<<"$(sh_in 'echo alive')" && pass "limits: the sandbox answers the next call" || bad "limits: sandbox unresponsive after the fork bomb"

escapee=$(sh_in 'setsid sleep 300 </dev/null >/dev/null 2>&1 & echo pid=$!' | grep -o 'pid=[0-9]*' | cut -d= -f2)
left=$(sh_in "test -d /proc/$escapee && echo present || echo gone")
grep -q gone <<<"$left" && pass "limits: a setsid escapee (pid $escapee) is killed after its command" || bad "limits: escapee $escapee survived its command"

exit $fail
