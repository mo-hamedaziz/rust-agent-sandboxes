# ADR-0011: Expose Ollama to the cluster through the Colima gateway, guarded by Cilium

- Status: Accepted; extended by [ADR-0038](0038-linux-and-published-images.md) (the host address is a setting; Linux hosts)
- Date: 2026-11-27

## Context

[ADR-0008](0008-free-local-model.md) runs Ollama on the macOS host so the model gets the host GPU. Ollama has no authentication: whoever reaches its port can use the model. Only the agent loop in `agent-control` should reach it, and it must never be on the LAN.

Step 2 found that Kind pods can already reach the host's loopback through Colima's user-mode gateway `192.168.5.2` (`host.lima.internal`). Ollama therefore does not need to listen on a network interface. The same path, though, also exposes every other loopback service on the host to every pod.

## Decision

- **Ollama listens on `127.0.0.1:11434` only** (its default). `task model:check` fails if it listens on anything else.
- **The cluster gets a stable name for it:** Service `ollama` in `agent-control` with no selector, plus a hand-written EndpointSlice pointing at `192.168.5.2:11434`.
- **Clients use the full name** `ollama.agent-control.svc.cluster.local:11434`. Ollama's DNS-rebinding protection rejects `Host: *.svc` with 403 and accepts names ending in `.local`. The protection stays on.
- **`agent-control` is default-deny** (`CiliumNetworkPolicy agent-control-egress`). Its only egress is to `192.168.5.2/32` on TCP 11434, plus DNS. The rule names the backend IP because Cilium translates the Service before evaluating policy.
- **Cluster-wide loopback guard:** `CiliumClusterwideNetworkPolicy deny-host-loopback` denies egress to `192.168.5.2/32` for every pod outside `agent-control`. It is an `egressDeny`, so it overrides any allow, and it does not enable default deny anywhere else.
- `task model:probe` proves all of this from inside the cluster, including a control check that other egress still works.

## Consequences

- Ollama is never on the LAN, and no port-forwarding process has to run on the host.
- Only `agent-control` can reach the host's loopback. That includes sandboxes, the dispatcher, Flux and system pods, which are all denied.
- Inside `agent-control`, the policy allows only port 11434. Other loopback services stay unreachable even from there.
- The design depends on Colima's gateway address. A different VM driver or a Colima change would require updating the EndpointSlice and both policies (one IP in three files).
- Host-network pods and the nodes themselves are not covered by pod policies. They can still reach the gateway. They run only trusted platform components.

## Alternatives considered

- **Ollama on `0.0.0.0`:** reachable from the LAN without authentication. Rejected.
- **Ollama on the Colima bridge interface only:** the interface is created by the VM and can disappear or change on restart, and Ollama would need restarting after the VM. More moving parts than the gateway.
- **`kubectl port-forward` or `socat` on the host:** an extra long-running process, and port-forward runs the wrong way for this traffic (cluster → host).
- **`ExternalName` Service pointing at `host.lima.internal`:** pods resolve it through CoreDNS, but the policy would still need the IP, and the Host header would carry `host.lima.internal`, which hides the logical name. No gain over the EndpointSlice.
- **Widen Ollama's allowed hosts so `.svc` works:** loosens a security check to save typing a longer name. Rejected.

## Note (2026-11-27, same step)

Implementation detail found after acceptance; the decision is unchanged. The guard must leave **port 53** on `192.168.5.2` open: kind points every node's resolver at that address and redirects port 53 to Docker's embedded DNS inside the node, so CoreDNS forwards external lookups there. Denying the whole IP broke cluster DNS for external names. The guard denies ports 1–52 and 54–65535. See [step 2](../steps/02-model.md#the-loopback-guard-broke-cluster-dns).

## Note (2026-11-27, step 5)

Implementation detail found later; the decision is unchanged. "`agent-control` is default-deny" held for egress only: `enableDefaultDeny.ingress: true` on `agent-control-egress` had no effect, because that policy has no ingress rules. Step 5 added a namespace `NetworkPolicy default-deny` (Ingress and Egress) when its check showed a pod in `default` reaching the agent loop. See [step 5](../steps/05-agent-loop.md#problems-hit).
