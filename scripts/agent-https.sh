# Sourced by verify scripts: https to the agent loop through the Gateway (step 8f), verified
# against the in-cluster CA. Defines AGENT_URL, AGENT_CA and agent_curl.
AGENT_URL=${AGENT_URL:-https://agents.localhost:8443}
AGENT_CA=$(mktemp)
kubectl -n agent-control get configmap in-cluster-ca -o jsonpath='{.data.ca\.crt}' >"$AGENT_CA"
agent_curl() { curl --cacert "$AGENT_CA" --resolve agents.localhost:8443:127.0.0.1 "$@"; }
