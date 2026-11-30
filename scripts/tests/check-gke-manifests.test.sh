#!/usr/bin/env bash
# Checks the gke-test overlays against the shared cluster rules of faberline/aw,
# with no cluster. Runs in the test-k8s job of .github/workflows/ci.yml.
#
# Usage: scripts/tests/check-gke-manifests.test.sh <aw-checkout-dir>
#
# Positive: each overlay renders, passes the checker and has exactly one
#           storageClassName: dynamic-rwo.
# Negative: without that line the checker exits 1 and names the fault of commit
#           02f2666 (the paid run 46337212133 stopped on it).
set -euo pipefail

if [[ $# -ne 1 ]]; then
  echo "usage: $0 <aw-checkout-dir>" >&2
  exit 2
fi

aw_dir="$1"
root="$(cd "$(dirname "$0")/../.." && pwd)"
checker="$root/scripts/check-gke-manifests.sh"
fault="claim data uses storage class standard-rwo (the default)"
overlays=(k8s/overlays/gke-test k8s/overlays/gke-test-raft)

tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT

cd "$root"

for overlay in "${overlays[@]}"; do
  name="$(basename "$overlay")"
  rendered="$tmp/$name.yaml"
  fault_file="$tmp/$name.fault.yaml"

  # Positive: the rendered overlay passes the checker.
  kubectl kustomize "$overlay" > "$rendered"
  count="$(grep -c 'storageClassName: dynamic-rwo' "$rendered" || true)"
  if [[ "$count" != "1" ]]; then
    echo "$overlay: want 1 line storageClassName: dynamic-rwo, got $count" >&2
    exit 1
  fi
  if ! out="$("$checker" "$aw_dir" "$rendered")"; then
    echo "$overlay: checker reports problems:" >&2
    echo "$out" >&2
    exit 1
  fi
  if [[ -n "$out" ]]; then
    echo "$overlay: checker printed output with exit 0: $out" >&2
    exit 1
  fi

  # Negative: the same manifests without the fix must fail with the known fault.
  grep -v 'storageClassName: dynamic-rwo' "$rendered" > "$fault_file" || true
  set +e
  out="$("$checker" "$aw_dir" "$fault_file")"
  code=$?
  set -e
  if [[ "$code" -ne 1 ]]; then
    echo "$overlay: negative test: want exit 1 without the fix, got $code" >&2
    exit 1
  fi
  if ! grep -qF "$fault" <<<"$out"; then
    echo "$overlay: negative test: output does not name the fault: $out" >&2
    exit 1
  fi
  echo "$overlay: ok"
done

echo "check-gke-manifests: all checks passed"
