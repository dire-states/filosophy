//! PreCommit phase 1 (SDR labelling). Writes the phase 1 output as JSON to
//! `out_file`, the same serialization filecoin-ffi hands to phase 2.
//!
//! A run that was stopped (cancel, crash) is resumed: the proofs library
//! keeps every layer it finds complete (each one is written to a temporary
//! file and renamed). The data tree (tree-d) is not written that way, but
//! the library reuses any file of the right size, so a half-written one gives
//! a wrong CommD and "pieces and comm_d do not match". It is deleted first
//! and built again, which costs little next to the layers.

use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::time::Instant;

use anyhow::{Context, Result};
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
        remove_tree_d(&r.cache_dir)?;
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

/// The data tree's file in a sector's cache: StoreConfig::data_path for
/// CacheKey::CommDTree in the proofs library.
const TREE_D_FILE: &str = "sc-02-data-tree-d.dat";

fn remove_tree_d(cache_dir: &Path) -> Result<()> {
    let path = cache_dir.join(TREE_D_FILE);
    match fs::remove_file(&path) {
        Ok(()) => {
            log::info!("removed {} left by an earlier run", path.display());
            Ok(())
        }
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e).with_context(|| format!("remove {}", path.display())),
    }
}
