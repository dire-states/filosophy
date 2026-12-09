//! Prepares a committed-capacity (CC) sector: a zero-filled unsealed file of the
//! sector's unpadded size, an empty sealed file of the full size, and the cache
//! directory. Returns the CC sector's CommD.

use std::fs;
use std::path::PathBuf;

use anyhow::{Context, Result};
use filecoin_proofs_api::seal::compute_comm_d;
use filecoin_proofs_api::{PaddedBytesAmount, UnpaddedBytesAmount};
use fm::{distinct_paths, run, seal_proof, B32};
use serde::{Deserialize, Serialize};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Req {
    seal_proof: i64,
    cache_dir: PathBuf,
    unsealed_path: PathBuf,
    sealed_path: PathBuf,
}

#[derive(Serialize)]
struct Resp {
    comm_d: B32,
    sector_size: u64,
}

fn main() {
    run(|r: Req| -> Result<Resp> {
        let proof = seal_proof(r.seal_proof)?;
        let size = u64::from(proof.sector_size());
        let unpadded = u64::from(UnpaddedBytesAmount::from(PaddedBytesAmount(size)));
        distinct_paths("sealed_path", &r.sealed_path, "unsealed_path", &r.unsealed_path)?;

        fs::create_dir_all(&r.cache_dir)
            .with_context(|| format!("create {}", r.cache_dir.display()))?;
        for (path, len) in [(&r.unsealed_path, unpadded), (&r.sealed_path, size)] {
            // A sparse file reads back as zeros, which is exactly a CC sector.
            let f = fs::File::create(path).with_context(|| format!("create {}", path.display()))?;
            f.set_len(len)?;
            f.sync_all()?;
        }
        let comm_d = compute_comm_d(proof, &[])?;
        Ok(Resp {
            comm_d: B32(comm_d),
            sector_size: size,
        })
    })
}
