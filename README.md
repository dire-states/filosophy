# filosophy

> **Experimental.** Built for a private test network. Not audited. It can lose funds and sectors, and nothing about its interfaces is stable. Do not use it on mainnet.

The proving work of a Filecoin storage provider as small, single-purpose binaries: one per sealing step, plus Window PoSt, Winning PoSt and a sector check. Each is a thin wrapper over `filecoin-proofs-api =19.1.0` (the version filecoin-ffi fe1f0a9 / Lotus 7b87bd61d links), built for the CPU by default and for a GPU on request, with no chain access and no state of its own.

They are run by the [filharmony](../filharmony) miner, which owns the chain side (tickets, seeds, messages, deadlines). Because they need nothing but files and the request, they can also run on a separate sealing machine.

```
src/lib.rs         shared plumbing: request/response envelope, proof-type mapping, prover id, file helpers
src/bin/fm-*.rs    one binary per step
tests/pipeline.rs  a whole 2 KiB CC sector through every binary, then upgraded with data; and an NI-PoRep one
parameters.json    Groth16 param digests (as Lotus ships them), plus the SnarkPack SRS
scripts/           fetch-params.sh, bench-seal.sh
bin/               the fm-* binaries as `make` installs them (git-ignored); the miner runs them from here
run/               git-ignored: bench output, and run/params for tests
```

## The binaries

| Binary | Does | Main inputs | Output |
|---|---|---|---|
| `fm-ap` | CC data: zero-filled unsealed file, empty sealed file, cache dir | seal_proof, paths | comm_d |
| `fm-pc1` | PreCommit 1 (SDR labelling); run again after a stop, it keeps the complete layers and rebuilds the data tree (tree-d) | seal_proof, miner_id, sector_number, ticket, paths, out_file | PC1 output written to out_file |
| `fm-pc2` | PreCommit 2 (trees), writes the replica | PC1 output, paths | comm_r, comm_d |
| `fm-c1` | Commit 1: vanilla proofs for the interactive seed (NI-PoRep: no seed) | + seed, comm_r, comm_d, out_file | C1 output written to out_file |
| `fm-c2` | Commit 2: the SNARK, checked with verify_seal (NI-PoRep: the SnarkPack aggregate) | C1 output | proof (base64), verified |
| `fm-finalize` | drops layers, keeps p_aux, t_aux, tree-r-last; deletes listed files | cache_dir, delete_files | freed_bytes |
| `fm-piece` | Snap Deals: pads one file as a piece into a staged sector file (written whole, or not at all) | seal_proof, source_path, staged_path | pieces (commitment, padded_size), comm_d |
| `fm-snap-encode` | Snap Deals: encodes staged data into a sealed CC sector (the sector key), as a new replica | seal_proof, sector key paths, staged_path, update paths, pieces | comm_r_new, comm_d_new |
| `fm-snap-prove` | Snap Deals: the update proof, checked with verify_empty_sector_update_proof | seal_proof, comm_r_old, comm_r_new, comm_d_new, paths | proof (base64), verified |
| `fm-wpost` | Window PoSt, verified | post_proof, miner_id, randomness, sectors | proofs; or error kind `faulty_sectors` with their numbers |
| `fm-winpost` | Winning PoSt, verified | post_proof, miner_id, randomness, sectors | proofs |
| `fm-check` | per-sector provability check (vanilla proof, no SNARK) | post_proof, miner_id, sectors | ok per sector, with the error of a sector that isn't |

The exact request fields are the `Req` struct at the top of each `src/bin/fm-*.rs`.

## Contract

This is the interface the miner (or any caller) relies on.

- **One request on stdin, one JSON object on stdout.** The request is a JSON object with the envelope version: `{"v":1, ...}`. A field the binary doesn't know is refused (`bad_request`), in the request and in each of its `sectors`, so a misspelt field is never silently ignored.
- **Success:** `{"ok":true, "gpu":"none", ...result}` and exit 0; `gpu` is the backend the binary was built with (`none`, `cuda` or `opencl`), not proof that the device was used (see GPU below). **Refusal or failure:** `{"ok":false,"error":{"kind","message"}}` and exit 1. Any other exit status, or no JSON, is a crash. Logs go to stderr only.
- **Error kinds:** `kind` is the machine-readable part, `message` is for people.

  | Kind | Meaning |
  |---|---|
  | `bad_request` | The request is refused before any work: not valid JSON, wrong envelope version, a missing, unknown or malformed field, an unsupported proof type, a sector listed twice, an output path that is also an input. Sending it again won't help. |
  | `too_large` | `fm-piece`: the file doesn't fit into the sector. |
  | `faulty_sectors` | `fm-wpost`, `fm-winpost`: some sectors can't be read or proven. The error carries their numbers in `sectors`; the caller can leave them out and try again. |
  | `invalid_proof` | The proof was generated, but its own verification rejected it (`fm-c2`, `fm-snap-prove`, `fm-wpost`, `fm-winpost`). It is not returned. |
  | `failed` | Everything else: I/O errors, missing files or params, errors from the proofs library. |

  `fm-check` reports a sector it can't prove in its result (`"ok":false` and an `error` text for that sector) and still succeeds.
- **Encodings:** proof types are the chain's numbers: `abi.RegisteredSealProof` 5..=9 (V1_1: 2 KiB, 8 MiB, 512 MiB, 32 GiB, 64 GiB) and 15..=19 (NI-PoRep, the same sizes); `abi.RegisteredPoStProof` 0..=4 (Winning) and 10..=14 (Window V1_1), the same sizes in the same order. Commitments, tickets, seeds and randomness are 32-byte hex; proofs are standard base64.
- **NI-PoRep (15..=19):** the steps are the same, without a seed from the chain: `fm-c1` takes none (or the fixed 32 bytes of `0x01` the miner actor verifies with) and refuses any other. `fm-c2` returns the SnarkPack V2 aggregate of the sector's partition proofs (13 below 32 GiB, 126 from there), which is the `AggregateProof` of a one-sector `ProveCommitSectorsNI`. It needs `v28-fil-inner-product-v1.srs` in the parameter cache. PoSt on such a sector is unchanged.
- **Window PoSt numbering:** the chain's Window PoSt V1_1 (10..=14) is V1_2 in proofs-api, the same translation filecoin-ffi makes (`post_proof` in `src/lib.rs`).
- **PoSt sectors:** a sector number may appear only once in the `sectors` of `fm-wpost` and `fm-winpost`.
- **Prover id:** the uvarint encoding of the miner's actor id, zero-padded to 32 bytes (ffi's `toProverID`). PoSt randomness gets `r[31] &= 0x3f` before use.
- **Proof checks:** C2, Window PoSt and Winning PoSt verify their own proof before returning it.
- **Paths:** a binary refuses a request in which a file it writes is one it reads (the same path once symlinks are resolved, or a hard link to it): `fm-ap` with one path for the unsealed and the sealed file, `fm-piece` with the source as the staged file, `fm-snap-encode` with the sector key or the staged file as `update_path`, or with any of its inputs in `update_cache_dir`, which it empties first. Files written in one piece (`out_file`, the staged file) go through a temp file `.<name>.tmp` next to them and a rename.
- **Environment:** `FIL_PROOFS_PARAMETER_CACHE` (params; the proofs library's default is `/var/tmp/filecoin-proof-parameters`) and `FIL_PROOFS_PARENT_CACHE` (the SDR parent cache, which `fm-pc1` creates when it is missing: 56 GiB for a 32 GiB sector; the default is `/var/tmp/filecoin-parents`) are read from the environment. The scripts and tests here default to `run/params` and `run/parents` instead.
- **Snap Deals:** a finalized CC sector (sealed file, `p_aux`, `t_aux`, tree-r-last) is enough as the sector key. `fm-piece` stores one file per sector as a single piece at offset 0, rounded up to a power of two; the rest of the sector is zero pieces, which `fm-snap-encode` adds itself and the chain implies. After the upgrade, PoSt takes the update replica and its cache as `sealed_path` and `cache_dir`, with the new CommR; `fm-finalize` on the update cache drops its data tree.

Not supported yet: synthetic PoRep proof types, aggregating several sectors into one proof, Snap Deals on NI-PoRep sectors, several pieces per sector, decoding data back out of a replica.

## Build and test

Needed:

- Linux, and Rust through `rustup`: the toolchain is pinned in `rust-toolchain.toml`.
- For the build: a C compiler, `pkg-config` and the hwloc 2 library with its headers (`libhwloc-dev` on Debian and Ubuntu).
- For the scripts: `bash`, `jq`, `curl` and `b2sum` (`fetch-params.sh`); `jq`, `python3` and the binaries in `bin/` (`bench-seal.sh`).
- For a GPU build: the CUDA toolkit with `nvcc` (`nvidia-cuda-toolkit` on Debian and Ubuntu), fitting the installed NVIDIA driver.
- For `make test`: the 2 KiB params and the SnarkPack SRS in `$FIL_PROOFS_PARAMETER_CACHE` (default `run/params`), which `scripts/fetch-params.sh 2048` fetches (about 2 GB). `make test-unit` needs no params.

```sh
make            # cargo build --release, then copies the fm-* binaries into bin/
make FEATURES=cuda   # the same as a GPU build (FEATURES=opencl for OpenCL); also for make test
make params     # 2 KiB and 512 MiB params (PoRep, PoSt, Snap Deals; about 26 GB, 22 GB of it the 512 MiB Snap Deals params) into $FIL_PROOFS_PARAMETER_CACHE (default run/params)
make params SIZES="2048 34359738368"   # other sector sizes, in bytes: here 2 KiB and 32 GiB (about 110 GB)
make test       # cargo test --release: the unit tests, and tests/pipeline.rs with a 2 KiB sector through every binary
make test-unit  # cargo test --release --lib: the unit tests only, no params
scripts/bench-seal.sh [seal_proof]   # offline seal with timings and peak RSS, using the binaries in bin/
scripts/check-host.sh [dir] [size]   # can this machine seal a sector of that size (default 32GiB) in dir? Read-only
```

`make` is the deploy step: a miner that has `bin/` as its `bin_dir` runs a new binary with its next job, so don't run it while a PoSt is being computed. `make test` and `make test-unit` build in `target/` and leave `bin/` alone.

`bench-seal.sh` takes the seal proof types 5 (2 KiB), 7 (512 MiB, the default) and 8 (32 GiB), and 15, 17 and 18, the same sizes as NI-PoRep. It writes to `run/bench/<seal_proof>` (`BENCH_DIR` moves that; a 32 GiB sector needs about 600 GB there), takes the binaries from `bin/` (`BIN_DIR`), and keeps its parent cache in `run/parents` unless `FIL_PROOFS_PARENT_CACHE` is set. GPU settings come from the environment and are written into its report, and a step that ran without the GPU in a GPU build is marked `^ GPU not used`.

## GPU

`make FEATURES=cuda` builds the binaries with the proofs library's CUDA backend. What can then run on the GPU: the trees of PC2 (`fm-pc2`), the SNARKs (`fm-c2`, `fm-snap-prove`) and both PoSts (`fm-wpost`, `fm-winpost`). PC1 is CPU work.

- **The library falls back to the CPU without failing.** If it can't use the card (no kernel built for it, out of GPU memory, held by another process), it logs a warning and carries on; the proof is valid, only slow. Run with `RUST_LOG=warn` or `info` to see `falling back to CPU`, `Cannot instantiate GPU …` or `no GPU found` on stderr. The `gpu` field of a reply only names the build.
- **Kernels are built for compute capability 7.5, 8.0 and 8.6** (RTX 20- and 30-series; newer cards run the 8.6 code). An older card gets "no kernel image is available for execution on the device" and falls back. To build for it, name its architecture before the build, from a clean `target/`: for a Pascal card (6.1) `EC_GPU_CUDA_NVCC_ARGS="--optimize=6 --threads=0 --fatbin --gpu-architecture=sm_61 --generate-code=arch=compute_61,code=sm_61"`. `scripts/check-host.sh` prints the card's capability.
- **Settings**, all read from the environment by the library:

  | Variable | Effect |
  |---|---|
  | `CUDA_VISIBLE_DEVICES` | which card(s) to use, by index |
  | `FIL_PROOFS_USE_GPU_COLUMN_BUILDER=1`, `FIL_PROOFS_USE_GPU_TREE_BUILDER=1` | PC2 builds tree-c and tree-r-last on the GPU. Off by default; worth it for 32 GiB and larger |
  | `FIL_PROOFS_MAX_GPU_COLUMN_BATCH_SIZE`, `FIL_PROOFS_MAX_GPU_TREE_BATCH_SIZE` | lower them if PC2 runs out of GPU memory |
  | `FIL_PROOFS_USE_MULTICORE_SDR=1` | PC1 on several cores sharing a cache (the build has `multicore-sdr`). Off by default, and then PC1 is single-threaded: set it on every sealing host (32 GiB: about 3 hours instead of 7-9) |
  | `BELLMAN_NO_GPU=1` | SNARKs and PoSt on the CPU although it is a GPU build |
  | `TMPDIR` | where the library keeps its GPU lock files (`bellman.gpu.lock`, `bellman.priority.lock`) |

- **Sharing one card.** The library locks the GPU per proof through those files. Both PoSts run with priority: when one starts, a SNARK of a sealing step lets go of the GPU and finishes on the CPU. That works between processes only if they use the same temp directory.

## Measured

One 512 MiB sector on a 16-thread Ryzen 5800X, time / peak memory:

| Step | CPU build | CUDA build, Quadro P2200 (5 GB, capability 6.1) |
|---|---|---|
| PC1 | 113 s / 1.3 GiB | 100 s (CPU work) |
| PC2 | 45 s / 1.8 GiB | 33 s / 2.5 GiB, with the GPU tree builders |
| C2 | 28 s / 5.0 GiB | 108 s / 4.9 GiB |
| Window PoSt | 1 s | 5 s |
| Winning PoSt | 3 s | 16 s |

So on a small, old card and small sectors the GPU loses: each binary is a new process that sets the card up and loads its kernels before it proves anything, and the proofs themselves are small. The GPU is for 32 GiB and larger sectors on a current card; nothing here has measured that yet. Whatever the card, time `fm-winpost` on it: a winning proof has to be done within its 30-second epoch, start-up included.

## Sizes

For one 32 GiB sector: about 600 GB of disk while it seals (11 layers of 32 GiB, the trees, the unsealed and the sealed copy), about 33 GB once finalized; 64 GB of RAM for the two layers PC1 works on, and the 56 GiB parent cache on top if it is to stay in memory, so 128 GB in practice; about 110 GB of proof params. A GPU of 10 GB or more for the tree builders and the SNARK.

