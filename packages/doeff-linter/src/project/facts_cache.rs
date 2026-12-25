//! Per-file facts cache.
//!
//! Even in a one-file run (the `--stdin --path` hook right after a write), the rules that need facts about the whole repo (DOEFF126's defk names and
//! DOEFF127 / 129 / 130's effect-inference world) read and re-parsed every Hy file in the repo, which was most of the CPU of one run
//! (measured by the #1022 instrument). For facts determined by one file's contents alone, the facts are placed on disk and
//! only changed files are re-parsed. The answer does not change (the same file contents give the same facts).
//!
//! There are two stores (each working tree used to rebuild everything and write about 3.4GB per hour to node-h's USB SSD):
//! - The facts themselves (`objects/<kind>.<form>/<first 2 chars of hash>/<rest>`): one fact per file, placed under a key determined by contents. The key is
//!   the linter's marker, the file's path from the root (`rel`), and the SHA-256 hash of the contents. Files with the same contents read the same fact even across working trees
//!   (no rebuild even when a checkout makes the mtime newer). Once placed, it is never rewritten (renamed from a temporary file).
//! - The per-root table (`<root dir>/<kind>.<form>.d/<chunk>`): file path -> size and mtime, and the fact key at that time. If the size and mtime are the same as before,
//!   the fact is looked up by the previous key without reading the contents (the quick check). If they differ, the key is rebuilt from the hash of the contents, and if the store has it, it is read.
//!
//! How the files are divided (by responsibility): this file = the public entry, the procedure for looking up one file, and the per-root table /
//! `store.rs` = the fact store (only here can the layout, keys, encoding, mtimes, and fact paths be made) / `sweep.rs` = the store's lifetime (cap, oldest first, vanished roots).
//! Only `sweep.rs` can delete facts (the lookup procedure does not delete: facts are shared across roots, so one root's table cannot decide that one is "not needed").
//!
//! Nothing may move a fact outside its key (the caller upholds this): a fact is determined only by the file's contents, `rel`, and the key the caller passes (`per_file_keyed`),
//! and does not read the root's absolute path or settings. For kinds whose values hold the root's absolute path (the Hy index, signature facts), the stored value does not contain a path (`rel`
//! equivalent or empty), and after reading, the caller attaches the current root's path with `bind`; if a working tree's path stayed in the store, a fact read by another working tree would
//! point at another working tree's files. This promise does not rely on the caller's memory; the place that stores it watches (`store::LeakGuard`: if the current root's absolute path is in the value,
//! it does not store it but rebuilds it, and tells stderr just once).
//!
//! The overall marker: the linter's own binary size and mtime, the version, and the kind of fact. If the linter is rebuilt, the key changes and everything is rebuilt
//! (since how facts are collected may have changed). Facts under an old marker are never read and are deleted by the cap cleanup.
//!
//! The store's root is `$DOEFF_LINTER_CACHE_DIR`, or if absent `$XDG_CACHE_HOME/doeff-linter`, or if absent `~/.cache/doeff-linter`. Under the root,
//! a dir named by the hash of the root's path holds the table, split into SHARDS chunks (`00` onward) decided by the file's path.
//! The root's dir records the root's absolute path (`root.path`), and every hour the store is scanned and dirs whose recorded root no longer exists are deleted
//! (`tend_roots`; dirs with no record are not deleted).
//! Only changed chunks are written for the table (chunks whose rows changed, or chunks containing a vanished file). A run right after changing one file used to rewrite the whole repo's facts
//! (about 0.35 seconds on node-h). Reading reads all chunks together. The previous forms (facts inside chunks, and
//! the one-file form) are not read: an unreadable chunk is treated as absent and is only rebuilt, so the answer does not change.
//! Writes rename from a temporary file (so concurrent hooks do not corrupt each other: the later writer just wins, and both are correct facts).
//! If `DOEFF_LINTER_NO_CACHE` is set, nothing is read or written. Unreadable or broken chunks and facts are treated as absent (that file's facts are re-parsed;
//! the answer does not change).
//!
//! There are two forms of facts: the default is JSON (`<kind>.json`). Large kinds, such as the whole repo's Hy index, are placed in binary without field names (bincode,
//! `<kind>.bin`; `per_file_compact`; JSON was 147MB on agora's main line and took 1.2 seconds to read).
//! The binary form's spelling is just the sequence of the value's fields, so the caller upholds that the value type's serde form never emits or omits a field depending on the value
//! (that is, it has no `skip_serializing_if`). The table is binary regardless of form.

use rayon::prelude::*;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

mod answers;
mod store;
mod sweep;

use super::batch_memo::{MemoKey, Reads};
use super::file_stamp::{self, stamp_of, Stamp};
use store::{object_key, read_object, write_object, Format, LeakGuard, ObjectKey, OBJECTS_DIR};
use sweep::{note_object_bytes, tend_roots};

pub use answers::Answers;
pub use sweep::{mark_units, mark_used, run_handed_sweep, SWEEP_COMMAND, SWEEP_INLINE_ENV, UNIT_LOCK};

const NO_CACHE_ENV: &str = "DOEFF_LINTER_NO_CACHE";
const DIR_ENV: &str = "DOEFF_LINTER_CACHE_DIR";
/// Number of table chunks per kind (header comment): rewriting after one file's change touches about 1/SHARDS, and a read opens SHARDS per kind.
const SHARDS: usize = 16;
/// On-disk format version of the shared `objects/` store. If `objects/format-version` exists with a different value, the cache is bypassed with a stderr notice before reading.
const CACHE_FORMAT_VERSION: &str = "1";
const FORMAT_VERSION_FILE: &str = "format-version";

/// The chunk that holds a file's path from the root (FNV-1a: the same answer across runs and builds).
fn shard_of(rel: &str) -> usize {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in rel.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    (hash % SHARDS as u64) as usize
}

/// From the kind's table store file (the one-file path of the previous form), the path of chunk n (`<store>.d/<n>`).
fn shard_path(file: &Path, n: usize) -> PathBuf {
    let name = file.file_name().and_then(|n| n.to_str()).unwrap_or("facts");
    file.with_file_name(format!("{name}.d")).join(format!("{n:02}"))
}

/// One row of the per-root table.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Row {
    rel: String,
    stamp: Stamp,
    /// None = a file with nothing to collect (e.g. it has no definitions at all); the absence is remembered too and not re-read.
    object: Option<ObjectKey>,
}

#[derive(Serialize, Deserialize)]
struct Index {
    identity: String,
    rows: Vec<Row>,
}

/// The shape of `Index` when writing (borrows rows without copying them; the spelling is the same as `Index`).
#[derive(Serialize)]
struct IndexRef<'a> {
    identity: &'a str,
    rows: &'a [&'a Row],
}

/// Whether `commit` is a clean git commit (neither empty, `unknown`, nor `+dirty`).
fn is_clean_commit(commit: &str) -> bool {
    !commit.is_empty() && commit != "unknown" && !commit.contains("+dirty")
}

/// Computes the lowercase hex SHA-256 of a file by streaming in 64 KiB chunks.
fn sha256_file_hex(path: &Path) -> std::io::Result<String> {
    let mut file = std::fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hasher.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

/// Binary key derived from `build_commit` (when clean) or the SHA-256 of the binary contents at `exe_path` (when `unknown` or `+dirty`).
/// Independent of the binary's path and `mtime_ns`, so identical binaries placed in different venvs/worktrees share `objects/`.
fn binary_key_for(build_commit: &str, exe_path: Option<&Path>) -> String {
    if is_clean_commit(build_commit) {
        return format!("commit-{build_commit}");
    }
    if let Some(path) = exe_path {
        match sha256_file_hex(path) {
            Ok(hex) => return format!("sha256-{hex}"),
            Err(err) => {
                warn_fallback_once(
                    &format!("exe-hash:{}", path.display()),
                    &format!("could not hash binary {} ({err}); using unknown identity", path.display()),
                );
            }
        }
    }
    "unknown".to_string()
}

/// Process-wide cached binary key (computed at most once per process).
fn binary_key() -> &'static str {
    static KEY: OnceLock<String> = OnceLock::new();
    KEY.get_or_init(|| binary_key_for(crate::build_info::BUILD_COMMIT, std::env::current_exe().ok().as_deref()))
}

/// The linter's own marker (format version, crate version, clean commit or binary content SHA-256) and the kind of fact.
fn identity(kind: &str) -> String {
    format!("{kind}/v{CACHE_FORMAT_VERSION}/{}/{}", env!("CARGO_PKG_VERSION"), binary_key())
}

/// Computes a deterministic SHA-256 hex digest of any serializable rule/group configuration for use as a `per_file_*_keyed` key.
pub fn hash_key<T: Serialize>(value: &T) -> String {
    let bytes = serde_json::to_vec(value).unwrap_or_default();
    let digest = Sha256::digest(&bytes);
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

/// Emits a single-line notice to stderr when falling back away from the cache (regardless of `DOEFF_LINTER_TIMING`), at most once per `dedup_key` per process.
fn warn_fallback_once(dedup_key: &str, reason: &str) {
    static WARNED: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();
    let set = WARNED.get_or_init(|| Mutex::new(HashSet::new()));
    let mut guard = set.lock().unwrap_or_else(|e| e.into_inner());
    if guard.insert(dedup_key.to_string()) {
        eprintln!("doeff-linter: facts cache: {reason}");
    }
}

/// The store of one kind: the per-root table (the one-file path of the previous form; chunks are `shard_path`) and the dir of facts shared across roots.
struct Place {
    index: PathBuf,
    objects: PathBuf,
    /// A watch that no value holding the root's absolute path is stored (`store::LeakGuard`).
    guard: LeakGuard,
}

fn non_empty_env(name: &str) -> Option<PathBuf> {
    std::env::var_os(name).filter(|v| !v.is_empty()).map(PathBuf::from)
}

/// The store's root (header comment: `$DOEFF_LINTER_CACHE_DIR`, `$XDG_CACHE_HOME/doeff-linter`, `~/.cache/doeff-linter`, in that order).
/// None if `DOEFF_LINTER_NO_CACHE` is set. Every dir directly under the root is subject to the cap cleanup (sweep_over_cap); a store outside the root's dirs
/// (the commit hook's result for the HEAD tree) also falls under the same cap if it places a dir directly under the root and sets the `used` marker (mark_used).
/// The fact store `objects` is not deleted per dir; facts are deleted one by one, oldest last-used time first.
pub fn cache_base() -> Option<PathBuf> {
    if std::env::var_os(NO_CACHE_ENV).is_some() {
        return None;
    }
    non_empty_env(DIR_ENV)
        .or_else(|| non_empty_env("XDG_CACHE_HOME").map(|d| d.join("doeff-linter")))
        .or_else(|| non_empty_env("HOME").map(|h| h.join(".cache").join("doeff-linter")))
}

/// Resolves the cache base directory, emitting a 1-line stderr notice if caching was not explicitly disabled (`DOEFF_LINTER_NO_CACHE`) but no cache directory is available.
fn cache_base_or_warn() -> Option<PathBuf> {
    if std::env::var_os(NO_CACHE_ENV).is_some() {
        return None;
    }
    if let Some(raw) = std::env::var_os(DIR_ENV) {
        if raw.is_empty() {
            warn_fallback_once("empty-cache-dir", "DOEFF_LINTER_CACHE_DIR is empty; reading all files without cache");
            return None;
        }
        return Some(PathBuf::from(raw));
    }
    if let Some(xdg) = non_empty_env("XDG_CACHE_HOME") {
        return Some(xdg.join("doeff-linter"));
    }
    if let Some(home) = non_empty_env("HOME") {
        return Some(home.join(".cache").join("doeff-linter"));
    }
    warn_fallback_once(
        "unset-cache-dir",
        "no cache directory configured (DOEFF_LINTER_CACHE_DIR, XDG_CACHE_HOME, and HOME are unset); reading all files without cache",
    );
    None
}

/// Ensures `base/objects` and `root_dir` exist and are writable, and checks `objects/format-version` before reading any files.
/// Returns `Err(reason)` if the cache cannot be used (unwritable or incompatible format version).
fn prepare_cache_dirs(base: &Path, root_dir: &Path) -> Result<(), String> {
    static PREPARE_LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    static PROBE_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let _guard = PREPARE_LOCK.get_or_init(|| Mutex::new(())).lock().unwrap_or_else(|e| e.into_inner());
    let seq = PROBE_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let objects_root = base.join(OBJECTS_DIR);
    std::fs::create_dir_all(&objects_root).map_err(|e| format!("cache dir {} is not writable ({e})", base.display()))?;
    std::fs::create_dir_all(root_dir).map_err(|e| format!("cache root dir {} is not writable ({e})", root_dir.display()))?;
    // Verify writability via a short-lived probe file with a unique name (removed immediately so it leaves no file behind).
    let probe = objects_root.join(format!(".write-probe.{}.{seq}", std::process::id()));
    std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .open(&probe)
        .map_err(|e| format!("cache dir {} is not writable ({e})", base.display()))?;
    let _ = std::fs::remove_file(&probe);
    // Verify or initialize the format-version marker directly under `objects/` (ignored by sweep's min_depth(2) listing).
    let version_file = objects_root.join(FORMAT_VERSION_FILE);
    if version_file.exists() {
        let found = std::fs::read_to_string(&version_file)
            .map_err(|e| format!("cannot read cache format version {} ({e})", version_file.display()))?;
        if found.trim() != CACHE_FORMAT_VERSION {
            return Err(format!(
                "objects format version mismatch in {} (found {:?}, expected {:?})",
                version_file.display(),
                found.trim(),
                CACHE_FORMAT_VERSION
            ));
        }
    } else {
        let tmp = objects_root.join(format!(".{FORMAT_VERSION_FILE}.{}.{seq}.tmp", std::process::id()));
        std::fs::write(&tmp, format!("{CACHE_FORMAT_VERSION}\n"))
            .and_then(|()| std::fs::rename(&tmp, &version_file))
            .map_err(|e| {
                let _ = std::fs::remove_file(&tmp);
                format!("cannot write cache format version {} ({e})", version_file.display())
            })?;
    }
    Ok(())
}

#[cfg(test)]
thread_local! {
    static TEST_CACHE_DIR: std::cell::RefCell<Option<Option<PathBuf>>> = const { std::cell::RefCell::new(None) };
}

/// Runs `f` with an explicit cache directory in unit tests (bypassing `cfg!(test)`'s default disabling without mutating global env vars).
#[cfg(test)]
pub(crate) fn with_cache_dir_for_test<R>(dir: Option<&Path>, f: impl FnOnce() -> R) -> R {
    let prev = TEST_CACHE_DIR.with(|cell| cell.replace(Some(dir.map(Path::to_path_buf))));
    struct Reset(Option<Option<PathBuf>>);
    impl Drop for Reset {
        fn drop(&mut self) {
            TEST_CACHE_DIR.with(|cell| {
                cell.replace(self.0.take());
            });
        }
    }
    let _reset = Reset(prev);
    f()
}

fn place(root: &Path, kind: &str, format: Format) -> Option<Place> {
    #[cfg(test)]
    let base = {
        let override_dir = TEST_CACHE_DIR.with(|cell| cell.borrow().clone());
        match override_dir {
            None => return None,
            Some(None) => {
                warn_fallback_once(
                    "test-unset-cache-dir",
                    "no cache directory configured (DOEFF_LINTER_CACHE_DIR is absent); reading all files without cache",
                );
                return None;
            }
            Some(Some(path)) => path,
        }
    };
    #[cfg(not(test))]
    let base = cache_base_or_warn()?;

    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    root.hash(&mut hasher);
    let root_dir = base.join(format!("{:016x}", hasher.finish()));
    if let Err(reason) = prepare_cache_dirs(&base, &root_dir) {
        warn_fallback_once(&format!("prepare:{}", base.display()), &format!("{reason}; reading all files without cache"));
        return None;
    }
    crate::timing::timed("facts-cache.roots", || tend_roots(&base, &root_dir, root));
    let name = format!("{kind}.{}", format.extension());
    Some(Place { index: root_dir.join(&name), objects: base.join(OBJECTS_DIR).join(name), guard: LeakGuard::of(root) })
}

fn read_index_shard(file: &Path, identity: &str) -> (Vec<Row>, bool) {
    let Ok(bytes) = std::fs::read(file) else { return (Vec::new(), false) };
    match bincode::deserialize::<Index>(&bytes) {
        Ok(index) if index.identity == identity => (index.rows, false),
        Ok(_) => (Vec::new(), false),
        Err(_) => (Vec::new(), true),
    }
}

/// Reads all chunks together into one table (unreadable chunks and chunks with a different marker are treated as absent: that chunk's files are looked up again).
fn load_index(file: &Path, identity: &str) -> HashMap<String, Row> {
    let shards: Vec<(Vec<Row>, bool)> = (0..SHARDS).into_par_iter().map(|n| read_index_shard(&shard_path(file, n), identity)).collect();
    if shards.iter().any(|(_, corrupt)| *corrupt) {
        warn_fallback_once(
            &format!("corrupt-index:{}", file.display()),
            &format!("corrupt index shard under {}; rebuilding affected entries", file.display()),
        );
    }
    shards.into_iter().flat_map(|(rows, _)| rows).map(|row| (row.rel.clone(), row)).collect()
}

/// Writes one table chunk. If there are no rows, deletes the chunk's file (so no chunk of the previous form remains).
fn save_index_shard(file: &Path, identity: &str, rows: &[&Row]) {
    let Some(dir) = file.parent() else { return };
    if rows.is_empty() {
        let _ = std::fs::remove_file(file);
        return;
    }
    if std::fs::create_dir_all(dir).is_err() {
        return;
    }
    let Ok(bytes) = bincode::serialize(&IndexRef { identity, rows }) else { return };
    let tmp = dir.join(format!(".{}.{}.tmp", file.file_name().and_then(|n| n.to_str()).unwrap_or("facts"), std::process::id()));
    if std::fs::write(&tmp, bytes).is_ok() && std::fs::rename(&tmp, file).is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
}

/// Rebuilds, with `compute`, the facts of `files` (path from the root and absolute path) for only the changed files, and returns them (in `files` order;
/// files with nothing to collect are not included). `compute` must determine the fact from that file's contents and `rel` alone (it reads no other file and not the root's absolute path).
pub fn per_file<T, F>(root: &Path, kind: &str, files: &[(String, PathBuf)], compute: F) -> Vec<T>
where
    T: Clone + Send + Sync + Serialize + DeserializeOwned + 'static,
    F: Fn(&str, &Path) -> Option<T> + Sync,
{
    per_file_keyed(root, kind, "", files, compute)
}

/// Same as `per_file`, but for when the fact depends on `key` as well as the file's contents (if `key` changes, everything is rebuilt).
pub fn per_file_keyed<T, F>(root: &Path, kind: &str, key: &str, files: &[(String, PathBuf)], compute: F) -> Vec<T>
where
    T: Clone + Send + Sync + Serialize + DeserializeOwned + 'static,
    F: Fn(&str, &Path) -> Option<T> + Sync,
{
    per_file_at(place(root, kind, Format::Json).as_ref(), &format!("{}/{key}", identity(kind)), files, compute, kept, Format::Json)
}

/// Same as `per_file`, but `finish(fact, rel, absolute path)` turns each stored fact into the form the caller keeps (see `per_file_at`), e.g. one that says which file it is of.
pub fn per_file_finished<T, U, F, G>(root: &Path, kind: &str, files: &[(String, PathBuf)], compute: F, finish: G) -> Vec<U>
where
    T: Clone + Send + Sync + Serialize + DeserializeOwned + 'static,
    U: Send,
    F: Fn(&str, &Path) -> Option<T> + Sync,
    G: Fn(T, &str, &Path) -> U + Sync,
{
    per_file_at(place(root, kind, Format::Json).as_ref(), &format!("{}/", identity(kind)), files, compute, finish, Format::Json)
}

/// Same as `per_file_compact`, but for when the fact depends on `key` as well as the file's contents (e.g., hash of group definitions).
pub fn per_file_compact_keyed<T, F>(root: &Path, kind: &str, key: &str, files: &[(String, PathBuf)], compute: F) -> Vec<T>
where
    T: Clone + Send + Sync + Serialize + DeserializeOwned + 'static,
    F: Fn(&str, &Path) -> Option<T> + Sync,
{
    per_file_at(place(root, kind, Format::Compact).as_ref(), &format!("{}/{key}", identity(kind)), files, compute, kept, Format::Compact)
}

/// Binary form of `per_file_named` with a caller-supplied `key` (e.g., hash of group definitions).
pub fn per_file_compact_named_keyed<T, F>(root: &Path, kind: &str, key: &str, files: &[(String, PathBuf)], compute: F) -> Vec<T>
where
    T: Clone + Send + Sync + Serialize + DeserializeOwned + 'static,
    F: Fn(&str, &Path) -> Option<T> + Sync,
{
    per_file_named_at(place(root, kind, Format::Compact).as_ref(), &format!("{}/{key}", identity(kind)), files, compute, no_bind, Format::Compact)
}

/// Depending on `reach`, look up compact keyed facts with `per_file_compact_keyed` (whole) or `per_file_compact_named_keyed` (named).
pub fn per_file_compact_keyed_in<T, F>(reach: Reach, root: &Path, kind: &str, key: &str, files: &[(String, PathBuf)], compute: F) -> Vec<T>
where
    T: Clone + Send + Sync + Serialize + DeserializeOwned + 'static,
    F: Fn(&str, &Path) -> Option<T> + Sync,
{
    match reach {
        Reach::Whole => per_file_compact_keyed(root, kind, key, files, compute),
        Reach::Named => per_file_compact_named_keyed(root, kind, key, files, compute),
    }
}

/// Same as `per_file`, but the cache is placed in binary form without field names (header comment; for large kinds).
pub fn per_file_compact<T, F>(root: &Path, kind: &str, files: &[(String, PathBuf)], compute: F) -> Vec<T>
where
    T: Clone + Send + Sync + Serialize + DeserializeOwned + 'static,
    F: Fn(&str, &Path) -> Option<T> + Sync,
{
    per_file_compact_bound(root, kind, files, compute, no_bind)
}

/// Same as `per_file_compact`, but for kinds whose facts hold the root's absolute path. `compute` returns a fact without a path (a form with no root absolute path), and
/// before returning (both when read from the store and when built), attaches the current root's path with `bind(fact, rel, absolute path)`. The stored value is the form before `bind`
/// (header comment: if a working tree's path stayed in the store, another working tree would point at another working tree's files).
pub fn per_file_compact_bound<T, F, B>(root: &Path, kind: &str, files: &[(String, PathBuf)], compute: F, bind: B) -> Vec<T>
where
    T: Clone + Send + Sync + Serialize + DeserializeOwned + 'static,
    F: Fn(&str, &Path) -> Option<T> + Sync,
    B: Fn(&mut T, &str, &Path) + Sync,
{
    per_file_compact_finished(root, kind, files, compute, |mut value, rel, path| {
        bind(&mut value, rel, path);
        value
    })
}

/// Same as `per_file_compact_bound`, but `finish(fact, rel, absolute path)` both attaches the current root's path and turns the stored form into the form the caller
/// keeps, file by file as each is read (see `per_file_at`) — for a stored form that carries parts the kept form does not hold.
pub fn per_file_compact_finished<T, U, F, G>(root: &Path, kind: &str, files: &[(String, PathBuf)], compute: F, finish: G) -> Vec<U>
where
    T: Clone + Send + Sync + Serialize + DeserializeOwned + 'static,
    U: Send,
    F: Fn(&str, &Path) -> Option<T> + Sync,
    G: Fn(T, &str, &Path) -> U + Sync,
{
    per_file_at(place(root, kind, Format::Compact).as_ref(), &format!("{}/", identity(kind)), files, compute, finish, Format::Compact)
}

/// Same as `per_file_compact_finished`, keyed by a caller-supplied `key` (e.g. hash of raw catalog).
pub fn per_file_compact_keyed_finished<T, U, F, G>(root: &Path, kind: &str, key: &str, files: &[(String, PathBuf)], compute: F, finish: G) -> Vec<U>
where
    T: Clone + Send + Sync + Serialize + DeserializeOwned + 'static,
    U: Send,
    F: Fn(&str, &Path) -> Option<T> + Sync,
    G: Fn(T, &str, &Path) -> U + Sync,
{
    per_file_at(place(root, kind, Format::Compact).as_ref(), &format!("{}/{key}", identity(kind)), files, compute, finish, Format::Compact)
}

fn no_bind<T>(_value: &mut T, _rel: &str, _path: &Path) {}

fn kept<T>(value: T, _rel: &str, _path: &Path) -> T {
    value
}

/// The range over which facts are looked up: look up the whole repo's files through the table (a whole run), or look up a few files by the hash of their contents (a one-file run, `per_file_named`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reach {
    Whole,
    Named,
}

/// Depending on `reach`, look up with `per_file_keyed` (whole) or `per_file_named` (named), so that the caller holds only one way of building facts.
pub fn per_file_in<T, F>(reach: Reach, root: &Path, kind: &str, key: &str, files: &[(String, PathBuf)], compute: F) -> Vec<T>
where
    T: Clone + Send + Sync + Serialize + DeserializeOwned + 'static,
    F: Fn(&str, &Path) -> Option<T> + Sync,
{
    match reach {
        Reach::Whole => per_file_keyed(root, kind, key, files, compute),
        Reach::Named => per_file_named(root, kind, key, files, compute),
    }
}

/// `per_file_in` for a gate that judges many files: with shared `reads` the fact of a named file is built once however many files name it, the returned `Arc`s sharing that one value.
pub fn per_file_in_with<T, F>(reads: Reads<'_>, reach: Reach, root: &Path, kind: &str, key: &str, files: &[(String, PathBuf)], compute: F) -> Vec<Arc<T>>
where
    T: Clone + Send + Sync + Serialize + DeserializeOwned + 'static,
    F: Fn(&str, &Path) -> Option<T> + Sync,
{
    if matches!((reads, reach), (Reads::Alone, _) | (_, Reach::Whole)) {
        return per_file_in(reach, root, kind, key, files, compute).into_iter().map(Arc::new).collect();
    }
    let facts = NamedFacts::open(reads, root, kind, key);
    files.iter().filter_map(|(rel, path)| facts.of(rel, path, &compute)).collect()
}

/// The facts of one kind looked up one file at a time by the files' contents (the lookup of `per_file_named`). The cache dirs are prepared once, when it is opened, however many files are asked for.
pub struct NamedFacts<'a> {
    reads: Reads<'a>,
    identity: String,
    place: Option<Place>,
}

impl<'a> NamedFacts<'a> {
    /// Opens the facts of `kind` under `key`. The fact of a file is determined by `key` with the file's contents. With shared `reads` the fact of a file is built once however many files name it.
    pub fn open(reads: Reads<'a>, root: &Path, kind: &str, key: &str) -> Self {
        NamedFacts { reads, identity: format!("{}/{key}", identity(kind)), place: place(root, kind, Format::Json) }
    }

    /// The fact of the file `rel` (at `path`), built with `compute` when the store has none. None when the file has nothing to collect.
    pub fn of<T, F>(&self, rel: &str, path: &Path, compute: F) -> Option<Arc<T>>
    where
        T: Send + Sync + Serialize + DeserializeOwned + 'static,
        F: Fn(&str, &Path) -> Option<T>,
    {
        let built = || {
            let Some(place) = &self.place else { return compute(rel, path) };
            let (value, written, hit) = resolve_by_content(place, &self.identity, rel, path, &compute, Format::Json);
            answers::count(self.identity.split('/').next().unwrap_or("facts"), usize::from(hit), usize::from(!hit));
            note_object_bytes(written);
            value
        };
        remembered(self.reads, &self.identity, rel, path, || built().map(Arc::new))
    }
}

/// Looks up the same facts as `per_file_keyed`, for **only a few files** and without going through the table (a one-file run reads only the files the written file names).
/// It neither reads nor writes the whole repo's table (16 chunks per root, mtime comparison per file), and looks up facts by the hash of the file's contents (the store's facts use
/// the same keys as `per_file_keyed`: this reads facts a whole run stored, and a whole run reads facts stored here). It adds no rows to the table, so the next whole
/// run puts this file in the table again (the answer does not change). Returns in `files` order, excluding files with nothing to collect.
pub fn per_file_named<T, F>(root: &Path, kind: &str, key: &str, files: &[(String, PathBuf)], compute: F) -> Vec<T>
where
    T: Clone + Send + Sync + Serialize + DeserializeOwned + 'static,
    F: Fn(&str, &Path) -> Option<T> + Sync,
{
    per_file_named_at(place(root, kind, Format::Json).as_ref(), &format!("{}/{key}", identity(kind)), files, compute, no_bind, Format::Json)
}

/// The binary form of `per_file_named`, for kinds that hold the root's absolute path (the same promise as `per_file_compact_bound`: `compute` returns a fact without a path, and
/// before returning, `bind` attaches the current root's path).
pub fn per_file_compact_named_bound<T, F, B>(root: &Path, kind: &str, files: &[(String, PathBuf)], compute: F, bind: B) -> Vec<T>
where
    T: Clone + Send + Sync + Serialize + DeserializeOwned + 'static,
    F: Fn(&str, &Path) -> Option<T> + Sync,
    B: Fn(&mut T, &str, &Path) + Sync,
{
    per_file_named_at(place(root, kind, Format::Compact).as_ref(), &format!("{}/", identity(kind)), files, compute, bind, Format::Compact)
}

/// Looks up one file's fact by the hash of its contents (the half of `resolve` that does not use table rows). If the store has it, reads it; otherwise builds it with `compute` and stores it.
/// If the file changed between reading the contents and building, the key and the fact would disagree, so it is not stored (the answer is the file as of that time).
fn resolve_by_content<T, F>(place: &Place, identity: &str, rel: &str, path: &Path, compute: &F, format: Format) -> (Option<T>, u64, bool)
where
    T: Serialize + DeserializeOwned,
    F: Fn(&str, &Path) -> Option<T>,
{
    let Some(stamp) = stamp_of(path) else { return (None, 0, false) };
    let Ok(bytes) = std::fs::read(path) else { return (compute(rel, path), 0, false) };
    let digest = Sha256::digest(&bytes);
    drop(bytes);
    let key = object_key(&[identity.as_bytes(), rel.as_bytes(), digest.as_slice()]);
    if let Some(value) = read_object::<T>(&place.objects, &key, format) {
        return (Some(value), 0, true);
    }
    let value = compute(rel, path);
    if stamp_of(path) != Some(stamp) {
        return (value, 0, false);
    }
    let written = value.as_ref().map_or(0, |value| write_object(&place.objects, &key, value, format, &place.guard));
    (value, written, false)
}

/// `make()`, kept by the file's identity when the reads are shared, so a module that many of the files a gate judges import is parsed once.
fn remembered<R: Clone + Send + Sync + 'static>(reads: Reads<'_>, identity: &str, rel: &str, path: &Path, make: impl FnOnce() -> R) -> R {
    match file_stamp::stamp_of(path) {
        Some(stamp) => reads.once(|| MemoKey::FileFact { identity: identity.to_string(), rel: rel.to_string(), file: path.to_path_buf(), stamp }, make),
        None => make(),
    }
}

/// The body of `per_file_named`: takes the cache's store, marker, and form (store None = do not use the cache).
fn per_file_named_at<T, F, B>(place: Option<&Place>, identity: &str, files: &[(String, PathBuf)], compute: F, bind: B, format: Format) -> Vec<T>
where
    T: Clone + Send + Sync + Serialize + DeserializeOwned + 'static,
    F: Fn(&str, &Path) -> Option<T> + Sync,
    B: Fn(&mut T, &str, &Path) + Sync,
{
    let bound = |rel: &str, path: &Path, value: Option<T>| {
        value.map(|mut value| {
            bind(&mut value, rel, path);
            value
        })
    };
    let kind = identity.split('/').next().unwrap_or("facts");
    let Some(place) = place else {
        answers::count(kind, 0, files.len());
        return files.par_iter().filter_map(|(rel, path)| bound(rel, path, compute(rel, path))).collect();
    };
    let resolved: Vec<(Option<T>, u64, bool)> = crate::timing::timed("facts-cache.named", || {
        files.par_iter().map(|(rel, path)| resolve_by_content(place, identity, rel, path, &compute, format)).collect()
    });
    let hits = resolved.iter().filter(|(_, _, hit)| *hit).count();
    answers::count(kind, hits, resolved.len() - hits);
    note_object_bytes(resolved.iter().map(|(_, written, _)| *written).sum());
    files.iter().zip(resolved).filter_map(|((rel, path), (value, _, _))| bound(rel, path, value)).collect()
}

/// The form of `per_file_named` for **files whose contents have already been read**: it looks up the contents that a one-file run read while walking the repo's Hy, without re-reading from disk
/// (re-reading would add one more open and read per file). The store's key is the same as `per_file_keyed` (marker, `key`, `rel`, SHA-256 of contents), so a whole run reads
/// facts stored here and this reads facts a whole run stored. `contents` is a list of (path from the root, contents). The result is in `contents` order, and a file for which `compute` returned None is None
/// (not stored: since it does not go through the table, there is no row to remember a file with nothing to collect. When the caller wants it remembered with an empty fact, return `Some(empty)`).
pub fn per_file_content<T, F>(root: &Path, kind: &str, key: &str, contents: &[(&str, &str)], compute: F) -> Vec<Option<T>>
where
    T: Send + Sync + Serialize + DeserializeOwned,
    F: Fn(&str, &str) -> Option<T> + Sync,
{
    let place = place(root, kind, Format::Json);
    let identity = format!("{}/{key}", identity(kind));
    let resolved: Vec<(Option<T>, u64)> = contents
        .par_iter()
        .map(|(rel, source)| {
            let Some(place) = place.as_ref() else { return (compute(rel, source), 0) };
            let digest = Sha256::digest(source.as_bytes());
            let object = object_key(&[identity.as_bytes(), rel.as_bytes(), digest.as_slice()]);
            if let Some(value) = read_object::<T>(&place.objects, &object, Format::Json) {
                return (Some(value), 0);
            }
            let value = compute(rel, source);
            let written = value.as_ref().map_or(0, |value| write_object(&place.objects, &object, value, Format::Json, &place.guard));
            (value, written)
        })
        .collect();
    note_object_bytes(resolved.iter().map(|(_, written)| *written).sum());
    resolved.into_iter().map(|(value, _)| value).collect()
}

/// A fact store whose contents are decided by the git blob id: looks up facts that another working tree stored, without reading the contents.
/// Facts are stored as tables of (blob id, fact) per chunk (`blob_chunks`). The key is the linter's marker, the kind, and the chunk's name. The caller upholds that facts are determined by the blob's contents alone (neither `rel` nor the root is
/// read). The store and the cap cleanup are the same as for other facts.
pub struct BlobFacts {
    place: Place,
    identity: String,
}

impl BlobFacts {
    /// Opens the store of `kind` for `root`. None when the cache is not used (`DOEFF_LINTER_NO_CACHE`, tests).
    pub fn open(root: &Path, kind: &str) -> Option<BlobFacts> {
        Some(BlobFacts { place: place(root, kind, Format::Compact)?, identity: format!("{}/", identity(kind)) })
    }

    /// The key of a chunk's store (name `slot`: the caller decides it by the delimiters of the index order).
    fn slot_key(&self, slot: &str) -> ObjectKey {
        object_key(&[self.identity.as_bytes(), b"slot", slot.as_bytes()])
    }

    /// Reads the (blob id, fact) table of a chunk's store (None if absent or broken). Storing one fact per file would open as many store files as the repo's Hy count (about 4600) on a cold new working tree
    /// and wait on the disk, so facts are gathered into one file per chunk of the index order and looked up that way (`blob_chunks`).
    pub fn get_slot<T: DeserializeOwned>(&self, slot: &str) -> Option<Vec<([u8; 20], T)>> {
        read_object::<Vec<([u8; 20], T)>>(&self.place.objects, &self.slot_key(slot), Format::Compact)
    }

    /// Stores the table of a chunk's store again. Facts are determined by the blob's contents alone, so any row of the table, whenever it was stored, holds the same fact for the same blob. Within the store's facts,
    /// this is the only kind where the contents under the same key change (rows are added and rows of old versions drop out) (it renames from a temporary file, so a reader reads the whole previous or the whole next table).
    pub fn put_slot<T: Serialize>(&self, slot: &str, entries: &[([u8; 20], T)]) {
        note_object_bytes(write_object(&self.place.objects, &self.slot_key(slot), &entries, Format::Compact, &self.place.guard));
    }
}

/// Remembers one value under a key `key` that the caller built from its inputs (not per file: a value derived from the whole repo's facts, e.g. the fixed point of effect inference).
/// If the stored value's key equals `key`, reads it; otherwise (absent, broken, or the linter was rebuilt) builds it with `compute` and stores it. The answer does not change:
/// the caller upholds that the key covers all the inputs. Values are shared across roots (only values that do not hold the root's absolute path). The form is binary (bincode).
pub fn keyed_value<T, F>(root: &Path, kind: &str, key: u64, compute: F) -> T
where
    T: Serialize + DeserializeOwned,
    F: FnOnce() -> T,
{
    keyed_value_if(root, kind, key, || (compute(), true))
}

/// The form of `keyed_value` that stores only when allowed: `compute` returns the value and "whether it may be stored" (the caller drops, beforehand, values the store would refuse, such as a value
/// that holds the root's absolute path; when the store refuses, it tells stderr once, so a value known to be refused is not tried). A value not stored is also returned as the answer.
pub fn keyed_value_if<T, F>(root: &Path, kind: &str, key: u64, compute: F) -> T
where
    T: Serialize + DeserializeOwned,
    F: FnOnce() -> (T, bool),
{
    let Some(place) = place(root, kind, Format::Compact) else { return compute().0 };
    let identity = format!("{}/", identity(kind));
    let object = object_key(&[identity.as_bytes(), b"keyed-value", &key.to_le_bytes()]);
    let cached = crate::timing::timed("facts-cache.load", || read_object::<T>(&place.objects, &object, Format::Compact));
    if let Some(value) = cached {
        return value;
    }
    let (value, keep) = compute();
    if keep {
        let written = crate::timing::timed("facts-cache.save", || write_object(&place.objects, &object, &value, Format::Compact, &place.guard));
        note_object_bytes(written);
    }
    value
}

/// The result of looking up one file: the fact, the table row, whether to rewrite the table chunk, the bytes of any newly stored fact, and whether it was served from cache.
struct Resolved<T> {
    value: Option<T>,
    /// None = not remembered (an unreadable file, or a file that changed while being read).
    row: Option<Row>,
    changed: bool,
    written: u64,
    hit: bool,
}

/// Looks up one file's fact. If the table row's size and mtime equal the current ones, reads the fact by the row's key without reading the contents. Otherwise builds a key from the hash of the contents,
/// reads it if the store has it (a fact another working tree stored), and otherwise builds it with `compute` and stores it.
fn resolve<T, F>(place: &Place, identity: &str, rel: &str, path: &Path, cached: Option<&Row>, compute: &F, format: Format) -> Resolved<T>
where
    T: Serialize + DeserializeOwned,
    F: Fn(&str, &Path) -> Option<T>,
{
    let skipped = || Resolved { value: None, row: None, changed: cached.is_some(), written: 0, hit: false };
    let Some(stamp) = stamp_of(path) else { return skipped() };
    if let Some(row) = cached.filter(|row| row.stamp == stamp) {
        match &row.object {
            None => return Resolved { value: None, row: Some(row.clone()), changed: false, written: 0, hit: true },
            Some(key) => {
                if let Some(value) = read_object::<T>(&place.objects, key, format) {
                    return Resolved { value: Some(value), row: Some(row.clone()), changed: false, written: 0, hit: true };
                }
                // The fact is absent or broken (deleted by the cap cleanup): look it up again from the contents
            }
        }
    }
    let Ok(bytes) = std::fs::read(path) else {
        // An unreadable file is not remembered; only `compute`'s answer is returned (`compute` decides the answer for an unreadable file)
        return Resolved { value: compute(rel, path), row: None, changed: cached.is_some(), written: 0, hit: false };
    };
    let digest = Sha256::digest(&bytes);
    drop(bytes);
    let key = object_key(&[identity.as_bytes(), rel.as_bytes(), digest.as_slice()]);
    let (value, written, hit) = match read_object::<T>(&place.objects, &key, format) {
        Some(value) => (Some(value), 0, true),
        None => {
            let value = compute(rel, path);
            // If the file changed between reading the contents and building, the key and the fact would disagree, so it is not remembered (the answer is the file as of that time).
            if stamp_of(path) != Some(stamp) {
                return Resolved { value, row: None, changed: cached.is_some(), written: 0, hit: false };
            }
            let written = value.as_ref().map_or(0, |value| write_object(&place.objects, &key, value, format, &place.guard));
            (value, written, false)
        }
    };
    let row = Row { rel: rel.to_string(), stamp, object: value.is_some().then_some(key) };
    let changed = cached != Some(&row);
    Resolved { value, row: Some(row), changed, written, hit }
}

/// The body of `per_file`: takes the cache's store, marker, and form (store None = do not use the cache). Each fact is handed to `finish(fact, rel, absolute path)`
/// as soon as it is read or built, on the same thread, and only what `finish` returns is kept — so a fact's parts the caller does not keep are freed file by file
/// instead of living for every file of the repo until the end (the Hy index's cache form held about 300 MB of such parts for agora-controllers).
fn per_file_at<T, U, F, G>(place: Option<&Place>, identity: &str, files: &[(String, PathBuf)], compute: F, finish: G, format: Format) -> Vec<U>
where
    T: Clone + Send + Sync + Serialize + DeserializeOwned,
    U: Send,
    F: Fn(&str, &Path) -> Option<T> + Sync,
    G: Fn(T, &str, &Path) -> U + Sync,
{
    let kind = identity.split('/').next().unwrap_or("facts");
    let Some(place) = place else {
        answers::count(kind, 0, files.len());
        return files.par_iter().filter_map(|(rel, path)| compute(rel, path).map(|value| finish(value, rel, path))).collect();
    };
    let known: HashMap<String, Row> = crate::timing::timed("facts-cache.load", || load_index(&place.index, identity));
    let resolved: Vec<Resolved<U>> = crate::timing::timed("facts-cache.resolve", || {
        files
            .par_iter()
            .map(|(rel, path)| {
                let Resolved { value, row, changed, written, hit } = resolve(place, identity, rel, path, known.get(rel), &compute, format);
                Resolved { value: value.map(|value| finish(value, rel, path)), row, changed, written, hit }
            })
            .collect()
    });
    let hits = resolved.iter().filter(|r| r.hit).count();
    answers::count(kind, hits, resolved.len() - hits);
    note_object_bytes(resolved.iter().map(|r| r.written).sum());
    // Chunks to rewrite = the chunks of files whose rows changed, plus the chunks of files that were in the table but are now absent (vanished or unreadable).
    let mut dirty = [false; SHARDS];
    for ((rel, _), one) in files.iter().zip(&resolved) {
        if one.changed {
            dirty[shard_of(rel)] = true;
        }
    }
    let present: HashSet<&str> = resolved.iter().filter_map(|one| one.row.as_ref().map(|row| row.rel.as_str())).collect();
    for rel in known.keys().filter(|rel| !present.contains(rel.as_str())) {
        dirty[shard_of(rel)] = true;
    }
    if dirty.iter().any(|d| *d) {
        crate::timing::timed("facts-cache.save", || {
            let mut by_shard: Vec<Vec<&Row>> = (0..SHARDS).map(|_| Vec::new()).collect();
            for row in resolved.iter().filter_map(|one| one.row.as_ref()) {
                by_shard[shard_of(&row.rel)].push(row);
            }
            // The file of a chunk with no rows is deleted even if it is not a chunk to rewrite (so a chunk of the previous form does not remain without holding facts).
            by_shard
                .par_iter()
                .enumerate()
                .filter(|(n, rows)| dirty[*n] || rows.is_empty())
                .for_each(|(n, rows)| save_index_shard(&shard_path(&place.index, n), identity, rows));
            // The one-file form of the previous form is not read, so it is deleted (header comment: the store is only the cache the linter owns).
            let _ = std::fs::remove_file(&place.index);
        });
    }
    resolved.into_iter().filter_map(|one| one.value).collect()
}



#[cfg(test)]
mod tests {
    use super::*;
    use crate::place_program::place_program;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::SystemTime;

    /// The table of root `root` and the fact store shared across roots (`dir/objects`; the kind is `kind`).
    fn place_of(dir: &Path, root: &str, format: Format) -> Place {
        let name = format!("kind.{}", format.extension());
        Place { index: dir.join(root).join(&name), objects: dir.join(OBJECTS_DIR).join(name), guard: LeakGuard::of(dir) }
    }

    fn run(place: &Place, identity: &str, files: &[(String, PathBuf)], calls: &AtomicUsize, format: Format) -> Vec<String> {
        per_file_at(
            Some(place),
            identity,
            files,
            |_rel, path| {
                calls.fetch_add(1, Ordering::SeqCst);
                let text = std::fs::read_to_string(path).ok()?;
                (!text.is_empty()).then_some(text)
            },
            kept,
            format,
        )
    }

    /// Total size of the files under dir (including temporary files; counts the bytes stored).
    fn bytes_under(dir: &Path) -> u64 {
        walkdir::WalkDir::new(dir).into_iter().filter_map(Result::ok).filter(|e| e.file_type().is_file()).map(|e| e.metadata().unwrap().len()).sum()
    }

    fn set_mtime(path: &Path, at: SystemTime) {
        std::fs::File::open(path).unwrap().set_modified(at).unwrap();
    }

    /// Only changed files are re-read and the answer does not change; the same scenario regardless of form (JSON or binary).
    fn only_changed_files_are_read_again(format: Format) {
        let dir = tempfile::tempdir().unwrap();
        let (a, b, empty) = (dir.path().join("a.hy"), dir.path().join("b.hy"), dir.path().join("c.hy"));
        std::fs::write(&a, "(defk a [])").unwrap();
        std::fs::write(&b, "(defk b [])").unwrap();
        std::fs::write(&empty, "").unwrap();
        let files = vec![("a.hy".to_string(), a.clone()), ("b.hy".to_string(), b.clone()), ("c.hy".to_string(), empty)];
        let cache = place_of(dir.path(), "cache", format);
        let calls = AtomicUsize::new(0);
        let first = run(&cache, "v1", &files, &calls, format);
        assert_eq!(calls.swap(0, Ordering::SeqCst), 3);
        // If nothing changed, nothing is re-read and the answer is the same (files with nothing to collect are remembered too).
        assert_eq!(run(&cache, "v1", &files, &calls, format), first);
        assert_eq!(calls.swap(0, Ordering::SeqCst), 0);
        // If one file's contents change, only that file is re-read and the new fact is returned.
        std::fs::write(&b, "(defk b-changed [])").unwrap();
        assert_eq!(run(&cache, "v1", &files, &calls, format), vec!["(defk a [])".to_string(), "(defk b-changed [])".to_string()]);
        assert_eq!(calls.swap(0, Ordering::SeqCst), 1);
        // If the linter's marker changes, everything is re-read.
        run(&cache, "v2", &files, &calls, format);
        assert_eq!(calls.swap(0, Ordering::SeqCst), 3);
        // A vanished file remains in neither the answer nor the cache.
        std::fs::remove_file(&a).unwrap();
        assert_eq!(run(&cache, "v2", &files, &calls, format), vec!["(defk b-changed [])".to_string()]);
    }

    #[test]
    fn only_changed_files_are_read_again_and_the_answer_is_the_same() {
        only_changed_files_are_read_again(Format::Json);
    }

    #[test]
    fn the_compact_form_reads_only_changed_files_again_too() {
        only_changed_files_are_read_again(Format::Compact);
    }

    #[test]
    fn a_broken_index_or_fact_is_read_as_absent() {
        for (format, broken) in [(Format::Json, &b"{ not json"[..]), (Format::Compact, &b"\x01\x02"[..])] {
            let dir = tempfile::tempdir().unwrap();
            let a = dir.path().join("a.hy");
            std::fs::write(&a, "(defk a [])").unwrap();
            let files = vec![("a.hy".to_string(), a)];
            let cache = place_of(dir.path(), "cache", format);
            // A broken table chunk
            let shard = shard_path(&cache.index, shard_of("a.hy"));
            std::fs::create_dir_all(shard.parent().unwrap()).unwrap();
            std::fs::write(&shard, broken).unwrap();
            let calls = AtomicUsize::new(0);
            assert_eq!(run(&cache, "v1", &files, &calls, format), vec!["(defk a [])".to_string()]);
            assert_eq!(calls.swap(0, Ordering::SeqCst), 1);
            // A broken fact (the table is correct): rebuild only that file and store it again (the next run does not re-read it)
            let fact = walkdir::WalkDir::new(&cache.objects).into_iter().filter_map(Result::ok).find(|e| e.file_type().is_file()).unwrap();
            std::fs::write(fact.path(), broken).unwrap();
            assert_eq!(run(&cache, "v1", &files, &calls, format), vec!["(defk a [])".to_string()]);
            assert_eq!(calls.swap(0, Ordering::SeqCst), 1);
            assert_eq!(run(&cache, "v1", &files, &calls, format), vec!["(defk a [])".to_string()]);
            assert_eq!(calls.swap(0, Ordering::SeqCst), 0);
        }
    }

    /// When one file changes, the table rewritten is only that file's chunk; other chunks' files are not written (their mtime does not change).
    /// The chunk of a vanished file is rewritten too, and the one-file form of the previous form is deleted.
    #[test]
    fn only_the_shard_of_a_changed_file_is_written_again() {
        for format in [Format::Json, Format::Compact] {
            let dir = tempfile::tempdir().unwrap();
            // Pick two files in different chunks.
            let names: Vec<String> = (0..64).map(|i| format!("f{i}.hy")).collect();
            let first = names[0].clone();
            let other = names.iter().find(|n| shard_of(n) != shard_of(&first)).unwrap().clone();
            let files: Vec<(String, PathBuf)> = [&first, &other]
                .iter()
                .map(|n| {
                    let path = dir.path().join(n.as_str());
                    std::fs::write(&path, format!("(defk {n} [])")).unwrap();
                    (n.to_string(), path)
                })
                .collect();
            let cache = place_of(dir.path(), "cache", format);
            std::fs::create_dir_all(cache.index.parent().unwrap()).unwrap();
            std::fs::write(&cache.index, b"old single file").unwrap();
            let calls = AtomicUsize::new(0);
            run(&cache, "v1", &files, &calls, format);
            assert!(!cache.index.exists(), "the one-file form of the previous form remained");
            let modified = |n: &str| std::fs::metadata(shard_path(&cache.index, shard_of(n))).unwrap().modified().unwrap();
            let (first_at, other_at) = (modified(&first), modified(&other));
            std::thread::sleep(std::time::Duration::from_millis(20));
            std::fs::write(&files[0].1, "(defk changed [])").unwrap();
            assert_eq!(run(&cache, "v1", &files, &calls, format), vec!["(defk changed [])".to_string(), format!("(defk {other} [])")]);
            assert_ne!(modified(&first), first_at, "the changed file's chunk was not rewritten");
            assert_eq!(modified(&other), other_at, "even the chunk of an unchanged file was rewritten");
            // The chunk of a vanished file is rewritten (it is still gone when read back).
            std::thread::sleep(std::time::Duration::from_millis(20));
            std::fs::remove_file(&files[1].1).unwrap();
            assert_eq!(run(&cache, "v1", &files, &calls, format), vec!["(defk changed [])".to_string()]);
            assert!(!shard_path(&cache.index, shard_of(&other)).exists(), "the chunk file with no remaining rows remained");
        }
    }

    /// A file with the same contents and the same `rel` does not rebuild its fact even in another root (another working tree with a newer mtime); what is newly written is
    /// only the per-root table (no facts at all).
    #[test]
    fn a_second_root_with_the_same_contents_reads_the_facts_the_first_wrote() {
        for format in [Format::Json, Format::Compact] {
            let dir = tempfile::tempdir().unwrap();
            let cache_dir = dir.path().join("cache");
            let tree = |name: &str| -> Vec<(String, PathBuf)> {
                (0..24)
                    .map(|i| {
                        let path = dir.path().join(name).join(format!("m{i}.hy"));
                        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
                        std::fs::write(&path, format!("(defk m{i} [] {})", "(body x)".repeat(500))).unwrap();
                        (format!("m{i}.hy"), path)
                    })
                    .collect()
            };
            let (one, two) = (tree("one"), tree("two"));
            // The second tree has the same contents and only a different mtime (a working tree that was checked out again).
            for (_, path) in &two {
                set_mtime(path, SystemTime::now() + std::time::Duration::from_secs(5));
            }
            let calls = AtomicUsize::new(0);
            let first_place = place_of(&cache_dir, "root-one", format);
            let answer = run(&first_place, "v1", &one, &calls, format);
            assert_eq!(calls.swap(0, Ordering::SeqCst), 24);
            let written_first = bytes_under(&cache_dir);
            let objects_before = bytes_under(&first_place.objects);
            let second_place = place_of(&cache_dir, "root-two", format);
            assert_eq!(run(&second_place, "v1", &two, &calls, format), answer);
            assert_eq!(calls.swap(0, Ordering::SeqCst), 0, "rebuilt the fact of a file with the same contents");
            assert_eq!(bytes_under(&second_place.objects), objects_before, "stored a fact of the same contents again");
            let written_second = bytes_under(&cache_dir) - written_first;
            assert!(written_second * 10 < written_first, "the second root newly wrote {written_second} bytes, which is 10% or more of the first's {written_first}");
        }
    }

    /// A fact's key is the marker, `rel`, and the contents: if any differs, nothing is shared.
    #[test]
    fn facts_are_shared_only_for_the_same_name_contents_and_identity() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("x.hy");
        std::fs::write(&path, "(defk x [])").unwrap();
        let calls = AtomicUsize::new(0);
        let format = Format::Json;
        run(&place_of(dir.path(), "r1", format), "v1", &[("x.hy".to_string(), path.clone())], &calls, format);
        assert_eq!(calls.swap(0, Ordering::SeqCst), 1);
        // rel differs (the module name changes; a fact is determined by rel too)
        run(&place_of(dir.path(), "r2", format), "v1", &[("other/x.hy".to_string(), path.clone())], &calls, format);
        assert_eq!(calls.swap(0, Ordering::SeqCst), 1);
        // the marker differs (linter rebuilt, key)
        run(&place_of(dir.path(), "r3", format), "v2", &[("x.hy".to_string(), path.clone())], &calls, format);
        assert_eq!(calls.swap(0, Ordering::SeqCst), 1);
        // all the same: not re-read even from another root's table
        run(&place_of(dir.path(), "r4", format), "v1", &[("x.hy".to_string(), path)], &calls, format);
        assert_eq!(calls.swap(0, Ordering::SeqCst), 0);
    }

    /// A fact that holds the root's absolute path stores a value without a path and attaches the current root's path after reading: no working tree's path remains in the store,
    /// and when another working tree reads it, it points at its own files.
    #[test]
    fn a_bound_path_is_attached_after_reading_and_never_stored() {
        #[derive(Clone, Serialize, Deserialize, PartialEq, Debug)]
        struct Fact {
            path: String,
            text: String,
        }
        let dir = tempfile::tempdir().unwrap();
        let cache_dir = dir.path().join("cache");
        let format = Format::Compact;
        let tree = |name: &str| -> Vec<(String, PathBuf)> {
            let path = dir.path().join(name).join("a.hy");
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, "(defk a [])").unwrap();
            vec![("a.hy".to_string(), path)]
        };
        let read = |name: &str, files: &[(String, PathBuf)]| {
            per_file_at(
                Some(&place_of(&cache_dir, name, format)),
                "v1",
                files,
                |_rel, path| Some(Fact { path: String::new(), text: std::fs::read_to_string(path).ok()? }),
                |mut fact: Fact, _rel, path| {
                    fact.path = path.to_string_lossy().into_owned();
                    fact
                },
                format,
            )
        };
        let (one, two) = (tree("one"), tree("two"));
        let first = read("root-one", &one);
        assert_eq!(first[0].path, one[0].1.to_string_lossy());
        // The current root's path is attached to a fact read from the store (not rebuilt) too.
        let second = read("root-two", &two);
        assert_eq!(second[0].path, two[0].1.to_string_lossy());
        assert_eq!(second[0].text, "(defk a [])");
        let stored: Vec<u8> = walkdir::WalkDir::new(&cache_dir)
            .into_iter()
            .filter_map(Result::ok)
            .filter(|e| e.file_type().is_file())
            .flat_map(|e| std::fs::read(e.path()).unwrap())
            .collect();
        let dir_text = dir.path().to_string_lossy().into_owned();
        assert!(!stored.windows(dir_text.len()).any(|w| w == dir_text.as_bytes()), "the root's absolute path remained in the store");
    }

    /// Even if a new kind forgets bind and returns a value holding the root's absolute path as is, it is not stored (no working tree's path remains in the store).
    /// The answer stays the rebuilt value, and it is rebuilt every time. It does not rely only on kinds whose caller tests pass; the place that stores it watches (a candidate from blind B of the design verification).
    #[test]
    fn a_kind_that_forgot_to_unbind_the_root_path_is_computed_each_time_and_never_stored() {
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        let path = root.join("a.hy");
        std::fs::write(&path, "(defk a [])").unwrap();
        let files = vec![("a.hy".to_string(), path.clone())];
        let mut cache = place_of(&root.join("cache"), "root-one", Format::Compact);
        cache.guard = LeakGuard::of(&root);
        let calls = AtomicUsize::new(0);
        let leaking = |_rel: &str, path: &Path| {
            calls.fetch_add(1, Ordering::SeqCst);
            Some(path.to_string_lossy().into_owned())
        };
        let before = store::LEAKED.load(Ordering::Relaxed);
        for _ in 0..2 {
            let found = per_file_at(Some(&cache), "v1", &files, leaking, kept, Format::Compact);
            assert_eq!(found, vec![path.to_string_lossy().into_owned()], "the answer differs from the rebuilt value");
        }
        assert_eq!(calls.load(Ordering::SeqCst), 2, "stored a value holding the root's path, and did not rebuild on the second run");
        assert!(store::LEAKED.load(Ordering::Relaxed) >= before + 2);
        assert_eq!(bytes_under(&cache.objects), 0, "a value holding the root's path was stored in the store");
    }

    /// If the file changes between reading the contents and building the fact, the fact is neither stored nor remembered in the table (the next run looks it up again).
    #[test]
    fn a_file_changed_while_its_fact_is_made_is_not_remembered() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.hy");
        std::fs::write(&path, "(defk before [])").unwrap();
        let files = vec![("a.hy".to_string(), path.clone())];
        let cache = place_of(dir.path(), "cache", Format::Json);
        let racing = per_file_at(
            Some(&cache),
            "v1",
            &files,
            |_rel, path| {
                let seen = std::fs::read_to_string(path).ok();
                std::fs::write(path, "(defk after [])").unwrap();
                set_mtime(path, SystemTime::now() + std::time::Duration::from_secs(5));
                seen
            },
            kept,
            Format::Json,
        );
        assert_eq!(racing, vec!["(defk before [])".to_string()]);
        assert!(!cache.objects.exists(), "stored a disagreeing fact");
        let calls = AtomicUsize::new(0);
        assert_eq!(run(&cache, "v1", &files, &calls, Format::Json), vec!["(defk after [])".to_string()]);
        assert_eq!(calls.swap(0, Ordering::SeqCst), 1);
    }

    /// Reading an old fact makes its last-used time now (so the cap cleanup does not put a frequently read fact at the front of the oldest-first order).
    #[test]
    fn reading_an_old_fact_refreshes_its_last_used_time() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.hy");
        std::fs::write(&path, "(defk a [])").unwrap();
        let files = vec![("a.hy".to_string(), path)];
        let cache = place_of(dir.path(), "cache", Format::Json);
        let calls = AtomicUsize::new(0);
        run(&cache, "v1", &files, &calls, Format::Json);
        let fact = walkdir::WalkDir::new(&cache.objects).into_iter().filter_map(Result::ok).find(|e| e.file_type().is_file()).unwrap().into_path();
        let old = SystemTime::now() - std::time::Duration::from_secs(2 * store::OBJECT_TOUCH_SECONDS);
        set_mtime(&fact, old);
        run(&cache, "v1", &files, &calls, Format::Json);
        let age = SystemTime::now().duration_since(std::fs::metadata(&fact).unwrap().modified().unwrap()).unwrap();
        assert!(age.as_secs() < store::OBJECT_TOUCH_SECONDS, "the read fact's last-used time stayed old: {age:?}");
        assert_eq!(calls.load(Ordering::SeqCst), 1, "rebuilt although it was only read");
    }

    /// From the body of the file (before `#[cfg(test)]`), extracts only the statements without comments and end-of-line notes, so the name scan is not thrown off by names in explanatory text.
    fn code_of(source: &str) -> String {
        let body = source.split("#[cfg(test)]").next().unwrap_or("");
        body.lines().map(|line| line.split("//").next().unwrap_or("")).collect::<Vec<_>>().join("\n")
    }

    /// Names that code uses after `store::` (both `store::a` and `use store::{a, b as c}`).
    fn names_taken_from_store(code: &str) -> Vec<String> {
        let mut names = Vec::new();
        for (at, _) in code.match_indices("store::") {
            let rest = &code[at + "store::".len()..];
            if let Some(group) = rest.strip_prefix('{') {
                let inside = group.split('}').next().unwrap_or("");
                names.extend(inside.split(',').filter_map(|item| item.split_whitespace().next()).map(str::to_string));
            } else {
                names.push(rest.chars().take_while(|c| c.is_alphanumeric() || *c == '_').collect());
            }
        }
        names
    }

    /// Protects the knowledge owners with a name scan (a diff where the lookup procedure deletes shared facts passed all the checks it was shown).
    /// rustc cannot limit visibility among sibling modules (`pub(super)` is visible to both the parent and siblings), so this checks that files that are not the owner do not use the names.
    /// - What the lookup procedure (this file) uses from store is only the entrances that store and read facts by key. If it had the entrances that list and delete facts (`list`, `remove`), lifetime decisions would be in two places.
    /// - What cleanup (sweep) uses from store is only the entrances that list and delete facts, and the store's names. If it had the entrances that store, read, or make keys for facts, knowledge of the facts' contents would leak.
    /// - store holds no lifetime rules (cap, seconds a root counts as in use, interval between turns).
    /// Copying the exact same binary to another path with a different mtime must produce the same identity and hit the same objects/.
    #[test]
    fn copied_binary_with_different_mtime_shares_identity_and_hits_objects() {
        const PRINT_ENV: &str = "DOEFF_LINTER_TEST_PRINT_IDENTITY";
        if std::env::var_os(PRINT_ENV).is_some() {
            println!("IDENTITY={}", identity("hy-index"));
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let current = std::env::current_exe().unwrap();
        let bin_a = dir.path().join("venv_a").join("test_bin");
        let bin_b = dir.path().join("venv_b").join("test_bin");
        std::fs::create_dir_all(bin_a.parent().unwrap()).unwrap();
        std::fs::create_dir_all(bin_b.parent().unwrap()).unwrap();
        let binary = std::fs::read(&current).unwrap();
        place_program(&bin_a, &binary);
        place_program(&bin_b, &binary);
        set_mtime(&bin_b, SystemTime::now() + std::time::Duration::from_secs(120));

        let read_id = |bin: &Path| -> String {
            let out = std::process::Command::new(bin)
                .args(["--exact", "project::facts_cache::tests::copied_binary_with_different_mtime_shares_identity_and_hits_objects", "--nocapture"])
                .env(PRINT_ENV, "1")
                .output()
                .unwrap();
            assert!(out.status.success(), "child failed: {}", String::from_utf8_lossy(&out.stderr));
            String::from_utf8_lossy(&out.stdout)
                .lines()
                .find_map(|line| line.strip_prefix("IDENTITY=").map(str::to_string))
                .expect("missing IDENTITY= line")
        };
        let id_a = read_id(&bin_a);
        let id_b = read_id(&bin_b);
        assert_eq!(id_a, id_b, "copied identical binary at another path/mtime produced a different identity");

        // Verify that the shared objects/ cache hits when the second binary reads a second root with identical file content.
        let cache_dir = dir.path().join("cache");
        let tree_a = dir.path().join("tree_a/m.hy");
        let tree_b = dir.path().join("tree_b/m.hy");
        std::fs::create_dir_all(tree_a.parent().unwrap()).unwrap();
        std::fs::create_dir_all(tree_b.parent().unwrap()).unwrap();
        std::fs::write(&tree_a, "(defk m [] 1)").unwrap();
        std::fs::write(&tree_b, "(defk m [] 1)").unwrap();
        set_mtime(&tree_b, SystemTime::now() + std::time::Duration::from_secs(60));
        let calls = AtomicUsize::new(0);
        let ans_a = run(&place_of(&cache_dir, "root_a", Format::Compact), &id_a, &[("m.hy".to_string(), tree_a)], &calls, Format::Compact);
        assert_eq!(calls.swap(0, Ordering::SeqCst), 1);
        let ans_b = run(&place_of(&cache_dir, "root_b", Format::Compact), &id_b, &[("m.hy".to_string(), tree_b)], &calls, Format::Compact);
        assert_eq!(ans_b, ans_a);
        assert_eq!(calls.swap(0, Ordering::SeqCst), 0, "second binary missed objects/ written by first binary");
    }

    /// Clean BUILD_COMMIT uses commit hash directly; `unknown` and `+dirty` hash binary contents (SHA-256) independently of path/mtime.
    #[test]
    fn binary_key_uses_clean_commit_or_sha256_when_unknown_or_dirty() {
        let dir = tempfile::tempdir().unwrap();
        let a = dir.path().join("a/bin");
        let b = dir.path().join("b/bin");
        let c = dir.path().join("c/bin");
        for p in [&a, &b, &c] {
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        }
        std::fs::write(&a, b"binary-payload-1").unwrap();
        std::fs::write(&b, b"binary-payload-1").unwrap();
        std::fs::write(&c, b"binary-payload-2").unwrap();
        set_mtime(&b, SystemTime::now() + std::time::Duration::from_secs(300));

        // Clean commit: uses commit directly, independent of exe path/mtime/contents.
        assert_eq!(binary_key_for("25c58d658adf", Some(&a)), "commit-25c58d658adf");
        assert_eq!(binary_key_for("25c58d658adf", Some(&b)), "commit-25c58d658adf");
        assert_eq!(binary_key_for("25c58d658adf", None), "commit-25c58d658adf");

        // unknown / +dirty: hashes binary contents with SHA-256, independent of path/mtime, sensitive to content.
        for commit in ["unknown", "25c58d658adf+dirty"] {
            let ka = binary_key_for(commit, Some(&a));
            let kb = binary_key_for(commit, Some(&b));
            let kc = binary_key_for(commit, Some(&c));
            assert!(ka.starts_with("sha256-"), "expected sha256 key for {commit}, got {ka}");
            assert_eq!(ka, kb, "identical binary at another path/mtime must share sha256 key for {commit}");
            assert_ne!(ka, kc, "different binary contents must produce different sha256 key for {commit}");
        }
    }

    /// Unwritable cache directories and mismatched objects/format-version are rejected before reading any source files.
    #[test]
    fn prepare_cache_dirs_detects_unwritable_and_format_version_mismatch() {
        let dir = tempfile::tempdir().unwrap();
        let cache = dir.path().join("cache");
        let root_dir = cache.join("root");
        // Fresh cache initializes format-version cleanly.
        assert!(prepare_cache_dirs(&cache, &root_dir).is_ok());
        assert_eq!(std::fs::read_to_string(cache.join(OBJECTS_DIR).join(FORMAT_VERSION_FILE)).unwrap().trim(), CACHE_FORMAT_VERSION);

        // Wrong format version is rejected with a clear reason.
        std::fs::write(cache.join(OBJECTS_DIR).join(FORMAT_VERSION_FILE), "999\n").unwrap();
        let err = prepare_cache_dirs(&cache, &root_dir).unwrap_err();
        assert!(err.contains("format version mismatch"), "unexpected error: {err}");

        // Regular file in place of cache dir (unwritable) is rejected.
        let file_as_dir = dir.path().join("not-a-dir");
        std::fs::write(&file_as_dir, b"x").unwrap();
        let err = prepare_cache_dirs(&file_as_dir, &file_as_dir.join("root")).unwrap_err();
        assert!(err.contains("not writable"), "unexpected error: {err}");
    }

    #[test]
    fn each_file_uses_only_the_names_of_the_knowledge_it_owns() {
        let resolve = names_taken_from_store(&code_of(include_str!("facts_cache.rs")));
        let allowed_for_resolve = ["object_key", "read_object", "write_object", "Format", "LeakGuard", "ObjectKey", "OBJECTS_DIR"];
        assert!(!resolve.is_empty(), "the lookup procedure uses no name from store; the scan sees nothing");
        for name in &resolve {
            assert!(allowed_for_resolve.contains(&name.as_str()), "the lookup procedure uses store's {name}; the entrance that lists and deletes facts belongs to cleanup alone");
        }

        let sweep = names_taken_from_store(&code_of(include_str!("facts_cache/sweep.rs")));
        let allowed_for_sweep = ["self", "list", "remove", "OBJECTS_DIR"];
        assert!(sweep.iter().any(|name| name == "list") && sweep.iter().any(|name| name == "remove"), "cleanup does not list and delete facts; the scan sees nothing");
        for name in &sweep {
            assert!(allowed_for_sweep.contains(&name.as_str()), "cleanup uses store's {name}; the entrances that store, read, and make keys for facts belong to store and the lookup procedure");
        }

        let store = code_of(include_str!("facts_cache/store.rs"));
        for name in ["IN_USE_SECONDS", "DEFAULT_CAP_BYTES", "CAP_ENV", "cache_cap_bytes", "SWEEP_INTERVAL_SECONDS"] {
            assert!(!store.contains(name), "store holds the lifetime rule {name}; the cap and oldest-first order are decided by cleanup");
        }
    }
}
