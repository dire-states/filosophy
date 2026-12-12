//! Shared plumbing for the fm-* task binaries.
//!
//! Every binary reads one JSON request on stdin and writes one JSON object on stdout:
//! `{"ok":true, ...result}` with exit 0, or `{"ok":false,"error":{...}}` with exit 1.
//! Any other exit status is a crash. Logs go to stderr.
//!
//! Proof types are the chain's numbers (abi.RegisteredSealProof / RegisteredPoStProof),
//! commitments and randomness are 32-byte hex, proofs are base64.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::fs;
use std::io::{Read, Write};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use anyhow::{anyhow, bail, Context, Result};
use base64::Engine;
use filecoin_proofs_api::seal::{compute_comm_d, generate_piece_commitment};
use filecoin_proofs_api::{
    PaddedBytesAmount, PieceInfo, PrivateReplicaInfo, PublicReplicaInfo, RegisteredPoStProof,
    RegisteredSealProof, RegisteredUpdateProof, SectorId, StorageProofsError,
    UnpaddedBytesAmount,
};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// The request envelope version every binary accepts.
pub const VERSION: u32 = 1;

/// A 32-byte value (commitment, ticket, seed, randomness) carried as hex.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct B32(pub [u8; 32]);

impl fmt::Debug for B32 {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&hex::encode(self.0))
    }
}

impl Serialize for B32 {
    fn serialize<S: Serializer>(&self, s: S) -> std::result::Result<S::Ok, S::Error> {
        s.serialize_str(&hex::encode(self.0))
    }
}

impl<'de> Deserialize<'de> for B32 {
    fn deserialize<D: Deserializer<'de>>(d: D) -> std::result::Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        let mut out = [0u8; 32];
        hex::decode_to_slice(s.trim_start_matches("0x"), &mut out)
            .map_err(|e| serde::de::Error::custom(format!("want 32 bytes of hex: {e}")))?;
        Ok(B32(out))
    }
}

/// Bytes carried as standard base64 (proofs).
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct B64(pub Vec<u8>);

impl Serialize for B64 {
    fn serialize<S: Serializer>(&self, s: S) -> std::result::Result<S::Ok, S::Error> {
        s.serialize_str(&base64::engine::general_purpose::STANDARD.encode(&self.0))
    }
}

impl<'de> Deserialize<'de> for B64 {
    fn deserialize<D: Deserializer<'de>>(d: D) -> std::result::Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        base64::engine::general_purpose::STANDARD
            .decode(s)
            .map(B64)
            .map_err(serde::de::Error::custom)
    }
}

/// Maps a chain seal proof number to the proofs-api type. The V1_1 types
/// (5..=9) and the non-interactive PoRep types (15..=19) are accepted;
/// synthetic PoRep isn't supported. Any other number is a `bad_request`.
pub fn seal_proof(n: i64) -> Result<RegisteredSealProof> {
    use RegisteredSealProof::*;
    Ok(match n {
        5 => StackedDrg2KiBV1_1,
        6 => StackedDrg8MiBV1_1,
        7 => StackedDrg512MiBV1_1,
        8 => StackedDrg32GiBV1_1,
        9 => StackedDrg64GiBV1_1,
        15 => StackedDrg2KiBV1_2_Feat_NonInteractivePoRep,
        16 => StackedDrg8MiBV1_2_Feat_NonInteractivePoRep,
        17 => StackedDrg512MiBV1_2_Feat_NonInteractivePoRep,
        18 => StackedDrg32GiBV1_2_Feat_NonInteractivePoRep,
        19 => StackedDrg64GiBV1_2_Feat_NonInteractivePoRep,
        _ => {
            return Err(task_error(
                "bad_request",
                format!("unsupported seal proof type {n} (want 5..=9, StackedDrg*V1_1, or 15..=19, NI-PoRep)"),
            ))
        }
    })
}

/// The seed of a non-interactive PoRep. Its challenges don't come from a
/// seed, but the proving code refuses an all-zero one and the miner actor
/// verifies with this value (`interactive_randomness: [1; 32]`).
pub const NI_SEED: [u8; 32] = [1; 32];

/// Reports whether `seal` is a non-interactive PoRep type (15..=19).
pub fn is_non_interactive(seal: RegisteredSealProof) -> bool {
    use RegisteredSealProof::*;
    matches!(
        seal,
        StackedDrg2KiBV1_2_Feat_NonInteractivePoRep
            | StackedDrg8MiBV1_2_Feat_NonInteractivePoRep
            | StackedDrg512MiBV1_2_Feat_NonInteractivePoRep
            | StackedDrg32GiBV1_2_Feat_NonInteractivePoRep
            | StackedDrg64GiBV1_2_Feat_NonInteractivePoRep
    )
}

/// The Snap Deals (empty sector update) proof type for a sector sealed with
/// `seal`. On chain it is abi.RegisteredUpdateProof 0..=4, in the same order.
/// A seal proof without one (NI-PoRep) is a `bad_request`.
pub fn update_proof(seal: RegisteredSealProof) -> Result<RegisteredUpdateProof> {
    use RegisteredSealProof::*;
    Ok(match seal {
        StackedDrg2KiBV1_1 => RegisteredUpdateProof::StackedDrg2KiBV1,
        StackedDrg8MiBV1_1 => RegisteredUpdateProof::StackedDrg8MiBV1,
        StackedDrg512MiBV1_1 => RegisteredUpdateProof::StackedDrg512MiBV1,
        StackedDrg32GiBV1_1 => RegisteredUpdateProof::StackedDrg32GiBV1,
        StackedDrg64GiBV1_1 => RegisteredUpdateProof::StackedDrg64GiBV1,
        other => {
            return Err(task_error("bad_request", format!("no update proof type for seal proof {other:?}")))
        }
    })
}

/// A piece of data in a sector: its commitment (CommP) and its padded size,
/// a power of two, as the chain counts it.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct Piece {
    pub commitment: B32,
    pub padded_size: u64,
}

/// The commitment of a piece of `padded_size` bytes that is all zeros. Only
/// the smallest one (128 bytes) is hashed from data: each larger one is the
/// parent of two of half its size, and all are kept for the life of the
/// process, so filling a sector doesn't hash a sector of zeros.
pub fn zero_piece(proof: RegisteredSealProof, padded_size: u64) -> Result<PieceInfo> {
    // By padded size; the commitment doesn't depend on the proof type.
    static CACHE: Mutex<BTreeMap<u64, [u8; 32]>> = Mutex::new(BTreeMap::new());
    const SMALLEST: u64 = 128;

    if !padded_size.is_power_of_two() || padded_size < SMALLEST {
        bail!("zero piece size {padded_size} is not a power of two >= {SMALLEST}");
    }
    let unpadded = |padded: u64| UnpaddedBytesAmount::from(PaddedBytesAmount(padded));
    let mut cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    let (mut size, mut comm) = match cache.range(..=padded_size).next_back() {
        Some((size, comm)) => (*size, *comm),
        None => {
            let len = unpadded(SMALLEST);
            let zeros = std::io::repeat(0).take(u64::from(len));
            let comm = generate_piece_commitment(proof, zeros, len)?.commitment;
            cache.insert(SMALLEST, comm);
            (SMALLEST, comm)
        }
    };
    while size < padded_size {
        // Two equal pieces reduce to their parent node, whatever the sector size.
        let half = PieceInfo::new(comm, unpadded(size))?;
        comm = compute_comm_d(proof, &[half.clone(), half])?;
        size *= 2;
        cache.insert(size, comm);
    }
    PieceInfo::new(comm, unpadded(padded_size))
}

/// The pieces that fill a whole sector: `pieces` in order from offset 0, then
/// zero pieces up to the sector size. The proofs library wants the fillers
/// spelled out; the chain adds them itself and is given `pieces` only.
pub fn sector_pieces(proof: RegisteredSealProof, pieces: &[Piece]) -> Result<Vec<PieceInfo>> {
    let sector = u64::from(proof.sector_size());
    let mut out = Vec::new();
    let mut used = 0u64;
    for p in pieces {
        let size = p.padded_size;
        if !size.is_power_of_two() || size < 128 {
            return Err(task_error("bad_request", format!("piece size {size} is not a power of two >= 128")));
        }
        if !used.is_multiple_of(size) {
            return Err(task_error("bad_request", format!("piece of {size} bytes is not aligned at offset {used}")));
        }
        used += size;
        if used > sector {
            return Err(task_error("bad_request", format!("pieces need {used} bytes, the sector has {sector}")));
        }
        out.push(PieceInfo::new(p.commitment.0, UnpaddedBytesAmount::from(PaddedBytesAmount(size)))?);
    }
    if used == 0 {
        return Err(task_error("bad_request", "no pieces"));
    }
    while used < sector {
        // The largest zero piece that is aligned here and still fits.
        let size = 1u64 << used.trailing_zeros().min((sector - used).ilog2());
        out.push(zero_piece(proof, size)?);
        used += size;
    }
    Ok(out)
}

/// Maps a chain PoSt proof number to the proofs-api type. Winning is 0..=4.
/// Window is the chain's V1_1 (10..=14), which proofs-api calls V1_2, the same
/// translation filecoin-ffi makes (rust/src/proofs/types.rs). Any other number
/// is a `bad_request`.
pub fn post_proof(n: i64) -> Result<RegisteredPoStProof> {
    use RegisteredPoStProof::*;
    Ok(match n {
        0 => StackedDrgWinning2KiBV1,
        1 => StackedDrgWinning8MiBV1,
        2 => StackedDrgWinning512MiBV1,
        3 => StackedDrgWinning32GiBV1,
        4 => StackedDrgWinning64GiBV1,
        10 => StackedDrgWindow2KiBV1_2,
        11 => StackedDrgWindow8MiBV1_2,
        12 => StackedDrgWindow512MiBV1_2,
        13 => StackedDrgWindow32GiBV1_2,
        14 => StackedDrgWindow64GiBV1_2,
        _ => {
            return Err(task_error(
                "bad_request",
                format!("unsupported PoSt proof type {n} (want winning 0..=4 or window 10..=14)"),
            ))
        }
    })
}

/// The inverse of [`post_proof`], for the proof types proofs-api returns.
pub fn post_proof_number(p: RegisteredPoStProof) -> Result<i64> {
    use RegisteredPoStProof::*;
    Ok(match p {
        StackedDrgWinning2KiBV1 => 0,
        StackedDrgWinning8MiBV1 => 1,
        StackedDrgWinning512MiBV1 => 2,
        StackedDrgWinning32GiBV1 => 3,
        StackedDrgWinning64GiBV1 => 4,
        StackedDrgWindow2KiBV1_2 => 10,
        StackedDrgWindow8MiBV1_2 => 11,
        StackedDrgWindow512MiBV1_2 => 12,
        StackedDrgWindow32GiBV1_2 => 13,
        StackedDrgWindow64GiBV1_2 => 14,
        other => bail!("proofs-api returned unexpected PoSt type {other:?}"),
    })
}

/// The prover id for a miner actor: the payload of its ID address (a uvarint
/// of the actor id), zero-padded to 32 bytes. Same as ffi's toProverID.
pub fn prover_id(actor_id: u64) -> [u8; 32] {
    let mut out = [0u8; 32];
    let mut v = actor_id;
    let mut i = 0;
    loop {
        let b = (v & 0x7f) as u8;
        v >>= 7;
        if v == 0 {
            out[i] = b;
            break;
        }
        out[i] = b | 0x80;
        i += 1;
    }
    out
}

/// PoSt randomness from the chain is masked into the field before proving,
/// as Lotus does (storage/sealer/ffiwrapper/verifier_cgo.go).
pub fn post_randomness(r: B32) -> [u8; 32] {
    let mut out = r.0;
    out[31] &= 0x3f;
    out
}

/// One sector to prove in a PoSt request.
#[derive(Deserialize, Debug, Clone)]
#[serde(deny_unknown_fields)]
pub struct PoStSector {
    pub sector_number: u64,
    pub comm_r: B32,
    pub cache_dir: PathBuf,
    pub sealed_path: PathBuf,
}

/// Refuses a PoSt request that names a sector twice: the replicas are keyed
/// by sector number, so one of the two would be dropped without a word.
pub fn unique_sectors(sectors: &[PoStSector]) -> Result<()> {
    let mut seen = BTreeSet::new();
    for s in sectors {
        if !seen.insert(s.sector_number) {
            return Err(task_error(
                "bad_request",
                format!("sector {} is listed more than once", s.sector_number),
            ));
        }
    }
    Ok(())
}

pub fn private_replicas(
    proof: RegisteredPoStProof,
    sectors: &[PoStSector],
) -> BTreeMap<SectorId, PrivateReplicaInfo> {
    sectors
        .iter()
        .map(|s| {
            (
                SectorId::from(s.sector_number),
                PrivateReplicaInfo::new(
                    proof,
                    s.comm_r.0,
                    s.cache_dir.clone(),
                    s.sealed_path.clone(),
                ),
            )
        })
        .collect()
}

pub fn public_replicas(
    proof: RegisteredPoStProof,
    sectors: &[PoStSector],
) -> BTreeMap<SectorId, PublicReplicaInfo> {
    sectors
        .iter()
        .map(|s| {
            (
                SectorId::from(s.sector_number),
                PublicReplicaInfo::new(proof, s.comm_r.0),
            )
        })
        .collect()
}

/// A PoSt proof as returned to the caller.
#[derive(Serialize, Debug)]
pub struct PoStProofOut {
    pub post_proof: i64,
    pub proof: B64,
}

/// A failure the caller can act on. `kind` is stable and machine-readable.
#[derive(Debug)]
pub struct TaskError {
    pub kind: &'static str,
    pub message: String,
    pub sectors: Option<Vec<u64>>,
}

impl fmt::Display for TaskError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.kind, self.message)
    }
}

impl std::error::Error for TaskError {}

pub fn task_error(kind: &'static str, message: impl Into<String>) -> anyhow::Error {
    TaskError {
        kind,
        message: message.into(),
        sectors: None,
    }
    .into()
}

/// Turns a proofs-api FaultySectors error into a `faulty_sectors` TaskError so
/// the caller can skip those sectors and retry, as Lotus's wdpost does.
pub fn classify_post_error(err: anyhow::Error) -> anyhow::Error {
    if let Some(StorageProofsError::FaultySectors(sectors)) =
        err.downcast_ref::<StorageProofsError>()
    {
        return TaskError {
            kind: "faulty_sectors",
            message: err.to_string(),
            sectors: Some(sectors.iter().map(|s| u64::from(*s)).collect()),
        }
        .into();
    }
    err
}

/// `path` with symlinks resolved. A path that doesn't exist yet (an output)
/// is resolved through the nearest directory that does.
fn resolved(path: &Path) -> PathBuf {
    if let Ok(p) = fs::canonicalize(path) {
        return p;
    }
    let abs = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    match (abs.parent(), abs.file_name()) {
        (Some(dir), Some(name)) => resolved(dir).join(name),
        _ => abs,
    }
}

/// Refuses (`bad_request`) a request whose output `out` is the same file as
/// its input `input`, by path once symlinks are resolved or as a hard link:
/// writing the output would destroy the input.
pub fn distinct_paths(out_name: &str, out: &Path, in_name: &str, input: &Path) -> Result<()> {
    let same_file = match (fs::metadata(out), fs::metadata(input)) {
        (Ok(a), Ok(b)) => a.dev() == b.dev() && a.ino() == b.ino(),
        _ => false,
    };
    if same_file || resolved(out) == resolved(input) {
        return Err(task_error(
            "bad_request",
            format!("{out_name} and {in_name} are the same file ({})", input.display()),
        ));
    }
    Ok(())
}

/// Refuses (`bad_request`) a request whose input `input` is the directory
/// `dir` or lies in it, when the task is going to empty `dir`.
pub fn not_inside(dir_name: &str, dir: &Path, in_name: &str, input: &Path) -> Result<()> {
    if resolved(input).starts_with(resolved(dir)) {
        return Err(task_error(
            "bad_request",
            format!("{in_name} ({}) is in {dir_name} ({}), which gets emptied", input.display(), dir.display()),
        ));
    }
    Ok(())
}

/// Creates `path` through a temp file in the same directory: `fill` writes
/// the temp file, which is synced and renamed to `path`, and the directory is
/// synced. On an error the temp file is removed and `path` is left as it was.
pub fn create_atomic<T>(path: &Path, fill: impl FnOnce(&fs::File) -> Result<T>) -> Result<T> {
    let dir = match path.parent() {
        Some(d) if !d.as_os_str().is_empty() => d,
        _ => Path::new("."),
    };
    let name = path
        .file_name()
        .ok_or_else(|| anyhow!("no file name in {}", path.display()))?
        .to_string_lossy();
    let tmp = dir.join(format!(".{name}.tmp"));
    let res = (|| {
        let f = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(true)
            .open(&tmp)
            .with_context(|| format!("create {}", tmp.display()))?;
        let out = fill(&f)?;
        f.sync_all()?;
        drop(f);
        fs::rename(&tmp, path).with_context(|| format!("rename to {}", path.display()))?;
        // The rename is durable only once the directory is.
        fs::File::open(dir)
            .and_then(|d| d.sync_all())
            .with_context(|| format!("sync {}", dir.display()))?;
        Ok(out)
    })();
    if res.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    res
}

/// Writes `data` to `path` through a temp file in the same directory and a rename.
pub fn write_atomic(path: &Path, data: &[u8]) -> Result<()> {
    create_atomic(path, |mut f| Ok(f.write_all(data)?))
}

/// Runs `f`, turning a panic into an error: files that trip up the proofs
/// library must fail one sector, not the task.
pub fn catch_panic<T>(f: impl FnOnce() -> Result<T> + std::panic::UnwindSafe) -> Result<T> {
    std::panic::catch_unwind(f).unwrap_or_else(|_| Err(anyhow!("panicked while proving")))
}

pub fn read_file(path: &Path) -> Result<Vec<u8>> {
    fs::read(path).with_context(|| format!("read {}", path.display()))
}

/// Parses a request: a JSON object with the envelope version, which is
/// checked and taken out, so that a `Req` can refuse every field it doesn't
/// know (`deny_unknown_fields`). Any failure is a `bad_request`.
pub fn parse_request<Req: DeserializeOwned>(input: &str) -> Result<Req> {
    let bad = |msg: String| task_error("bad_request", format!("request: {msg}"));
    let mut req: serde_json::Map<String, serde_json::Value> =
        serde_json::from_str(input).map_err(|e| bad(e.to_string()))?;
    let v = req.remove("v").ok_or_else(|| bad("missing field `v`".into()))?;
    if v != VERSION {
        return Err(task_error("bad_request", format!("request version {v} (want {VERSION})")));
    }
    serde_json::from_value(req.into()).map_err(|e| bad(e.to_string()))
}

/// The GPU backend this binary was built with: "cuda", "opencl" or "none".
/// It goes into every successful reply, so a job record tells which build made
/// a proof. A GPU build still falls back to the CPU when it finds no usable
/// device; that shows in the task's log and its duration, not here.
pub fn gpu_build() -> &'static str {
    if cfg!(feature = "cuda") {
        "cuda"
    } else if cfg!(feature = "opencl") {
        "opencl"
    } else {
        "none"
    }
}

/// Runs a task: parses the request from stdin, calls `f`, prints the envelope
/// and exits. Never returns.
pub fn run<Req, Resp, F>(f: F) -> !
where
    Req: DeserializeOwned,
    Resp: Serialize,
    F: FnOnce(Req) -> Result<Resp>,
{
    fil_logger::maybe_init();
    let result = (|| -> Result<Resp> {
        let mut input = String::new();
        std::io::stdin()
            .read_to_string(&mut input)
            .context("read stdin")?;
        f(parse_request(&input)?)
    })();

    let (out, code) = match result {
        Ok(resp) => {
            let mut v = serde_json::to_value(resp).expect("serialize response");
            let obj = v.as_object_mut().expect("response is an object");
            obj.insert("ok".into(), true.into());
            obj.insert("gpu".into(), gpu_build().into());
            (v, 0)
        }
        Err(err) => {
            let (kind, message, sectors) = match err.downcast_ref::<TaskError>() {
                Some(t) => (t.kind, t.message.clone(), t.sectors.clone()),
                None => ("failed", format!("{err:#}"), None),
            };
            log::error!("{kind}: {message}");
            let mut e = serde_json::json!({ "kind": kind, "message": message });
            if let Some(s) = sectors {
                e["sectors"] = s.into();
            }
            (serde_json::json!({ "ok": false, "error": e }), 1)
        }
    };
    let mut stdout = std::io::stdout().lock();
    serde_json::to_writer(&mut stdout, &out).expect("write stdout");
    stdout.write_all(b"\n").expect("write stdout");
    stdout.flush().expect("flush stdout");
    std::process::exit(code)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gpu_build_names_the_feature() {
        let want = if cfg!(feature = "cuda") {
            "cuda"
        } else if cfg!(feature = "opencl") {
            "opencl"
        } else {
            "none"
        };
        assert_eq!(gpu_build(), want);
    }

    #[test]
    fn prover_id_is_uvarint_payload() {
        // address.NewIDAddress(1000).Payload() == e8 07
        let p = prover_id(1000);
        assert_eq!(&p[..3], &[0xe8, 0x07, 0x00]);
        assert!(p[2..].iter().all(|b| *b == 0));
        // 1001 -> e9 07; 0 -> 00; 127 -> 7f; 128 -> 80 01
        assert_eq!(&prover_id(1001)[..2], &[0xe9, 0x07]);
        assert_eq!(prover_id(0), [0u8; 32]);
        assert_eq!(&prover_id(127)[..2], &[0x7f, 0x00]);
        assert_eq!(&prover_id(128)[..2], &[0x80, 0x01]);
    }

    #[test]
    fn proof_type_mapping() {
        assert_eq!(
            seal_proof(7).unwrap(),
            RegisteredSealProof::StackedDrg512MiBV1_1
        );
        assert!(seal_proof(2).is_err()); // V1 (pre-V1_1) is not accepted
        assert!(seal_proof(12).is_err()); // synthetic PoRep
        let ni = seal_proof(17).unwrap();
        assert_eq!(
            ni,
            RegisteredSealProof::StackedDrg512MiBV1_2_Feat_NonInteractivePoRep
        );
        assert!(is_non_interactive(ni));
        assert!(!is_non_interactive(seal_proof(7).unwrap()));
        assert_eq!(ni.sector_size(), seal_proof(7).unwrap().sector_size());
        assert!(update_proof(ni).is_err()); // no Snap Deals on NI sectors here
        assert_eq!(
            post_proof(12).unwrap(),
            RegisteredPoStProof::StackedDrgWindow512MiBV1_2
        );
        assert_eq!(
            post_proof(2).unwrap(),
            RegisteredPoStProof::StackedDrgWinning512MiBV1
        );
        assert!(post_proof(7).is_err()); // window V1 is not accepted
        for n in [0, 1, 2, 3, 4, 10, 11, 12, 13, 14] {
            assert_eq!(post_proof_number(post_proof(n).unwrap()).unwrap(), n);
        }
    }

    #[test]
    fn sector_pieces_fills_the_sector() {
        let proof = RegisteredSealProof::StackedDrg2KiBV1_1;
        let piece = |size| Piece { commitment: B32([1; 32]), padded_size: size };
        let sizes = |p: &[Piece]| -> Vec<u64> {
            sector_pieces(proof, p)
                .unwrap()
                .iter()
                .map(|i| u64::from(PaddedBytesAmount::from(i.size)))
                .collect()
        };
        assert_eq!(sizes(&[piece(128)]), vec![128, 128, 256, 512, 1024]);
        assert_eq!(sizes(&[piece(512)]), vec![512, 512, 1024]);
        assert_eq!(sizes(&[piece(1024), piece(256)]), vec![1024, 256, 256, 512]);
        assert_eq!(sizes(&[piece(2048)]), vec![2048]);
        assert!(sector_pieces(proof, &[]).is_err());
        assert!(sector_pieces(proof, &[piece(4096)]).is_err());
        assert!(sector_pieces(proof, &[piece(300)]).is_err());
        assert!(sector_pieces(proof, &[piece(128), piece(256)]).is_err()); // not aligned
        assert_eq!(
            update_proof(proof).unwrap(),
            RegisteredUpdateProof::StackedDrg2KiBV1
        );
    }

    fn kind(err: anyhow::Error) -> &'static str {
        err.downcast_ref::<TaskError>().map_or("failed", |t| t.kind)
    }

    #[test]
    fn unknown_proof_types_are_bad_requests() {
        assert_eq!(kind(seal_proof(12).unwrap_err()), "bad_request");
        assert_eq!(kind(post_proof(7).unwrap_err()), "bad_request");
        let ni = seal_proof(15).unwrap();
        assert_eq!(kind(update_proof(ni).unwrap_err()), "bad_request");
    }

    #[test]
    fn zero_pieces_match_hashed_zeros() {
        let proof = RegisteredSealProof::StackedDrg2KiBV1_1;
        // Largest first, so the doubling starts from an empty cache.
        for padded in [2048u64, 128, 256, 512, 1024, 2048] {
            let unpadded = UnpaddedBytesAmount::from(PaddedBytesAmount(padded));
            let zeros = std::io::repeat(0).take(u64::from(unpadded));
            let want = generate_piece_commitment(proof, zeros, unpadded).unwrap();
            let got = zero_piece(proof, padded).unwrap();
            assert_eq!(got.commitment, want.commitment, "{padded}");
            assert_eq!(got.size, want.size);
        }
        // A sector of nothing but zeros is the CC sector.
        assert_eq!(
            zero_piece(proof, 2048).unwrap().commitment,
            compute_comm_d(proof, &[]).unwrap()
        );
        assert!(zero_piece(proof, 100).is_err());
        assert!(zero_piece(proof, 64).is_err());
    }

    #[test]
    fn duplicate_post_sectors_are_refused() {
        let sector = |n| PoStSector {
            sector_number: n,
            comm_r: B32([1; 32]),
            cache_dir: "cache".into(),
            sealed_path: "sealed".into(),
        };
        unique_sectors(&[]).unwrap();
        unique_sectors(&[sector(1), sector(2), sector(3)]).unwrap();
        let err = unique_sectors(&[sector(1), sector(2), sector(1)]).unwrap_err();
        assert!(err.to_string().contains("sector 1 "), "{err}");
        assert_eq!(kind(err), "bad_request");
    }

    #[test]
    fn requests_refuse_unknown_fields() {
        #[derive(Deserialize, Debug)]
        #[serde(deny_unknown_fields)]
        struct Req {
            miner_id: u64,
            #[serde(default)]
            sectors: Vec<PoStSector>,
        }
        // The envelope version is not an unknown field.
        let r: Req = parse_request(r#"{"v":1,"miner_id":7}"#).unwrap();
        assert_eq!(r.miner_id, 7);
        assert!(r.sectors.is_empty());

        let bad = |input: &str| {
            let err = parse_request::<Req>(input).unwrap_err();
            let msg = err.to_string();
            assert_eq!(kind(err), "bad_request", "{input}");
            msg
        };
        assert!(bad(r#"{"v":1,"miner_id":7,"miner":8}"#).contains("unknown field `miner`"));
        let sector = format!(
            r#"{{"sector_number":1,"comm_r":"{}","cache_dir":"c","sealed_path":"s","update":true}}"#,
            "ab".repeat(32)
        );
        let nested = format!(r#"{{"v":1,"miner_id":7,"sectors":[{sector}]}}"#);
        assert!(bad(&nested).contains("unknown field `update`"));
        assert!(bad(r#"{"v":2,"miner_id":7}"#).contains("request version 2"));
        assert!(bad(r#"{"miner_id":7}"#).contains("missing field `v`"));
        assert!(bad(r#"{"v":1}"#).contains("missing field `miner_id`"));
        bad(r#"[1]"#);
        bad("");
    }

    #[test]
    fn path_guards() {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        let (a, b) = (d.join("a"), d.join("b"));
        fs::write(&a, b"a").unwrap();
        fs::create_dir(d.join("sub")).unwrap();

        // Different files, whether the output exists yet or not.
        distinct_paths("out", &b, "in", &a).unwrap();
        fs::write(&b, b"b").unwrap();
        distinct_paths("out", &b, "in", &a).unwrap();

        let same = |out: &Path, input: &Path| {
            let err = distinct_paths("out", out, "in", input).unwrap_err();
            assert_eq!(kind(err), "bad_request", "{} {}", out.display(), input.display());
        };
        same(&a, &a);
        same(&d.join("sub/../a"), &a);
        same(&d.join("./a"), &a);
        let (soft, hard) = (d.join("soft"), d.join("hard"));
        std::os::unix::fs::symlink(&a, &soft).unwrap();
        fs::hard_link(&a, &hard).unwrap();
        same(&soft, &a);
        same(&hard, &a);
        // Neither exists: only the spelling can be compared, through the directory.
        let link_dir = d.join("link-dir");
        std::os::unix::fs::symlink(d, &link_dir).unwrap();
        same(&link_dir.join("new"), &d.join("new"));
        distinct_paths("out", &d.join("new"), "in", &d.join("other")).unwrap();

        let cache = d.join("cache");
        fs::create_dir(&cache).unwrap();
        fs::write(cache.join("p_aux"), b"p").unwrap();
        not_inside("dir", &d.join("update-cache"), "in", &cache).unwrap();
        not_inside("dir", &d.join("cache-2"), "in", &cache).unwrap(); // a prefix of the name only
        not_inside("dir", &cache.join("update"), "in", &cache).unwrap(); // emptying a subdirectory
        let inside = |dir: &Path, input: &Path| {
            let err = not_inside("dir", dir, "in", input).unwrap_err();
            assert_eq!(kind(err), "bad_request", "{} {}", dir.display(), input.display());
        };
        inside(&cache, &cache);
        inside(&cache, &cache.join("p_aux"));
        inside(d, &cache);
        inside(&link_dir.join("cache"), &cache.join("p_aux"));
    }

    #[test]
    fn atomic_writes_leave_nothing_behind() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("out");
        let names = || -> Vec<String> {
            let mut n: Vec<String> = fs::read_dir(dir.path())
                .unwrap()
                .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
                .collect();
            n.sort();
            n
        };

        write_atomic(&path, b"one").unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"one");
        assert_eq!(names(), ["out"]);

        // A failure half way keeps the old file and removes the temp file.
        let err = create_atomic(&path, |mut f| -> Result<()> {
            f.write_all(b"partial")?;
            bail!("no more data")
        })
        .unwrap_err();
        assert_eq!(err.to_string(), "no more data");
        assert_eq!(fs::read(&path).unwrap(), b"one");
        assert_eq!(names(), ["out"]);

        // So does a rename that can't happen (the target is a directory).
        let sub = dir.path().join("sub");
        fs::create_dir(&sub).unwrap();
        fs::write(sub.join("keep"), b"k").unwrap();
        assert!(write_atomic(&sub, b"two").is_err());
        assert_eq!(names(), ["out", "sub"]);

        assert_eq!(create_atomic(&path, |mut f| Ok(f.write(b"three")?)).unwrap(), 5);
        assert_eq!(fs::read(&path).unwrap(), b"three");
        assert!(write_atomic(Path::new("/"), b"x").is_err()); // no file name
    }

    #[test]
    fn panics_become_errors() {
        assert_eq!(catch_panic(|| Ok(1)).unwrap(), 1);
        let err = catch_panic(|| -> Result<()> { bail!("no such file") }).unwrap_err();
        assert_eq!(err.to_string(), "no such file");
        let empty: Vec<u8> = Vec::new();
        let err = catch_panic(|| Ok(empty[3])).unwrap_err();
        assert_eq!(err.to_string(), "panicked while proving");
    }

    #[test]
    fn post_randomness_masks_top_bits() {
        let r = post_randomness(B32([0xff; 32]));
        assert_eq!(r[31], 0x3f);
        assert_eq!(r[0], 0xff);
    }

    #[test]
    fn b32_round_trip() {
        let v: B32 = serde_json::from_str(&format!("\"{}\"", "ab".repeat(32))).unwrap();
        assert_eq!(v.0, [0xab; 32]);
        assert_eq!(serde_json::to_string(&v).unwrap(), format!("\"{}\"", "ab".repeat(32)));
        assert!(serde_json::from_str::<B32>("\"abcd\"").is_err());
    }
}
