//! Snap Deals, step 2: the proof that the new replica is the sector key with
//! the data encoded into it. It is checked with
//! verify_empty_sector_update_proof before it is returned.

use std::path::PathBuf;
use std::time::Instant;

use anyhow::Result;
use filecoin_proofs_api::update::{
    generate_empty_sector_update_proof, verify_empty_sector_update_proof,
};
use fm::{run, seal_proof, task_error, update_proof, B32, B64};
use serde::{Deserialize, Serialize};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Req {
    seal_proof: i64,
    comm_r_old: B32,
    comm_r_new: B32,
    comm_d_new: B32,
    sector_key_path: PathBuf,
    sector_key_cache_dir: PathBuf,
    update_path: PathBuf,
    update_cache_dir: PathBuf,
}

#[derive(Serialize)]
struct Resp {
    proof: B64,
    verified: bool,
    duration_ms: u128,
}

fn main() {
    run(|r: Req| -> Result<Resp> {
        let start = Instant::now();
        let proof_type = update_proof(seal_proof(r.seal_proof)?)?;
        let proof = generate_empty_sector_update_proof(
            proof_type,
            r.comm_r_old.0,
            r.comm_r_new.0,
            r.comm_d_new.0,
            &r.sector_key_path,
            &r.sector_key_cache_dir,
            &r.update_path,
            &r.update_cache_dir,
        )?;
        let verified = verify_empty_sector_update_proof(
            proof_type,
            &proof.0,
            r.comm_r_old.0,
            r.comm_r_new.0,
            r.comm_d_new.0,
        )?;
        if !verified {
            return Err(task_error(
                "invalid_proof",
                "verify_empty_sector_update_proof rejected the generated proof",
            ));
        }
        Ok(Resp {
            proof: B64(proof.0),
            verified,
            duration_ms: start.elapsed().as_millis(),
        })
    })
}
