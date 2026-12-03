#!/bin/bash
# Shows that an agent built before the gossip TLS changes and an agent built
# after them gossip with each other. Three agents run on this machine:
#
#   old        the older binary, in plaintext
#   permissive the newer binary, with GOSSIP__TLS__MODE=permissive
#   plaintext  the newer binary, in plaintext
#
# The old agent bootstraps from the permissive one, and the new plaintext
# agent bootstraps from the old one. Each agent inserts a row, and the script
# passes when every agent has every row within 30 seconds.
#
#   git worktree add ../old <commit before the change>
#   (cd ../old && cargo build --release -p corrosion)
#   cargo build --release -p corrosion
#   liken/interop.sh ../old/target/release/corrosion target/release/corrosion
#
# It needs openssl, which makes a P-384 CA and a credential with the store's
# URI SAN, as library-operator's signer does.
set -euo pipefail

old_bin=$(realpath "$1")
new_bin=$(realpath "$2")
dir=$(mktemp -d)
pids=()
cleanup() {
  for pid in "${pids[@]}"; do kill "$pid" 2>/dev/null || true; done
  wait 2>/dev/null || true
  rm -rf "$dir"
}
trap cleanup EXIT

san=spiffe://library.liken.sh/ns/default/store/catalog
mkdir -p "$dir/credentials" "$dir/trust" "$dir/schema"
openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:P-384 -nodes -days 1 \
  -subj /CN=interop-ca -keyout "$dir/ca.key" -out "$dir/trust/ca.pem" 2>/dev/null
openssl req -newkey ec -pkeyopt ec_paramgen_curve:P-384 -nodes -subj / \
  -keyout "$dir/leaf.key" -out "$dir/leaf.csr" 2>/dev/null
printf 'subjectAltName=URI:%s\nextendedKeyUsage=serverAuth,clientAuth\n' "$san" > "$dir/leaf.ext"
openssl x509 -req -in "$dir/leaf.csr" -CA "$dir/trust/ca.pem" -CAkey "$dir/ca.key" \
  -days 1 -extfile "$dir/leaf.ext" -out "$dir/leaf.pem" 2>/dev/null
cat "$dir/leaf.key" "$dir/leaf.pem" > "$dir/credentials/credentials.pem"

echo 'CREATE TABLE tests (id INTEGER NOT NULL PRIMARY KEY, text TEXT NOT NULL DEFAULT "");' \
  > "$dir/schema/tests.sql"

# Starts an agent: start <name> <binary> <gossip port> <bootstrap port or "">,
# with any GOSSIP__ variables in the environment of the call.
start() {
  local name=$1 bin=$2 port=$3 bootstrap=$4
  local bootstrap_list="[]"
  [ -n "$bootstrap" ] && bootstrap_list="[\"127.0.0.1:$bootstrap\"]"
  mkdir -p "$dir/$name"
  cat > "$dir/$name/config.toml" <<CFG
[db]
path = "$dir/$name/corrosion.db"
schema_paths = ["$dir/schema"]
[gossip]
addr = "127.0.0.1:$port"
bootstrap = $bootstrap_list
plaintext = true
[api]
addr = "127.0.0.1:$((port + 1))"
[admin]
path = "$dir/$name/admin.sock"
CFG
  "$bin" -c "$dir/$name/config.toml" agent > "$dir/$name/log" 2>&1 &
  pids+=($!)
}

# Waits until the agent's API answers.
ready() {
  local bin=$1 port=$2
  for _ in $(seq 100); do
    "$bin" --api-addr "127.0.0.1:$((port + 1))" query "SELECT 1" > /dev/null 2>&1 && return
    sleep 0.1
  done
  echo "the agent on $port did not start" >&2
  exit 1
}

GOSSIP__PLAINTEXT=false \
GOSSIP__TLS__MODE=permissive \
GOSSIP__TLS__CERT_FILE="$dir/credentials/credentials.pem" \
GOSSIP__TLS__KEY_FILE="$dir/credentials/credentials.pem" \
GOSSIP__TLS__CA_FILE="$dir/trust/ca.pem" \
GOSSIP__TLS__PEER_URI_SAN="$san" \
  start permissive "$new_bin" 19870 ""
ready "$new_bin" 19870
start old "$old_bin" 19880 19870
ready "$old_bin" 19880
start plaintext "$new_bin" 19890 19880
ready "$new_bin" 19890

"$new_bin" --api-addr 127.0.0.1:19871 exec "INSERT INTO tests (id, text) VALUES (1, 'permissive')" > /dev/null
"$old_bin" --api-addr 127.0.0.1:19881 exec "INSERT INTO tests (id, text) VALUES (2, 'old')" > /dev/null
"$new_bin" --api-addr 127.0.0.1:19891 exec "INSERT INTO tests (id, text) VALUES (3, 'plaintext')" > /dev/null

# An agent publishes no event when gossip applies a row, so the script asks
# each agent for its count of rows every half second.
for port in 19871 19881 19891; do
  for _ in $(seq 60); do
    count=$("$new_bin" --api-addr "127.0.0.1:$port" query "SELECT count(*) FROM tests" 2>/dev/null || true)
    [ "$count" = 3 ] && break
    sleep 0.5
  done
  if [ "$count" != 3 ]; then
    echo "the agent with API port $port has $count of 3 rows" >&2
    exit 1
  fi
  echo "the agent with API port $port has every row"
done
echo "old and new agents gossip in plaintext and permissive mode"
