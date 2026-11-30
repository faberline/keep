#!/usr/bin/env bash
# Runs the pod and storage rules of faberline/aw on one rendered manifest file,
# with no cluster. The rules are check_pods in aw's scripts/gke-test/run.sh; this
# script loads that function from the aw checkout, so the rules are not copied.
#
# Usage: scripts/check-gke-manifests.sh <aw-checkout-dir> <rendered.yaml>
#
# Exit 0 and no output: no problem.
# Exit 1: one line per problem on stdout.
# Exit 2: wrong argument count (usage on stderr).
#
# Needs yq (mikefarah, v4), jq and the aw checkout at the pinned commit.
set -euo pipefail

if [[ $# -ne 2 ]]; then
  echo "usage: $0 <aw-checkout-dir> <rendered.yaml>" >&2
  exit 2
fi

aw_dir="$1"
rendered="$2"

# Inputs of check_pods (same names as in aw's run.sh).
REPO=keep
LABEL_POOL="faberline.dev/pool"
# Same list as aw's run.sh and infra/gke-test/main.tf.
HYPERDISK_ONLY_RE='^(n4|n4a|n4d|c4|c4a|c4d)-'
pools_json="$(yq -o=json -I=0 '.pools' "$aw_dir/infra/gke-test/pools.yaml" \
  | jq -c 'map({key: .pool, value: .}) | from_entries')"
export REPO LABEL_POOL HYPERDISK_ONLY_RE pools_json

# Load check_pods from aw's run.sh. The range ends at the first line that is
# only "}"; run.sh itself is not sourced, because it deploys to the cluster.
eval "$(sed -n '/^check_pods() {/,/^}/p' "$aw_dir/scripts/gke-test/run.sh")"

tmp="$(mktemp)"
trap 'rm -f "$tmp"' EXIT

# One JSON array of manifests, the same form that run.sh checks.
yq -o=json -I=0 '.' "$rendered" | jq -s 'map(select(. != null))' > "$tmp"

problems="$(check_pods "$tmp")"
if [[ -n "$problems" ]]; then
  printf '%s\n' "$problems"
  exit 1
fi
