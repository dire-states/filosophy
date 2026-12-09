//! Commit phase 1: the vanilla proofs for the interactive seed. Writes the
//! phase 1 output as JSON to `out_file`. A non-interactive PoRep has no seed
//! from the chain: it is left out, or must be the fixed `NI_SEED`.

use std::path::PathBuf;
use std::time::Instant;

use anyhow::Result;
use filecoin_proofs_api::seal::{seal_commit_phase1, SealPreCommitPhase2Output};
use filecoin_proofs_api::SectorId;
use fm::{is_non_interactive, prover_id, run, seal_proof, task_error, write_atomic, B32, NI_SEED};
use serde::{Deserialize, Serialize};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Req {
    seal_proof: i64,
    miner_id: u64,
    sector_number: u64,
    ticket: B32,
    seed: Option<B32>,
    comm_r: B32,
    comm_d: B32,
    cache_dir: PathBuf,
    sealed_path: PathBuf,
    out_file: PathBuf,
}

#[derive(Serialize)]
struct Resp {
    out_file: PathBuf,
    duration_ms: u128,
}

fn main() {
    run(|r: Req| -> Result<Resp> {
        let start = Instant::now();
        let proof = seal_proof(r.seal_proof)?;
        let seed = match (is_non_interactive(proof), r.seed) {
            (true, None) => NI_SEED,
            (true, Some(s)) if s.0 == NI_SEED => NI_SEED,
            (true, Some(_)) => {
                return Err(task_error(
                    "bad_request",
                    "a non-interactive PoRep takes no seed (leave it out, or pass 32 bytes of 0x01)",
                ))
            }
            (false, Some(s)) => s.0,
            (false, None) => return Err(task_error("bad_request", "missing field `seed`")),
        };
        let pc2 = SealPreCommitPhase2Output {
            registered_proof: proof,
            comm_r: r.comm_r.0,
            comm_d: r.comm_d.0,
        };
        let out = seal_commit_phase1(
            &r.cache_dir,
            &r.sealed_path,
            prover_id(r.miner_id),
            SectorId::from(r.sector_number),
            r.ticket.0,
            seed,
            pc2,
            &[],
        )?;
        write_atomic(&r.out_file, &serde_json::to_vec(&out)?)?;
        Ok(Resp {
            out_file: r.out_file,
            duration_ms: start.elapsed().as_millis(),
        })
    })
}
