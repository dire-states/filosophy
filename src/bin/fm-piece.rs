//! Stages one file as the data of a sector: writes it Fr32-padded at offset 0
//! of `staged_path`, as a single piece rounded up to a power of two, and
//! extends the file with zeros to the sector size. Returns the piece (CommP
//! and padded size) and the CommD of the sector holding it.

use std::fs;
use std::io::Read;
use std::path::PathBuf;

use anyhow::{Context, Result};
use filecoin_proofs_api::seal::{add_piece, compute_comm_d};
use filecoin_proofs_api::{PaddedBytesAmount, UnpaddedBytesAmount};
use fm::{create_atomic, distinct_paths, run, seal_proof, sector_pieces, task_error, Piece, B32};
use serde::{Deserialize, Serialize};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Req {
    seal_proof: i64,
    source_path: PathBuf,
    staged_path: PathBuf,
}

#[derive(Serialize)]
struct Resp {
    pieces: Vec<Piece>,
    comm_d: B32,
    data_bytes: u64,
    sector_size: u64,
}

fn main() {
    run(|r: Req| -> Result<Resp> {
        let proof = seal_proof(r.seal_proof)?;
        let sector = u64::from(proof.sector_size());
        let capacity = u64::from(UnpaddedBytesAmount::from(PaddedBytesAmount(sector)));
        distinct_paths("staged_path", &r.staged_path, "source_path", &r.source_path)?;

        let src = fs::File::open(&r.source_path)
            .with_context(|| format!("open {}", r.source_path.display()))?;
        let len = src.metadata()?.len();
        if len == 0 {
            return Err(task_error("bad_request", "the file is empty"));
        }
        if len > capacity {
            return Err(task_error(
                "too_large",
                format!("the file has {len} bytes, the sector holds {capacity}"),
            ));
        }
        // The smallest piece (127 * 2^k bytes of data) that holds the file.
        let mut padded = 128u64;
        while u64::from(UnpaddedBytesAmount::from(PaddedBytesAmount(padded))) < len {
            padded *= 2;
        }
        let unpadded = UnpaddedBytesAmount::from(PaddedBytesAmount(padded));

        // Through a temp file: a failure leaves no half-written staged file.
        let info = create_atomic(&r.staged_path, |staged| {
            let source = src.take(len).chain(std::io::repeat(0)).take(u64::from(unpadded));
            let (info, _) = add_piece(proof, source, staged, unpadded, &[])?;
            // The rest of the sector is zero pieces; a sparse tail reads as zeros.
            staged.set_len(sector)?;
            Ok(info)
        })?;

        let pieces = vec![Piece {
            commitment: B32(info.commitment),
            padded_size: padded,
        }];
        let comm_d = compute_comm_d(proof, &sector_pieces(proof, &pieces)?)?;
        Ok(Resp {
            pieces,
            comm_d: B32(comm_d),
            data_bytes: len,
            sector_size: sector,
        })
    })
}
