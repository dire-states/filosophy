#!/usr/bin/env bash
# Seals one CC sector offline with the fm-* binaries and records wall time and
# peak RSS per step. Nothing touches the chain: ticket and seed are fixed.
#
#   scripts/bench-seal.sh [seal_proof]   # default 7 (512MiB); 5 is 2KiB
#
# 15, 17 and 18 are the NI-PoRep types of the same sizes: no seed goes in.
set -euo pipefail

root=$(cd "$(dirname "$0")/.." && pwd)
proof=${1:-7}
seedarg=1
case $proof in
  5) window=10 winning=0 ;;
  7) window=12 winning=2 ;;
  8) window=13 winning=3 ;;
  15) window=10 winning=0 seedarg= ;;
  17) window=12 winning=2 seedarg= ;;
  18) window=13 winning=3 seedarg= ;;
  *) echo "unsupported seal proof $proof" >&2; exit 2 ;;
esac
bin=$root/bin
export FIL_PROOFS_PARAMETER_CACHE=${FIL_PROOFS_PARAMETER_CACHE:-$root/run/params}
export FIL_PROOFS_PARENT_CACHE=${FIL_PROOFS_PARENT_CACHE:-$root/run/parents}
export RUST_LOG=${RUST_LOG:-info}
d=$root/run/bench/$proof
rm -rf "$d" && mkdir -p "$d"
miner=1001 sector=1
ticket=$(printf '11%.0s' {1..32}) seed=$(printf '22%.0s' {1..32}) rand=$(printf '33%.0s' {1..32})

step() { # name request-json -> response on stdout, timing line to report
  local name=$1 req=$2
  # wall seconds and peak RSS (KiB) of the child, written to $name.time
  python3 -c '
import resource, subprocess, sys, time
t = time.monotonic()
rc = subprocess.call(sys.argv[2:], stdin=sys.stdin, stdout=sys.stdout, stderr=sys.stderr)
open(sys.argv[1], "w").write("%.1f %d\n" % (time.monotonic() - t, resource.getrusage(resource.RUSAGE_CHILDREN).ru_maxrss))
sys.exit(rc)' "$d/$name.time" "$bin/$name" <<<"$req" >"$d/$name.out" 2>"$d/$name.log" || {
    echo "$name failed:" >&2; cat "$d/$name.out" >&2; tail -20 "$d/$name.log" >&2; exit 1; }
  read -r secs kb <"$d/$name.time"
  printf '%-12s %8.1f s %8.1f GiB\n' "$name" "$secs" "$(awk -v k="$kb" 'BEGIN{print k/1048576}')" | tee -a "$d/report.txt" >&2
  cat "$d/$name.out"
}

paths="\"cache_dir\":\"$d/cache\",\"sealed_path\":\"$d/sealed\""
step fm-ap "{\"v\":1,\"seal_proof\":$proof,$paths,\"unsealed_path\":\"$d/unsealed\"}" >/dev/null
step fm-pc1 "{\"v\":1,\"seal_proof\":$proof,\"miner_id\":$miner,\"sector_number\":$sector,\"ticket\":\"$ticket\",$paths,\"unsealed_path\":\"$d/unsealed\",\"out_file\":\"$d/pc1.json\"}" >/dev/null
pc2=$(step fm-pc2 "{\"v\":1,\"pc1_file\":\"$d/pc1.json\",$paths}" | tail -1)
commr=$(jq -r .comm_r <<<"$pc2") commd=$(jq -r .comm_d <<<"$pc2")
step fm-c1 "{\"v\":1,\"seal_proof\":$proof,\"miner_id\":$miner,\"sector_number\":$sector,\"ticket\":\"$ticket\",${seedarg:+\"seed\":\"$seed\",}\"comm_r\":\"$commr\",\"comm_d\":\"$commd\",$paths,\"out_file\":\"$d/c1.json\"}" >/dev/null
step fm-c2 "{\"v\":1,\"c1_file\":\"$d/c1.json\",\"miner_id\":$miner,\"sector_number\":$sector}" | tail -1 | jq -c '{verified}'
step fm-finalize "{\"v\":1,\"cache_dir\":\"$d/cache\",\"delete_files\":[\"$d/unsealed\",\"$d/pc1.json\",\"$d/c1.json\"]}" | tail -1 | jq -c .
sectors="[{\"sector_number\":$sector,\"comm_r\":\"$commr\",$paths}]"
step fm-wpost "{\"v\":1,\"post_proof\":$window,\"miner_id\":$miner,\"randomness\":\"$rand\",\"sectors\":$sectors}" >/dev/null
step fm-winpost "{\"v\":1,\"post_proof\":$winning,\"miner_id\":$miner,\"randomness\":\"$rand\",\"sectors\":$sectors}" >/dev/null
echo "disk after finalize: $(du -sh "$d" | cut -f1)" | tee -a "$d/report.txt"
