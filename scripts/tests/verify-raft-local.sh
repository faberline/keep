#!/usr/bin/env bash
# Free check of the raft acceptance, no cluster. Takes a keep binary built
# with `--features raft` and does two things:
#   A. single topology: one node with no raft env serves a PUT/GET, readyz is
#      200, and its log has no line "raft: per-shard hosts up".
#   B. raft topology: three local nodes, then every step of
#      k8s/gke-test-job-raft/verify-raft.sh runs unchanged. `kubectl` is a
#      shim (this file, `--kubectl` mode): "delete pod keep-N" stops node N and
#      starts it again; "get pod" succeeds; "wait ... pod/keep-N" polls /readyz.
#      This is the only step that is not the real cluster call.
# A binary built without `raft` fails fast: its log has no
# "raft: per-shard hosts up" line (the line of serve.rs).
set -euo pipefail

line="raft: per-shard hosts up"
self="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)/$(basename "${BASH_SOURCE[0]}")"
root="$(cd "$(dirname "$self")/../.." && pwd)"

free_port() {
  python3 -c 'import socket; s = socket.socket(); s.bind(("127.0.0.1", 0)); print(s.getsockname()[1]); s.close()'
}

# start_node <index> <port> <log> [raft]: starts one keep process in the
# background and writes its pid to $HARNESS_WORK/pid.<index>.
start_node() {
  local i="$1" port="$2" log="$3" mode="${4:-single}"
  if [[ "$mode" == raft ]]; then
    env REPLICAS_PER_SHARD=3 VOTER_COUNT=3 SHARD_COUNT=1 KEEP_SHARD_COUNT=1 \
      KEEP_REPLICAS_PER_SHARD=3 KEEP_RAFT_MEMBERS_PER_SHARD=3 \
      KEEP_NODE_ID="$i" KEEP_NODE_COUNT=3 KEEP_PEERS="$(cat "$HARNESS_WORK/peers")" \
      KEEP_GRACE_SECS=1 \
      "$HARNESS_BIN" --host 127.0.0.1 --port "$port" --data-dir "$HARNESS_WORK/n$i" \
      >>"$log" 2>&1 &
  else
    env -u REPLICAS_PER_SHARD -u KEEP_REPLICAS_PER_SHARD KEEP_GRACE_SECS=1 \
      "$HARNESS_BIN" --host 127.0.0.1 --port "$port" --data-dir "$HARNESS_WORK/n$i" \
      >>"$log" 2>&1 &
  fi
  echo $! >"$HARNESS_WORK/pid.$i"
}

alive() {
  local pid="$1"
  [[ -d "/proc/$pid" ]] && ! grep -q '^State:.*Z' "/proc/$pid/status"
}

stop_node() {
  local i="$1" pid
  pid="$(cat "$HARNESS_WORK/pid.$i")"
  kill -TERM "$pid" 2>/dev/null || true
  for _ in $(seq 1 60); do
    alive "$pid" || return 0
    sleep 0.5
  done
  kill -KILL "$pid" 2>/dev/null || true
}

readyz_ok() {
  [[ "$(curl --max-time 5 -s -o /dev/null -w '%{http_code}' "http://127.0.0.1:$1/readyz" || true)" == 200 ]]
}

wait_for() {
  local limit="$1" what="$2"
  shift 2
  local deadline=$((SECONDS + limit))
  until "$@"; do
    if ((SECONDS >= deadline)); then
      echo "verify-raft-local: $what did not hold in ${limit}s" >&2
      return 1
    fi
    sleep 1
  done
}

log_has_line() {
  grep -q "$line" "$1" 2>/dev/null
}

# --- kubectl shim mode: called as `<self> --kubectl <kubectl args>` ---------
if [[ "${1:-}" == "--kubectl" ]]; then
  shift
  # drop "-n <namespace>"
  if [[ "${1:-}" == "-n" ]]; then shift 2; fi
  verb="${1:-}"
  case "$verb" in
    delete) # delete pod keep-N ...: the pod stays down, as in a cluster
      stop_node "${3#keep-}"
      ;;
    get) # get pod keep-N: the pod is created again once the test asks for it
      i="${3#keep-}"
      if ! alive "$(cat "$HARNESS_WORK/pid.$i")"; then
        port="$(sed -n "$((i + 1))p" "$HARNESS_WORK/ports")"
        start_node "$i" "$port" "$HARNESS_WORK/n$i.log" raft
      fi
      ;;
    wait) # wait --for=condition=Ready pod/keep-N --timeout=...
      pod="${3#pod/}"
      i="${pod#keep-}"
      port="$(sed -n "$((i + 1))p" "$HARNESS_WORK/ports")"
      wait_for 120 "$pod Ready" readyz_ok "$port"
      ;;
    *)
      echo "verify-raft-local: kubectl shim: unsupported: $*" >&2
      exit 2
      ;;
  esac
  exit 0
fi

# --- main -------------------------------------------------------------------
if [[ $# -ne 1 ]]; then
  echo "usage: $0 <keep binary built with --features raft>" >&2
  exit 2
fi
export HARNESS_BIN
HARNESS_BIN="$(realpath "$1")"
[[ -x "$HARNESS_BIN" ]] || { echo "not executable: $HARNESS_BIN" >&2; exit 2; }
export HARNESS_WORK
HARNESS_WORK="$(mktemp -d)"

cleanup() {
  local f status=$?
  if ((status != 0)); then
    for f in "$HARNESS_WORK"/n*.log; do
      [[ -f "$f" ]] || continue
      echo "verify-raft-local: last lines of $(basename "$f"):" >&2
      sed 's/\x1b\[[0-9;]*m//g' "$f" | tail -n 20 >&2
    done
  fi
  for f in "$HARNESS_WORK"/pid.*; do
    [[ -f "$f" ]] && kill -KILL "$(cat "$f")" 2>/dev/null || true
  done
  rm -rf "$HARNESS_WORK"
}
trap cleanup EXIT

# A. single topology on the raft-built binary.
single_port="$(free_port)"
start_node single "$single_port" "$HARNESS_WORK/single.log" single
wait_for 60 "single node readyz" readyz_ok "$single_port"
put_status="$(curl --max-time 10 -s -o /dev/null -w '%{http_code}' -X PUT \
  -H 'content-type: application/json' --data '{"value":{"n":1}}' \
  "http://127.0.0.1:$single_port/kv/single-check")"
[[ "$put_status" == 200 ]] || { echo "single PUT gave $put_status" >&2; exit 1; }
get_status="$(curl --max-time 10 -s -o /dev/null -w '%{http_code}' \
  "http://127.0.0.1:$single_port/kv/single-check")"
[[ "$get_status" == 200 ]] || { echo "single GET gave $get_status" >&2; exit 1; }
if log_has_line "$HARNESS_WORK/single.log"; then
  echo "single topology log has the raft line: replica mode started without the raft env" >&2
  exit 1
fi
stop_node single
echo "verify-raft-local: A ok: the raft-built binary serves the single topology"

# B. raft topology: three nodes, then the real verify-raft.sh.
ports=()
for i in 0 1 2; do ports+=("$(free_port)"); done
printf '%s\n' "${ports[@]}" >"$HARNESS_WORK/ports"
peers=""
for p in "${ports[@]}"; do peers="${peers:+$peers,}http://127.0.0.1:$p"; done
echo "$peers" >"$HARNESS_WORK/peers"
for i in 0 1 2; do
  start_node "$i" "${ports[$i]}" "$HARNESS_WORK/n$i.log" raft
done
for i in 0 1 2; do
  if ! wait_for 60 "node $i log line '$line'" log_has_line "$HARNESS_WORK/n$i.log"; then
    echo "verify-raft-local: node $i never logged '$line'. The binary has no raft feature, or replica mode did not start." >&2
    tail -n 20 "$HARNESS_WORK/n$i.log" >&2
    exit 1
  fi
done

mkdir -p "$HARNESS_WORK/bin"
printf '#!/usr/bin/env bash\nexec "%s" --kubectl "$@"\n' "$self" >"$HARNESS_WORK/bin/kubectl"
chmod 0755 "$HARNESS_WORK/bin/kubectl"

PATH="$HARNESS_WORK/bin:$PATH" \
  NAMESPACE=local POD_NAME=local-run REPLICAS=3 \
  KEEP_LOCAL_PORTS="${ports[0]},${ports[1]},${ports[2]}" \
  bash "$root/k8s/gke-test-job-raft/verify-raft.sh"
echo "verify-raft-local: B ok: every step of verify-raft.sh passed on three local nodes"
