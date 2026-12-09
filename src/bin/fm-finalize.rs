//! Finalizes a proven sector: drops the layers from the cache (keeping what
//! PoSt needs: p_aux, t_aux and tree-r-last), then deletes the unsealed file
//! and any intermediate files listed in `delete_files`.

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use filecoin_proofs_api::seal::clear_cache;
use fm::run;
use serde::{Deserialize, Serialize};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Req {
    cache_dir: PathBuf,
    #[serde(default)]
    delete_files: Vec<PathBuf>,
}

#[derive(Serialize)]
struct Resp {
    freed_bytes: u64,
}

/// The bytes of all files under `p`, subdirectories included. Symlinks are
/// not followed.
fn dir_size(p: &Path) -> u64 {
    fs::read_dir(p)
        .map(|rd| {
            rd.flatten()
                .filter_map(|e| Some((e.path(), e.metadata().ok()?)))
                .map(|(path, m)| if m.is_dir() { dir_size(&path) } else { m.len() })
                .sum()
        })
        .unwrap_or(0)
}

fn main() {
    run(|r: Req| -> Result<Resp> {
        let before = dir_size(&r.cache_dir);
        clear_cache(&r.cache_dir)?;
        let mut freed = before.saturating_sub(dir_size(&r.cache_dir));
        for f in &r.delete_files {
            match fs::metadata(f) {
                Ok(m) => {
                    fs::remove_file(f).with_context(|| format!("remove {}", f.display()))?;
                    freed += m.len();
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(e).with_context(|| format!("stat {}", f.display())),
            }
        }
        Ok(Resp { freed_bytes: freed })
    })
}
