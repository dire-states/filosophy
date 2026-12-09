//! Commit phase 2: the SNARK. The proof is checked with verify_seal before it
//! is returned, so a prove-commit never carries a proof the chain would reject.

use std::path::PathBuf;
use std::time::Instant;

use anyhow::Result;
use filecoin_proofs_api::seal::{seal_commit_phase2, verify_seal, SealCommitPhase1Output};
use filecoin_proofs_api::SectorId;
use fm::{prover_id, read_file, run, task_error, B32, B64};
use serde::{Deserialize, Serialize};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Req {
    c1_file: PathBuf,
    miner_id: u64,
    sector_number: u64,
}

#[derive(Serialize)]
struct Resp {
    proof: B64,
    verified: bool,
    comm_r: B32,
    comm_d: B32,
    ticket: B32,
    seed: B32,
    duration_ms: u128,
}

fn main() {
    run(|r: Req| -> Result<Resp> {
        let start = Instant::now();
        let c1: SealCommitPhase1Output = serde_json::from_slice(&read_file(&r.c1_file)?)?;
        let (proof_type, comm_r, comm_d, ticket, seed) =
            (c1.registered_proof, c1.comm_r, c1.comm_d, c1.ticket, c1.seed);
        let prover = prover_id(r.miner_id);
        let sector = SectorId::from(r.sector_number);

        let out = seal_commit_phase2(c1, prover, sector)?;
        let verified = verify_seal(
            proof_type, comm_r, comm_d, prover, sector, ticket, seed, &out.proof,
        )?;
        if !verified {
            return Err(task_error("invalid_proof", "verify_seal rejected the generated proof"));
        }
        Ok(Resp {
            proof: B64(out.proof),
            verified,
            comm_r: B32(comm_r),
            comm_d: B32(comm_d),
            ticket: B32(ticket),
            seed: B32(seed),
            duration_ms: start.elapsed().as_millis(),
        })
    })
}
