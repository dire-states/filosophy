//! PreCommit phase 1 (SDR labelling). Writes the phase 1 output as JSON to
//! `out_file`, the same serialization filecoin-ffi hands to phase 2.

use std::path::PathBuf;
use std::time::Instant;

use anyhow::Result;
use filecoin_proofs_api::seal::seal_pre_commit_phase1;
use filecoin_proofs_api::SectorId;
use fm::{prover_id, run, seal_proof, write_atomic, B32};
use serde::{Deserialize, Serialize};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Req {
    seal_proof: i64,
    miner_id: u64,
    sector_number: u64,
    ticket: B32,
    cache_dir: PathBuf,
    unsealed_path: PathBuf,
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
        let out = seal_pre_commit_phase1(
            seal_proof(r.seal_proof)?,
            &r.cache_dir,
            &r.unsealed_path,
            &r.sealed_path,
            prover_id(r.miner_id),
            SectorId::from(r.sector_number),
            r.ticket.0,
            &[], // CC: no pieces
        )?;
        write_atomic(&r.out_file, &serde_json::to_vec(&out)?)?;
        Ok(Resp {
            out_file: r.out_file,
            duration_ms: start.elapsed().as_millis(),
        })
    })
}
