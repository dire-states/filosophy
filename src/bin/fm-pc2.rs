//! PreCommit phase 2 (tree building). Writes the replica into `sealed_path` and
//! returns CommR and CommD.

use std::path::PathBuf;
use std::time::Instant;

use anyhow::Result;
use filecoin_proofs_api::seal::{seal_pre_commit_phase2, SealPreCommitPhase1Output};
use fm::{read_file, run, B32};
use serde::{Deserialize, Serialize};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Req {
    pc1_file: PathBuf,
    cache_dir: PathBuf,
    sealed_path: PathBuf,
}

#[derive(Serialize)]
struct Resp {
    comm_r: B32,
    comm_d: B32,
    duration_ms: u128,
}

fn main() {
    run(|r: Req| -> Result<Resp> {
        let start = Instant::now();
        let pc1: SealPreCommitPhase1Output = serde_json::from_slice(&read_file(&r.pc1_file)?)?;
        let out = seal_pre_commit_phase2(pc1, &r.cache_dir, &r.sealed_path)?;
        Ok(Resp {
            comm_r: B32(out.comm_r),
            comm_d: B32(out.comm_d),
            duration_ms: start.elapsed().as_millis(),
        })
    })
}
