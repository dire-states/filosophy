#!/usr/bin/env bash
# Says whether this machine can seal and prove sectors of a given size with
# the fm-* binaries. It only reads: nothing is installed, written or changed.
#
#   scripts/check-host.sh [data-dir] [sector-size]
#
# data-dir     where the sector files will go while sealing (default: .)
# sector-size  32GiB (default), 64GiB or 512MiB
#
# Each line ends in OK, SHORT (below what the size needs) or MISSING. The exit
# status is 1 if any line is SHORT or MISSING. The numbers are for one sector
# in flight, with the proof params and the parent cache on the same disk.
set -uo pipefail

dir=${1:-.}
size=${2:-32GiB}
case $size in
  512MiB) ram=8 scratch=8 caches=30 vram=4 ;;
  32GiB) ram=128 scratch=600 caches=170 vram=10 ;;
  64GiB) ram=256 scratch=1200 caches=290 vram=10 ;;
  *) echo "sector size must be 512MiB, 32GiB or 64GiB" >&2; exit 2 ;;
esac

bad=0
line() { # label value verdict
  printf '%-22s %-44s %s\n' "$1" "$2" "$3"
  [ "$3" = OK ] || [ "$3" = "" ] || bad=1
}
atleast() { [ "$1" -ge "$2" ] && echo OK || echo SHORT; }
have() { command -v "$1" >/dev/null 2>&1; }

echo "for one $size sector: RAM >= ${ram} GB, ${scratch} GB for the sector + ${caches} GB for params and parent cache, GPU >= ${vram} GB"
echo

line "cpu" "$(grep -m1 'model name' /proc/cpuinfo | cut -d: -f2 | sed 's/^ //')" ""
line "threads" "$(nproc)" "$(atleast "$(nproc)" 8)"
if grep -qw sha_ni /proc/cpuinfo; then line "sha extensions" "yes" OK; else line "sha extensions" "no: PC1 will be several times slower" SHORT; fi

mem=$(awk '/MemTotal/ {printf "%d", $2/1024/1024 + 0.5}' /proc/meminfo)
line "ram" "${mem} GB" "$(atleast "$mem" "$ram")"

if [ -d "$dir" ]; then
  free=$(df -BG --output=avail "$dir" | tail -1 | tr -dc 0-9)
  line "free in $dir" "${free} GB (needs $((scratch + caches)) with the caches)" "$(atleast "$free" $((scratch + caches)))"
  dev=$(df --output=source "$dir" | tail -1)
  rota=$(lsblk -no ROTA "$dev" 2>/dev/null | head -1 | tr -d ' ')
  [ "$rota" = 1 ] && line "disk" "$dev is a spinning disk: sealing wants NVMe" SHORT
else
  line "data dir" "$dir does not exist" MISSING
fi

if have nvidia-smi && gpus=$(nvidia-smi --query-gpu=name,memory.total,driver_version,compute_cap --format=csv,noheader,nounits 2>/dev/null) && [ -n "$gpus" ]; then
  while IFS=, read -r name vmem driver cap; do
    vgb=$(( (${vmem// /} + 512) / 1024 ))
    line "gpu" "$(echo "$name" | sed 's/^ //'), ${vgb} GB, driver$driver" "$(atleast "$vgb" "$vram")"
    # The CUDA kernels are built for compute capability 7.5, 8.0 and 8.6 by
    # default; a newer card runs those, an older one needs its own build.
    cap=${cap// /}
    if [ "${cap%%.*}${cap##*.}" -ge 75 ] 2>/dev/null; then
      line "gpu compute capability" "$cap" OK
    else
      line "gpu compute capability" "$cap: below 7.5, set EC_GPU_CUDA_NVCC_ARGS for the build (README)" SHORT
    fi
  done <<<"$gpus"
  if have nvcc; then
    line "cuda toolkit (nvcc)" "$(nvcc --version | sed -n 's/.*release \([0-9.]*\).*/\1/p')" OK
  else
    line "cuda toolkit (nvcc)" "not found: needed to build with FEATURES=cuda" MISSING
  fi
else
  line "gpu" "no NVIDIA GPU found (nvidia-smi): CPU proving only" MISSING
fi

if have go; then line "go" "$(go version | awk '{print $3}')" OK; else line "go" "not found (filharmony needs 1.27.3+)" MISSING; fi
if have cargo && have rustup; then line "rust" "$(rustup --version 2>/dev/null | awk '{print $1, $2}')" OK; else line "rust" "rustup/cargo not found" MISSING; fi
if pkg-config --exists hwloc 2>/dev/null; then line "hwloc" "$(pkg-config --modversion hwloc)" OK; else line "hwloc" "libhwloc-dev (or pkg-config) not found" MISSING; fi
for t in cc pkg-config jq curl b2sum python3 git make openssl; do
  have "$t" || line "$t" "not found" MISSING
done

echo
if [ $bad = 0 ]; then echo "all OK"; else echo "something is SHORT or MISSING: see above"; fi
exit $bad
