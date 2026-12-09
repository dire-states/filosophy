//! Window PoSt over the given sectors, verified before it is returned. If some
//! sectors can't be read, the error kind is `faulty_sectors` with their numbers,
//! so the caller can skip them and retry.

use std::time::Instant;

use anyhow::Result;
use filecoin_proofs_api::post::{generate_window_post, verify_window_post};
use filecoin_proofs_api::PoStType;
use fm::{
    classify_post_error, post_proof, post_proof_number, post_randomness, private_replicas,
    prover_id, public_replicas, run, task_error, unique_sectors, PoStProofOut, PoStSector, B32, B64,
};
use serde::{Deserialize, Serialize};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Req {
    post_proof: i64,
    miner_id: u64,
    randomness: B32,
    sectors: Vec<PoStSector>,
}

#[derive(Serialize)]
struct Resp {
    proofs: Vec<PoStProofOut>,
    duration_ms: u128,
}

fn main() {
    run(|r: Req| -> Result<Resp> {
        let start = Instant::now();
        let proof = post_proof(r.post_proof)?;
        if proof.typ() != PoStType::Window {
            return Err(task_error("bad_request", "post_proof is not a window PoSt type"));
        }
        if r.sectors.is_empty() {
            return Err(task_error("bad_request", "no sectors"));
        }
        unique_sectors(&r.sectors)?;
        let rand = post_randomness(r.randomness);
        let prover = prover_id(r.miner_id);

        let proofs = generate_window_post(&rand, &private_replicas(proof, &r.sectors), prover)
            .map_err(classify_post_error)?;
        let refs: Vec<_> = proofs.iter().map(|(t, p)| (*t, p.as_slice())).collect();
        if !verify_window_post(&rand, &refs, &public_replicas(proof, &r.sectors), prover)? {
            return Err(task_error("invalid_proof", "verify_window_post rejected the generated proof"));
        }
        Ok(Resp {
            proofs: proofs
                .into_iter()
                .map(|(t, p)| Ok(PoStProofOut { post_proof: post_proof_number(t)?, proof: B64(p) }))
                .collect::<Result<_>>()?,
            duration_ms: start.elapsed().as_millis(),
        })
    })
}
