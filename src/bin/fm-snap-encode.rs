//! Snap Deals, step 1: encodes staged data into a sealed CC sector (the
//! "sector key"), writing a new replica and its cache. The sector key is not
//! modified. Returns the new CommR and CommD.

use std::fs;
use std::path::PathBuf;
use std::time::Instant;

use anyhow::{Context, Result};
use filecoin_proofs_api::update::empty_sector_update_encode_into;
use fm::{distinct_paths, not_inside, run, seal_proof, sector_pieces, update_proof, Piece, B32};
use serde::{Deserialize, Serialize};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Req {
    seal_proof: i64,
    sector_key_path: PathBuf,
    sector_key_cache_dir: PathBuf,
    staged_path: PathBuf,
    update_path: PathBuf,
    update_cache_dir: PathBuf,
    pieces: Vec<Piece>,
}

#[derive(Serialize)]
struct Resp {
    comm_r_new: B32,
    comm_d_new: B32,
    duration_ms: u128,
}

fn main() {
    run(|r: Req| -> Result<Resp> {
        let start = Instant::now();
        let seal = seal_proof(r.seal_proof)?;
        let update = update_proof(seal)?;
        let pieces = sector_pieces(seal, &r.pieces)?;

        // Nothing this step reads may be what it clears and writes: the
        // sector key is still the proven replica.
        let inputs = [
            ("sector_key_path", &r.sector_key_path),
            ("sector_key_cache_dir", &r.sector_key_cache_dir),
            ("staged_path", &r.staged_path),
        ];
        for (name, path) in inputs {
            distinct_paths("update_path", &r.update_path, name, path)?;
            not_inside("update_cache_dir", &r.update_cache_dir, name, path)?;
        }

        // Start clean: a cache left by an earlier attempt must not be mixed in.
        if r.update_cache_dir.exists() {
            fs::remove_dir_all(&r.update_cache_dir)
                .with_context(|| format!("remove {}", r.update_cache_dir.display()))?;
        }
        fs::create_dir_all(&r.update_cache_dir)
            .with_context(|| format!("create {}", r.update_cache_dir.display()))?;
        let f = fs::File::create(&r.update_path)
            .with_context(|| format!("create {}", r.update_path.display()))?;
        f.set_len(u64::from(seal.sector_size()))?;
        drop(f);

        let out = empty_sector_update_encode_into(
            update,
            &r.update_path,
            &r.update_cache_dir,
            &r.sector_key_path,
            &r.sector_key_cache_dir,
            &r.staged_path,
            &pieces,
        )?;
        Ok(Resp {
            comm_r_new: B32(out.comm_r_new),
            comm_d_new: B32(out.comm_d_new),
            duration_ms: start.elapsed().as_millis(),
        })
    })
}
