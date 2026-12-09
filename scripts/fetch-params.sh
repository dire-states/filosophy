#!/usr/bin/env bash
# Fetch the Groth16 parameters and verifying keys for the given sector sizes
# (bytes) into $FIL_PROOFS_PARAMETER_CACHE (default run/params), checking each
# file against the digest in parameters.json, as lotus fetch-params does.
# That covers PoRep, PoSt and the Snap Deals (empty-sector-update) params, and
# always the SnarkPack SRS (sector size 0) that NI-PoRep proofs are aggregated
# with.
#
#   scripts/fetch-params.sh 2048 536870912
set -euo pipefail

root=$(cd "$(dirname "$0")/.." && pwd)
dest=${FIL_PROOFS_PARAMETER_CACHE:-$root/run/params}
gateway=${PARAMS_GATEWAY:-https://proofs.filecoin.io}
mkdir -p "$dest"

[ $# -gt 0 ] || { echo "usage: $0 <sector-size-bytes>..." >&2; exit 2; }
sizes=$(printf '%s\n' 0 "$@" | jq -R 'tonumber' | jq -s -c .)

jq -r --argjson sizes "$sizes" '
  to_entries[]
  | select(.value.sector_size as $s | $sizes | index($s))
  | "\(.key) \(.value.digest)"' "$root/parameters.json" |
while read -r name digest; do
  out=$dest/$name
  check() { [ "$(b2sum "$1" | cut -c1-32)" = "$digest" ]; }
  if [ -f "$out" ] && check "$out"; then
    echo "ok      $name"
    continue
  fi
  echo "fetch   $name"
  curl -fsSL --retry 5 -o "$out.part" "$gateway/$name"
  if ! check "$out.part"; then
    echo "digest mismatch for $name" >&2
    rm -f "$out.part"
    exit 1
  fi
  mv "$out.part" "$out"
done
