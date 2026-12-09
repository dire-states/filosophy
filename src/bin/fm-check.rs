//! Checks that sectors can be proven, one by one, without running a SNARK:
//! derives fallback PoSt challenges and builds a vanilla proof per sector.
//! Used before declaring recoveries and to spot faults ahead of a deadline.

use filecoin_proofs_api::post::{generate_fallback_sector_challenges, generate_single_vanilla_proof};
use filecoin_proofs_api::{PrivateReplicaInfo, SectorId};
use fm::{catch_panic, post_proof, post_randomness, prover_id, run, PoStSector, B32};
use serde::{Deserialize, Serialize};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Req {
    post_proof: i64,
    miner_id: u64,
    /// Any 32 bytes; random challenges are fine for a health check.
    #[serde(default)]
    randomness: Option<B32>,
    sectors: Vec<PoStSector>,
}

#[derive(Serialize)]
struct SectorResult {
    sector_number: u64,
    ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
}

#[derive(Serialize)]
struct Resp {
    sectors: Vec<SectorResult>,
}

fn main() {
    run(|r: Req| -> anyhow::Result<Resp> {
        let proof = post_proof(r.post_proof)?;
        let rand = post_randomness(r.randomness.unwrap_or(B32([7; 32])));
        let prover = prover_id(r.miner_id);
        let ids: Vec<SectorId> = r.sectors.iter().map(|s| SectorId::from(s.sector_number)).collect();
        let challenges = generate_fallback_sector_challenges(proof, &rand, &ids, prover)?;

        let sectors = r
            .sectors
            .iter()
            .map(|s| {
                let id = SectorId::from(s.sector_number);
                let replica = PrivateReplicaInfo::new(
                    proof,
                    s.comm_r.0,
                    s.cache_dir.clone(),
                    s.sealed_path.clone(),
                );
                let res = catch_panic(|| {
                    let c = challenges.get(&id).cloned().unwrap_or_default();
                    generate_single_vanilla_proof(proof, id, &replica, &c)
                });
                let error = res.err().map(|e| format!("{e:#}"));
                SectorResult { sector_number: s.sector_number, ok: error.is_none(), error }
            })
            .collect();
        Ok(Resp { sectors })
    })
}
