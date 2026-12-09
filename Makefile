# `make` (all) builds the fm-* task binaries and copies them into bin/. That is
# the deploy step: the filharmony miner runs the binaries from bin/ (bin_dir in
# its daemons' configs) and picks up a new one with its next job. Nothing else
# here writes to bin/: `make test` builds and tests in target/ only.
#
#   make            build and copy into bin/
#   make test       cargo test --release, with the 2KiB pipeline (needs `make params`)
#   make test-unit  the unit tests only; no proof params needed
#   make params     fetch the 2KiB (tests) and 512MiB proof params into
#                   $FIL_PROOFS_PARAMETER_CACHE (default run/params)

TASKS := fm-ap fm-pc1 fm-pc2 fm-c1 fm-c2 fm-finalize fm-wpost fm-winpost fm-check \
	fm-piece fm-snap-encode fm-snap-prove

.PHONY: all test test-unit params clean

all:
	cargo build --release
	@mkdir -p bin
	cp $(addprefix target/release/,$(TASKS)) bin/

test:
	cargo test --release

test-unit:
	cargo test --release --lib

params:
	scripts/fetch-params.sh 2048 536870912

clean:
	rm -rf bin
	cargo clean
