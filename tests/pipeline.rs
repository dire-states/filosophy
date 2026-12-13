//! Drives the fm-* binaries through a whole 2KiB CC sector lifecycle, the same
//! sequence the daemon runs: ap -> pc1 -> pc2 -> c1 -> c2 -> wpost -> winpost
//! -> check -> finalize -> wpost again, then a Snap Deals upgrade of that
//! finalized sector: piece -> snap-encode -> snap-prove -> wpost on the new
//! replica -> finalize of the update cache -> wpost again.
//!
//! Needs the 2KiB params in FIL_PROOFS_PARAMETER_CACHE (default run/params,
//! fetched by scripts/fetch-params.sh 2048).

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde_json::{json, Value};

const SEAL_2K: i64 = 5; // StackedDrg2KiBV1_1
const WINNING_2K: i64 = 0; // StackedDrgWinning2KiBV1
const WINDOW_2K: i64 = 10; // StackedDrgWindow2KiBV1_1
const MINER: u64 = 1001;
const SECTOR: u64 = 1;

fn params_dir() -> PathBuf {
    std::env::var_os("FIL_PROOFS_PARAMETER_CACHE")
        .map(PathBuf::from)
        .unwrap_or_else(|| Path::new(env!("CARGO_MANIFEST_DIR")).join("run/params"))
}

/// Runs one task binary and returns (exit code, response).
fn task(bin: &str, req: Value) -> (i32, Value) {
    let exe = match bin {
        "fm-ap" => env!("CARGO_BIN_EXE_fm-ap"),
        "fm-pc1" => env!("CARGO_BIN_EXE_fm-pc1"),
        "fm-pc2" => env!("CARGO_BIN_EXE_fm-pc2"),
        "fm-c1" => env!("CARGO_BIN_EXE_fm-c1"),
        "fm-c2" => env!("CARGO_BIN_EXE_fm-c2"),
        "fm-finalize" => env!("CARGO_BIN_EXE_fm-finalize"),
        "fm-wpost" => env!("CARGO_BIN_EXE_fm-wpost"),
        "fm-winpost" => env!("CARGO_BIN_EXE_fm-winpost"),
        "fm-check" => env!("CARGO_BIN_EXE_fm-check"),
        "fm-piece" => env!("CARGO_BIN_EXE_fm-piece"),
        "fm-snap-encode" => env!("CARGO_BIN_EXE_fm-snap-encode"),
        "fm-snap-prove" => env!("CARGO_BIN_EXE_fm-snap-prove"),
        _ => panic!("unknown binary {bin}"),
    };
    let mut child = Command::new(exe)
        .env("FIL_PROOFS_PARAMETER_CACHE", params_dir())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
        .expect("spawn");
    let mut req = req;
    req["v"] = json!(1);
    child
        .stdin
        .take()
        .unwrap()
        .write_all(req.to_string().as_bytes())
        .unwrap();
    let out = child.wait_with_output().unwrap();
    let resp: Value = serde_json::from_slice(&out.stdout)
        .unwrap_or_else(|e| panic!("{bin}: bad stdout ({e}): {:?}", String::from_utf8_lossy(&out.stdout)));
    (out.status.code().unwrap_or(-1), resp)
}

fn ok(bin: &str, req: Value) -> Value {
    let (code, resp) = task(bin, req);
    assert_eq!(code, 0, "{bin} failed: {resp}");
    assert_eq!(resp["ok"], json!(true), "{bin}: {resp}");
    resp
}

#[test]
fn cc_sector_2kib_end_to_end() {
    if !params_dir().exists() {
        panic!("no params at {}; run scripts/fetch-params.sh 2048", params_dir().display());
    }
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let cache = d.join("cache");
    let unsealed = d.join("unsealed");
    let sealed = d.join("sealed");
    let ticket = "11".repeat(32);
    let seed = "22".repeat(32);

    let ap = ok("fm-ap", json!({
        "seal_proof": SEAL_2K, "cache_dir": cache, "unsealed_path": unsealed, "sealed_path": sealed,
    }));
    assert_eq!(ap["sector_size"], json!(2048));
    assert_eq!(std::fs::metadata(&unsealed).unwrap().len(), 2032);

    ok("fm-pc1", json!({
        "seal_proof": SEAL_2K, "miner_id": MINER, "sector_number": SECTOR, "ticket": ticket,
        "cache_dir": cache, "unsealed_path": unsealed, "sealed_path": sealed,
        "out_file": d.join("pc1.json"),
    }));
    // A pc1 stopped while it wrote the data tree leaves it half written, at
    // full size. Run again, pc1 builds it anew instead of reusing it.
    let tree_d = cache.join("sc-02-data-tree-d.dat");
    let len = std::fs::metadata(&tree_d).expect("pc1 wrote no tree-d").len();
    std::fs::write(&tree_d, vec![0; len as usize]).unwrap();
    ok("fm-pc1", json!({
        "seal_proof": SEAL_2K, "miner_id": MINER, "sector_number": SECTOR, "ticket": ticket,
        "cache_dir": cache, "unsealed_path": unsealed, "sealed_path": sealed,
        "out_file": d.join("pc1.json"),
    }));
    let pc2 = ok("fm-pc2", json!({
        "pc1_file": d.join("pc1.json"), "cache_dir": cache, "sealed_path": sealed,
    }));
    assert_eq!(pc2["comm_d"], ap["comm_d"], "CC CommD from ap and pc2 differ");

    ok("fm-c1", json!({
        "seal_proof": SEAL_2K, "miner_id": MINER, "sector_number": SECTOR, "ticket": ticket,
        "seed": seed, "comm_r": pc2["comm_r"], "comm_d": pc2["comm_d"],
        "cache_dir": cache, "sealed_path": sealed, "out_file": d.join("c1.json"),
    }));
    let c2 = ok("fm-c2", json!({
        "c1_file": d.join("c1.json"), "miner_id": MINER, "sector_number": SECTOR,
    }));
    assert_eq!(c2["verified"], json!(true));
    assert_eq!(c2["comm_r"], pc2["comm_r"]);

    let sectors = json!([{
        "sector_number": SECTOR, "comm_r": pc2["comm_r"], "cache_dir": cache, "sealed_path": sealed,
    }]);
    let rand = "ff".repeat(32); // exercises the PoSt randomness mask

    let w = ok("fm-wpost", json!({
        "post_proof": WINDOW_2K, "miner_id": MINER, "randomness": rand, "sectors": sectors,
    }));
    assert_eq!(w["proofs"][0]["post_proof"], json!(WINDOW_2K));

    let win = ok("fm-winpost", json!({
        "post_proof": WINNING_2K, "miner_id": MINER, "randomness": rand, "sectors": sectors,
    }));
    assert_eq!(win["proofs"][0]["post_proof"], json!(WINNING_2K));

    let chk = ok("fm-check", json!({
        "post_proof": WINDOW_2K, "miner_id": MINER, "sectors": sectors,
    }));
    assert_eq!(chk["sectors"][0]["ok"], json!(true), "{chk}");

    // A sector that can't be proven fails alone: the check itself succeeds
    // and says which one, next to the good one.
    let gone = d.join("gone");
    let chk = ok("fm-check", json!({
        "post_proof": WINDOW_2K, "miner_id": MINER, "sectors": [
            { "sector_number": SECTOR, "comm_r": pc2["comm_r"], "cache_dir": cache, "sealed_path": sealed },
            { "sector_number": 2, "comm_r": pc2["comm_r"], "cache_dir": gone, "sealed_path": gone.join("sealed") },
            { "sector_number": 3, "comm_r": pc2["comm_r"], "cache_dir": cache, "sealed_path": unsealed },
        ],
    }));
    assert_eq!(chk["sectors"][0], json!({ "sector_number": SECTOR, "ok": true }), "{chk}");
    for (i, n) in [(1, 2), (2, 3)] {
        let s = &chk["sectors"][i];
        assert_eq!(s["sector_number"], json!(n), "{chk}");
        assert_eq!(s["ok"], json!(false), "{chk}");
        assert!(!s["error"].as_str().unwrap().is_empty(), "{chk}");
    }

    // The same sector twice in a PoSt is refused, not proven once.
    let twice = json!([sectors[0], sectors[0]]);
    for (bin, post_proof) in [("fm-wpost", WINDOW_2K), ("fm-winpost", WINNING_2K)] {
        let (code, resp) = task(bin, json!({
            "post_proof": post_proof, "miner_id": MINER, "randomness": rand, "sectors": twice,
        }));
        assert_eq!(code, 1, "{bin}: {resp}");
        assert_eq!(resp["error"]["kind"], json!("bad_request"), "{bin}: {resp}");
    }

    ok("fm-finalize", json!({
        "cache_dir": cache, "delete_files": [unsealed, d.join("pc1.json"), d.join("c1.json")],
    }));
    assert!(!unsealed.exists());

    // A finalized sector must still be provable.
    ok("fm-wpost", json!({
        "post_proof": WINDOW_2K, "miner_id": MINER, "randomness": rand, "sectors": sectors,
    }));

    // A wrong CommR makes the sector faulty, reported with its number.
    let bad = json!([{
        "sector_number": SECTOR, "comm_r": "01".repeat(32), "cache_dir": cache, "sealed_path": sealed,
    }]);
    let (code, resp) = task("fm-wpost", json!({
        "post_proof": WINDOW_2K, "miner_id": MINER, "randomness": rand, "sectors": bad,
    }));
    assert_eq!(code, 1, "{resp}");
    assert_eq!(resp["ok"], json!(false));
    assert_eq!(resp["error"]["kind"], json!("faulty_sectors"), "{resp}");
    assert_eq!(resp["error"]["sectors"], json!([SECTOR]), "{resp}");

    // Snap Deals: put data into the finalized CC sector.
    let data = d.join("data");
    let staged = d.join("staged");
    let update = d.join("update");
    let update_cache = d.join("update-cache");
    let content: Vec<u8> = (0..300u32).map(|i| (i * 7 + 1) as u8).collect();
    std::fs::write(&data, &content).unwrap();

    let piece = ok("fm-piece", json!({
        "seal_proof": SEAL_2K, "source_path": data, "staged_path": staged,
    }));
    assert_eq!(piece["pieces"][0]["padded_size"], json!(512), "{piece}"); // 300 bytes need 508
    assert_eq!(piece["data_bytes"], json!(300));
    assert_ne!(piece["comm_d"], ap["comm_d"]);
    assert_eq!(std::fs::metadata(&staged).unwrap().len(), 2048);

    let enc = ok("fm-snap-encode", json!({
        "seal_proof": SEAL_2K, "sector_key_path": sealed, "sector_key_cache_dir": cache,
        "staged_path": staged, "update_path": update, "update_cache_dir": update_cache,
        "pieces": piece["pieces"],
    }));
    assert_eq!(enc["comm_d_new"], piece["comm_d"], "CommD from piece and encode differ");
    assert_ne!(enc["comm_r_new"], pc2["comm_r"]);

    let prove = json!({
        "seal_proof": SEAL_2K, "comm_r_old": pc2["comm_r"], "comm_r_new": enc["comm_r_new"],
        "comm_d_new": enc["comm_d_new"], "sector_key_path": sealed, "sector_key_cache_dir": cache,
        "update_path": update, "update_cache_dir": update_cache,
    });
    let p = ok("fm-snap-prove", prove);
    assert_eq!(p["verified"], json!(true));

    // PoSt now runs on the new replica with the new CommR ...
    let upgraded = json!([{
        "sector_number": SECTOR, "comm_r": enc["comm_r_new"],
        "cache_dir": update_cache, "sealed_path": update,
    }]);
    ok("fm-wpost", json!({
        "post_proof": WINDOW_2K, "miner_id": MINER, "randomness": rand, "sectors": upgraded,
    }));
    ok("fm-winpost", json!({
        "post_proof": WINNING_2K, "miner_id": MINER, "randomness": rand, "sectors": upgraded,
    }));
    // ... and the old replica no longer answers for it.
    let stale = json!([{
        "sector_number": SECTOR, "comm_r": enc["comm_r_new"], "cache_dir": cache, "sealed_path": sealed,
    }]);
    let (code, resp) = task("fm-wpost", json!({
        "post_proof": WINDOW_2K, "miner_id": MINER, "randomness": rand, "sectors": stale,
    }));
    assert_eq!(code, 1, "{resp}");

    // The upgraded sector stays provable without the sector key and once its
    // cache is trimmed.
    ok("fm-finalize", json!({ "cache_dir": update_cache, "delete_files": [sealed] }));
    std::fs::remove_dir_all(&cache).unwrap();
    assert!(!sealed.exists());
    let chk = ok("fm-check", json!({
        "post_proof": WINDOW_2K, "miner_id": MINER, "sectors": upgraded,
    }));
    assert_eq!(chk["sectors"][0]["ok"], json!(true), "{chk}");
    ok("fm-wpost", json!({
        "post_proof": WINDOW_2K, "miner_id": MINER, "randomness": rand, "sectors": upgraded,
    }));
    let mut left: Vec<String> = std::fs::read_dir(&update_cache)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    left.sort();
    eprintln!("update cache after finalize: {left:?}");
    assert!(!left.iter().any(|n| n.contains("tree-d")), "{left:?}");
}

/// A non-interactive PoRep sector: no seed goes in, C2 returns the SnarkPack
/// aggregate the chain takes in ProveCommitSectorsNI, and the sealed sector is
/// proven like any other. Needs the SRS file next to the 2KiB params.
#[test]
fn ni_sector_2kib_end_to_end() {
    const SEAL_NI_2K: i64 = 15; // StackedDrg2KiBV1_2_Feat_NiPoRep
    if !params_dir().join("v28-fil-inner-product-v1.srs").exists() {
        panic!("no SRS file in {}; run scripts/fetch-params.sh 2048", params_dir().display());
    }
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let cache = d.join("cache");
    let unsealed = d.join("unsealed");
    let sealed = d.join("sealed");
    let ticket = "11".repeat(32);

    let ap = ok("fm-ap", json!({
        "seal_proof": SEAL_NI_2K, "cache_dir": cache, "unsealed_path": unsealed, "sealed_path": sealed,
    }));
    assert_eq!(ap["sector_size"], json!(2048));
    ok("fm-pc1", json!({
        "seal_proof": SEAL_NI_2K, "miner_id": MINER, "sector_number": SECTOR, "ticket": ticket,
        "cache_dir": cache, "unsealed_path": unsealed, "sealed_path": sealed,
        "out_file": d.join("pc1.json"),
    }));
    let pc2 = ok("fm-pc2", json!({
        "pc1_file": d.join("pc1.json"), "cache_dir": cache, "sealed_path": sealed,
    }));
    assert_eq!(pc2["comm_d"], ap["comm_d"]);

    let c1 = json!({
        "seal_proof": SEAL_NI_2K, "miner_id": MINER, "sector_number": SECTOR, "ticket": ticket,
        "comm_r": pc2["comm_r"], "comm_d": pc2["comm_d"],
        "cache_dir": cache, "sealed_path": sealed, "out_file": d.join("c1.json"),
    });
    // A seed from the chain makes no sense here and is refused.
    let mut seeded = c1.clone();
    seeded["seed"] = json!("22".repeat(32));
    let (code, resp) = task("fm-c1", seeded);
    assert_eq!(code, 1, "{resp}");
    assert_eq!(resp["error"]["kind"], json!("bad_request"), "{resp}");

    ok("fm-c1", c1);
    let c2 = ok("fm-c2", json!({
        "c1_file": d.join("c1.json"), "miner_id": MINER, "sector_number": SECTOR,
    }));
    assert_eq!(c2["verified"], json!(true));
    assert_eq!(c2["comm_r"], pc2["comm_r"]);
    assert_eq!(c2["seed"], json!("01".repeat(32)), "the seed the miner actor verifies with");

    ok("fm-finalize", json!({
        "cache_dir": cache, "delete_files": [unsealed, d.join("pc1.json"), d.join("c1.json")],
    }));
    let sectors = json!([{
        "sector_number": SECTOR, "comm_r": pc2["comm_r"], "cache_dir": cache, "sealed_path": sealed,
    }]);
    let rand = "ff".repeat(32);
    ok("fm-wpost", json!({
        "post_proof": WINDOW_2K, "miner_id": MINER, "randomness": rand, "sectors": sectors,
    }));
    ok("fm-winpost", json!({
        "post_proof": WINNING_2K, "miner_id": MINER, "randomness": rand, "sectors": sectors,
    }));

    // An interactive sector still needs its seed.
    let (code, resp) = task("fm-c1", json!({
        "seal_proof": SEAL_2K, "miner_id": MINER, "sector_number": SECTOR, "ticket": ticket,
        "comm_r": pc2["comm_r"], "comm_d": pc2["comm_d"],
        "cache_dir": cache, "sealed_path": sealed, "out_file": d.join("c1.json"),
    }));
    assert_eq!(code, 1, "{resp}");
    assert_eq!(resp["error"]["kind"], json!("bad_request"), "{resp}");
}

/// Runs a task that must be refused and returns the error's kind and message.
fn refused(bin: &str, req: Value) -> (String, String) {
    let (code, resp) = task(bin, req);
    assert_eq!(code, 1, "{bin}: {resp}");
    assert_eq!(resp["ok"], json!(false), "{bin}: {resp}");
    let field = |name: &str| resp["error"][name].as_str().unwrap_or_default().to_string();
    (field("kind"), field("message"))
}

fn names(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

// The tests from here on need no proof params.

#[test]
fn rejects_bad_requests() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let ap = |seal_proof: i64| {
        json!({
            "seal_proof": seal_proof, "cache_dir": d.join("cache"),
            "unsealed_path": d.join("unsealed"), "sealed_path": d.join("sealed"),
        })
    };

    // A proof type that isn't supported (12 is synthetic PoRep), in an
    // otherwise complete request, and nothing is created for it.
    let (kind, msg) = refused("fm-ap", ap(12));
    assert_eq!(kind, "bad_request", "{msg}");
    assert!(msg.contains("unsupported seal proof type 12"), "{msg}");
    assert_eq!(names(d), Vec::<String>::new());

    let sector = json!({
        "sector_number": SECTOR, "comm_r": "01".repeat(32),
        "cache_dir": d.join("cache"), "sealed_path": d.join("sealed"),
    });
    let post = |post_proof: i64, sectors: Value| {
        json!({ "post_proof": post_proof, "miner_id": MINER, "randomness": "00".repeat(32), "sectors": sectors })
    };
    // 7 is Window PoSt V1, 99 nothing at all.
    for (bin, post_proof) in [("fm-wpost", 7), ("fm-winpost", 99), ("fm-check", 7)] {
        let (kind, msg) = refused(bin, post(post_proof, json!([sector])));
        assert_eq!(kind, "bad_request", "{bin}: {msg}");
        assert!(msg.contains("unsupported PoSt proof type"), "{bin}: {msg}");
    }

    // Snap Deals on an NI-PoRep sector: there is no update proof type, and
    // the cache of an earlier attempt is not cleared before that is noticed.
    let update_cache = d.join("update-cache");
    std::fs::create_dir(&update_cache).unwrap();
    std::fs::write(update_cache.join("keep"), b"k").unwrap();
    let snap = json!({
        "seal_proof": 15, "sector_key_path": d.join("sealed"), "sector_key_cache_dir": d.join("cache"),
        "update_path": d.join("update"), "update_cache_dir": update_cache,
    });
    let mut encode = snap.clone();
    encode["staged_path"] = json!(d.join("staged"));
    encode["pieces"] = json!([{ "commitment": "01".repeat(32), "padded_size": 2048 }]);
    let mut prove = snap.clone();
    for c in ["comm_r_old", "comm_r_new", "comm_d_new"] {
        prove[c] = json!("01".repeat(32));
    }
    for (bin, req) in [("fm-snap-encode", encode), ("fm-snap-prove", prove)] {
        let (kind, msg) = refused(bin, req);
        assert_eq!(kind, "bad_request", "{bin}: {msg}");
        assert!(msg.contains("no update proof type"), "{bin}: {msg}");
    }
    assert_eq!(names(d), ["update-cache"]);
    assert_eq!(names(&update_cache), ["keep"]);

    // A field the binary doesn't know is refused, at the top level and in a
    // sector, before anything is done.
    let mut req = ap(SEAL_2K);
    req["sealed_file"] = json!(d.join("sealed"));
    let (kind, msg) = refused("fm-ap", req);
    assert_eq!(kind, "bad_request", "{msg}");
    assert!(msg.contains("unknown field `sealed_file`"), "{msg}");
    assert_eq!(names(d), ["update-cache"]);
    let mut extra = sector.clone();
    extra["update"] = json!(true);
    for (bin, post_proof) in [("fm-wpost", WINDOW_2K), ("fm-winpost", WINNING_2K), ("fm-check", WINDOW_2K)] {
        let (kind, msg) = refused(bin, post(post_proof, json!([extra])));
        assert_eq!(kind, "bad_request", "{bin}: {msg}");
        assert!(msg.contains("unknown field `update`"), "{bin}: {msg}");
    }
    let (kind, msg) = refused("fm-finalize", json!({ "cache_dir": d.join("cache"), "delete": [d.join("x")] }));
    assert_eq!(kind, "bad_request", "{msg}");
    assert!(msg.contains("unknown field `delete`"), "{msg}");

    // A sector listed twice.
    for (bin, post_proof) in [("fm-wpost", WINDOW_2K), ("fm-winpost", WINNING_2K)] {
        let (kind, msg) = refused(bin, post(post_proof, json!([sector, sector])));
        assert_eq!(kind, "bad_request", "{bin}: {msg}");
        assert!(msg.contains("more than once"), "{bin}: {msg}");
    }

    // A file larger than the sector's 2032 bytes of data is refused.
    let big = d.join("big");
    std::fs::write(&big, vec![1u8; 2033]).unwrap();
    let (kind, msg) = refused("fm-piece", json!({
        "seal_proof": SEAL_2K, "source_path": big, "staged_path": d.join("staged"),
    }));
    assert_eq!(kind, "too_large", "{msg}");
    assert_eq!(names(d), ["big", "update-cache"]);

    let (kind, msg) = refused("fm-wpost", post(WINNING_2K, json!([])));
    assert_eq!(kind, "bad_request", "{msg}");
}

/// An output that is one of the inputs would destroy it: refused, and the
/// input is still there afterwards.
#[test]
fn refuses_to_overwrite_its_inputs() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let same = |bin: &str, req: Value| {
        let (kind, msg) = refused(bin, req);
        assert_eq!(kind, "bad_request", "{bin}: {msg}");
        assert!(msg.contains("the same file") || msg.contains("gets emptied"), "{bin}: {msg}");
    };

    same("fm-ap", json!({
        "seal_proof": SEAL_2K, "cache_dir": d.join("ap-cache"),
        "unsealed_path": d.join("sector"), "sealed_path": d.join("sector"),
    }));
    assert_eq!(names(d), Vec::<String>::new());

    // fm-piece: the same path, another spelling of it, a symlink, a hard link.
    let data = d.join("data");
    let content = vec![5u8; 300];
    std::fs::write(&data, &content).unwrap();
    std::fs::create_dir(d.join("sub")).unwrap();
    std::os::unix::fs::symlink(&data, d.join("soft")).unwrap();
    std::fs::hard_link(&data, d.join("hard")).unwrap();
    for staged in ["data", "sub/../data", "soft", "hard"] {
        same("fm-piece", json!({ "seal_proof": SEAL_2K, "source_path": data, "staged_path": d.join(staged) }));
        assert_eq!(std::fs::read(&data).unwrap(), content, "{staged}");
    }
    // A failure while staging leaves neither a partial staged file nor the
    // temp file (here the staged path is taken by a directory) ...
    let (kind, msg) = refused("fm-piece", json!({
        "seal_proof": SEAL_2K, "source_path": data, "staged_path": d.join("sub"),
    }));
    assert_eq!(kind, "failed", "{msg}");
    assert_eq!(names(d), ["data", "hard", "soft", "sub"]);
    // ... and a staged file from before is replaced as a whole.
    let staged = d.join("staged");
    std::fs::write(&staged, vec![9u8; 5000]).unwrap();
    let piece = ok("fm-piece", json!({ "seal_proof": SEAL_2K, "source_path": data, "staged_path": staged }));
    assert_eq!(std::fs::metadata(&staged).unwrap().len(), 2048);
    assert_eq!(names(d), ["data", "hard", "soft", "staged", "sub"]);

    // fm-snap-encode clears update_cache_dir and truncates update_path.
    let cache = d.join("cache");
    let sealed = d.join("sealed");
    std::fs::create_dir(&cache).unwrap();
    std::fs::write(cache.join("p_aux"), b"p_aux").unwrap();
    std::fs::write(&sealed, vec![7u8; 2048]).unwrap();
    std::os::unix::fs::symlink(&cache, d.join("cache-link")).unwrap();
    let encode = |update: PathBuf, update_cache: PathBuf| {
        json!({
            "seal_proof": SEAL_2K, "sector_key_path": sealed, "sector_key_cache_dir": cache,
            "staged_path": staged, "update_path": update, "update_cache_dir": update_cache,
            "pieces": piece["pieces"],
        })
    };
    let fresh = (d.join("update"), d.join("update-cache"));
    for update in [&sealed, &staged, &d.join("sub/../sealed")] {
        same("fm-snap-encode", encode(update.clone(), fresh.1.clone()));
    }
    // The sector key's cache itself, through a symlink, or a directory above it.
    for update_cache in [&cache, &d.join("cache-link"), &d.to_path_buf()] {
        same("fm-snap-encode", encode(fresh.0.clone(), update_cache.clone()));
    }
    assert_eq!(std::fs::read(cache.join("p_aux")).unwrap(), b"p_aux");
    assert_eq!(std::fs::read(&sealed).unwrap(), vec![7u8; 2048]);
    assert_eq!(std::fs::metadata(&staged).unwrap().len(), 2048);
    assert!(!fresh.0.exists() && !fresh.1.exists());
}
