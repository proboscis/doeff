//! `--fetch <registry>/<repo>@sha256:<digest>`: the binary a job runs is taken from an OCI registry's blob store by its digest, checked against
//! that digest, and placed at `<binaries dir>/<digest>` before the watcher starts it. The placed file is named by its own digest, so a file that
//! is already there and still checks is used as is (the registry is not called a second time).
//!
//! There is no fallback: a failed fetch, a digest that does not match, a file that cannot be executed and a limit that was passed each end the
//! watcher with a reason line and a non-zero status, and no job is started — never an older file, another source, or another interpreter.
//! Limits (numbers in this file): one fetch takes at most [`FETCH_SECONDS_LIMIT`] seconds and accepts at most [`FETCH_BYTES_LIMIT`] bytes.

use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crate::sha256::Sha256;

/// The most one fetch may take, from the first connection to the last byte (the answer after it is a failure, not a slow success).
pub const FETCH_SECONDS_LIMIT: u64 = 120;
/// The largest blob a fetch accepts (a longer announced length is refused at once; a longer body is cut off and refused).
pub const FETCH_BYTES_LIMIT: u64 = 256 * 1024 * 1024;

/// What a fetch is told to bring: the registry's address, the repository, and the blob's digest.
#[derive(Debug, Clone, PartialEq)]
pub struct BlobRef {
    /// `host` or `host:port` of a plain-http registry (a registry that needs TLS is refused: this process has no TLS stack).
    pub registry: String,
    pub repository: String,
    /// 64 lower-case hex digits.
    pub sha256: String,
}

impl BlobRef {
    /// Reads `<registry>/<repository>@sha256:<64 hex digits>`.
    pub fn parse(word: &str) -> Result<BlobRef, FetchError> {
        let bad = |why: &str| FetchError::BadRef(format!("{word:?}: {why}"));
        let (location, digest) = word.split_once("@sha256:").ok_or_else(|| bad("\"@sha256:<digest>\" is missing"))?;
        if digest.len() != 64 || !digest.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)) {
            return Err(bad("the digest is not 64 lower-case hex digits"));
        }
        if location.contains("://") {
            return Err(bad("write no scheme (the registry is plain http only)"));
        }
        let (registry, repository) = location.split_once('/').ok_or_else(|| bad("not of the form <registry>/<repository>"))?;
        let host = registry.split_once(':').map_or(registry, |(host, _)| host);
        let port_ok = registry.split_once(':').is_none_or(|(_, port)| port.parse::<u16>().is_ok_and(|p| p > 0));
        if host.is_empty() || !port_ok || repository.is_empty() || repository.split('/').any(|part| part.is_empty() || part == "..") {
            return Err(bad("the registry or the repository cannot be read"));
        }
        if !location.bytes().all(|b| b.is_ascii_alphanumeric() || b"-._:/".contains(&b)) {
            return Err(bad("the registry or the repository has a character that is not allowed"));
        }
        Ok(BlobRef { registry: registry.to_string(), repository: repository.to_string(), sha256: digest.to_string() })
    }

    /// The registry's path for the blob (OCI distribution: `GET /v2/<name>/blobs/<digest>`).
    pub fn path(&self) -> String {
        format!("/v2/{}/blobs/sha256:{}", self.repository, self.sha256)
    }
}

/// Why no job was started.
#[derive(Debug)]
pub enum FetchError {
    BadRef(String),
    /// The registry could not be reached, answered something else than the blob, or the connection broke.
    Transport(String),
    /// The fetch ran past [`FETCH_SECONDS_LIMIT`].
    TooSlow,
    /// The blob is longer than [`FETCH_BYTES_LIMIT`] (announced or received).
    TooLarge,
    /// The bytes received do not have the digest the job was declared with.
    DigestMismatch { wanted: String, got: String },
    /// The file is neither a program of this machine (ELF) nor a script with a `#!` line, or it lacks the execute bit.
    NotExecutable(PathBuf),
    /// The binaries directory or the file in it could not be written or read.
    Store(String),
}

impl fmt::Display for FetchError {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            FetchError::BadRef(why) => write!(out, "shim: cannot read the --fetch reference {why}"),
            FetchError::Transport(why) => write!(out, "shim: cannot fetch the binary: {why}"),
            FetchError::TooSlow => write!(out, "shim: the binary fetch passed its limit of {FETCH_SECONDS_LIMIT} seconds"),
            FetchError::TooLarge => write!(out, "shim: the binary passed its limit of {FETCH_BYTES_LIMIT} bytes"),
            FetchError::DigestMismatch { wanted, got } => {
                write!(out, "shim: the binary's sha256 differs from the declared one (declared {wanted}, received {got}); discarded, not placed")
            }
            FetchError::NotExecutable(path) => {
                write!(out, "shim: {} cannot be executed (neither ELF nor a #! line, or no execute permission)", path.display())
            }
            FetchError::Store(why) => write!(out, "shim: cannot use the binaries store: {why}"),
        }
    }
}

/// A source of blobs (the registry over http; a test's counting stand-in).
pub trait Blobs {
    /// Opens the blob's body: its announced length (if any) and a reader of the bytes. `deadline` is when the whole fetch must be over.
    fn open(&mut self, blob: &BlobRef, deadline: Instant) -> Result<(Option<u64>, Box<dyn Read>), FetchError>;
}

/// The two numbers of one fetch, given to [`placed`] so a test can use small ones.
#[derive(Debug, Clone, Copy)]
pub struct Limits {
    pub seconds: u64,
    pub bytes: u64,
}

pub const LIMITS: Limits = Limits { seconds: FETCH_SECONDS_LIMIT, bytes: FETCH_BYTES_LIMIT };

/// Whether the first bytes make a file a program (ELF) or a script (`#!`).
fn runs(head: &[u8]) -> bool {
    head.starts_with(b"\x7fELF") || head.starts_with(b"#!")
}

/// Hashes the file's bytes (None when it is longer than the limit) and tells whether it has the program's first bytes.
fn read_through(path: &Path, limit: u64) -> std::io::Result<Option<(String, bool)>> {
    let mut file = File::open(path)?;
    let mut digest = Sha256::new();
    let mut buffer = [0u8; 64 * 1024];
    let (mut total, mut head) = (0u64, Vec::new());
    loop {
        let n = file.read(&mut buffer)?;
        if n == 0 {
            break;
        }
        total += n as u64;
        if total > limit {
            return Ok(None);
        }
        if head.len() < 4 {
            head.extend_from_slice(&buffer[..n.min(4 - head.len())]);
        }
        digest.update(&buffer[..n]);
    }
    Ok(Some((digest.hex(), runs(&head))))
}

/// The partial file of a fetch: removed on drop unless it was placed.
struct Partial {
    path: PathBuf,
    placed: bool,
}

impl Drop for Partial {
    fn drop(&mut self) {
        if !self.placed {
            let _ = fs::remove_file(&self.path);
        }
    }
}

/// The path of the binary with the blob's digest, fetched and checked unless a file there already checks (then the source is not called).
pub fn placed(dir: &Path, blob: &BlobRef, source: &mut dyn Blobs, limits: Limits) -> Result<PathBuf, FetchError> {
    let store = |what: &str, error: std::io::Error| FetchError::Store(format!("{what} {}: {error}", dir.display()));
    let target = dir.join(&blob.sha256);
    if let Ok(Some((got, program))) = read_through(&target, limits.bytes) {
        if got == blob.sha256 {
            return if program && fs::metadata(&target).is_ok_and(|m| m.permissions().mode() & 0o111 != 0) {
                Ok(target)
            } else {
                Err(FetchError::NotExecutable(target))
            };
        }
        // A file with another content under this name is replaced by the fetch below (rename over it).
    }
    fs::create_dir_all(dir).map_err(|e| store("cannot create the store", e))?;
    let deadline = Instant::now() + Duration::from_secs(limits.seconds);
    let (announced, mut body) = source.open(blob, deadline)?;
    if announced.is_some_and(|length| length > limits.bytes) {
        return Err(FetchError::TooLarge);
    }
    let mut partial = Partial { path: dir.join(format!("{}.part.{}", blob.sha256, std::process::id())), placed: false };
    let mut file = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o755)
        .open(&partial.path)
        .map_err(|e| store("cannot write the store", e))?;
    let mut digest = Sha256::new();
    let mut buffer = [0u8; 64 * 1024];
    let (mut total, mut head) = (0u64, Vec::new());
    loop {
        if Instant::now() >= deadline {
            return Err(FetchError::TooSlow);
        }
        let n = match body.read(&mut buffer) {
            Ok(n) => n,
            Err(e) if matches!(e.kind(), std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock) => return Err(FetchError::TooSlow),
            Err(e) => return Err(FetchError::Transport(format!("the connection broke while reading: {e}"))),
        };
        if n == 0 {
            break;
        }
        total += n as u64;
        if total > limits.bytes {
            return Err(FetchError::TooLarge);
        }
        if head.len() < 4 {
            head.extend_from_slice(&buffer[..n.min(4 - head.len())]);
        }
        digest.update(&buffer[..n]);
        file.write_all(&buffer[..n]).map_err(|e| store("cannot write the store", e))?;
    }
    if let Some(length) = announced.filter(|length| *length != total) {
        return Err(FetchError::Transport(format!("announced {length} bytes but ended after {total} bytes")));
    }
    let got = digest.hex();
    if got != blob.sha256 {
        return Err(FetchError::DigestMismatch { wanted: blob.sha256.clone(), got });
    }
    if !runs(&head) {
        return Err(FetchError::NotExecutable(target));
    }
    file.sync_all().map_err(|e| store("cannot write the store", e))?;
    drop(file);
    fs::rename(&partial.path, &target).map_err(|e| store("cannot place into the store", e))?;
    partial.placed = true;
    Ok(target)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    /// A registry stand-in that counts its calls.
    struct Counting {
        calls: u32,
        body: Vec<u8>,
        announce: Option<u64>,
        broken: bool,
    }

    impl Counting {
        fn with(body: &[u8]) -> Counting {
            Counting { calls: 0, body: body.to_vec(), announce: Some(body.len() as u64), broken: false }
        }
    }

    impl Blobs for Counting {
        fn open(&mut self, _blob: &BlobRef, _deadline: Instant) -> Result<(Option<u64>, Box<dyn Read>), FetchError> {
            self.calls += 1;
            if self.broken {
                return Err(FetchError::Transport("the registry cannot be reached".into()));
            }
            Ok((self.announce, Box::new(Cursor::new(self.body.clone()))))
        }
    }

    fn digest_of(bytes: &[u8]) -> String {
        let mut digest = Sha256::new();
        digest.update(bytes);
        digest.hex()
    }

    fn blob_of(bytes: &[u8]) -> BlobRef {
        BlobRef::parse(&format!("registry.example:5000/jobs@sha256:{}", digest_of(bytes))).unwrap()
    }

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("doeff-watch-fetch-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let _ = fs::remove_file(&dir);
        dir
    }

    fn files_in(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(dir)
            .map(|entries| entries.filter_map(|e| Some(e.ok()?.file_name().to_string_lossy().into())).collect())
            .unwrap_or_default();
        names.sort();
        names
    }

    const PROGRAM: &[u8] = b"\x7fELF-pretend-program-bytes";

    #[test]
    fn the_reference_is_read_and_a_bad_one_is_refused_by_name() {
        let ok = BlobRef::parse(&format!("registry.example:5000/jobs@sha256:{}", "a".repeat(64))).unwrap();
        assert_eq!((ok.registry.as_str(), ok.repository.as_str()), ("registry.example:5000", "jobs"));
        assert_eq!(ok.path(), format!("/v2/jobs/blobs/sha256:{}", "a".repeat(64)));
        for bad in [
            "registry.example:5000/jobs".to_string(),
            format!("registry.example:5000/jobs@sha256:{}", "A".repeat(64)),
            format!("registry.example:5000/jobs@sha256:{}", "a".repeat(63)),
            format!("https://registry.example:5000/jobs@sha256:{}", "a".repeat(64)),
            format!("registry.example/@sha256:{}", "a".repeat(64)),
            format!("registry.example:99999/x@sha256:{}", "a".repeat(64)),
            format!("registry.example/a/../b@sha256:{}", "a".repeat(64)),
            format!("registry.example/a b@sha256:{}", "a".repeat(64)),
        ] {
            assert!(matches!(BlobRef::parse(&bad), Err(FetchError::BadRef(_))), "{bad}");
        }
    }

    #[test]
    fn a_blob_with_the_declared_digest_is_placed_executable_under_its_digest() {
        let dir = scratch("place");
        let blob = blob_of(PROGRAM);
        let mut source = Counting::with(PROGRAM);
        let path = placed(&dir, &blob, &mut source, LIMITS).unwrap();
        assert_eq!(path, dir.join(&blob.sha256));
        assert_eq!(fs::read(&path).unwrap(), PROGRAM);
        assert_ne!(fs::metadata(&path).unwrap().permissions().mode() & 0o111, 0);
        assert_eq!(files_in(&dir), vec![blob.sha256.clone()], "no partial file is left");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_same_digest_is_not_fetched_twice() {
        let dir = scratch("twice");
        let blob = blob_of(PROGRAM);
        let mut source = Counting::with(PROGRAM);
        placed(&dir, &blob, &mut source, LIMITS).unwrap();
        assert_eq!(source.calls, 1);
        let again = placed(&dir, &blob, &mut source, LIMITS).unwrap();
        assert_eq!(source.calls, 1, "the second start calls the registry 0 times");
        assert_eq!(again, dir.join(&blob.sha256));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_placed_file_that_no_longer_checks_is_fetched_again_not_trusted() {
        let dir = scratch("tampered");
        let blob = blob_of(PROGRAM);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join(&blob.sha256), b"\x7fELF-something-else").unwrap();
        let mut source = Counting::with(PROGRAM);
        let path = placed(&dir, &blob, &mut source, LIMITS).unwrap();
        assert_eq!(source.calls, 1);
        assert_eq!(fs::read(path).unwrap(), PROGRAM);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_digest_mismatch_places_nothing_and_leaves_no_partial_file() {
        let dir = scratch("mismatch");
        let blob = blob_of(PROGRAM);
        let mut source = Counting::with(b"\x7fELF-other-bytes");
        let error = placed(&dir, &blob, &mut source, LIMITS).unwrap_err();
        assert!(matches!(error, FetchError::DigestMismatch { .. }), "{error}");
        assert_eq!(files_in(&dir), Vec::<String>::new());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_failed_fetch_places_nothing_and_does_not_fall_back_to_an_older_file() {
        let dir = scratch("failed");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("0".repeat(64)), PROGRAM).unwrap(); // an older version already in the store
        let blob = blob_of(PROGRAM);
        let mut source = Counting::with(PROGRAM);
        source.broken = true;
        let error = placed(&dir, &blob, &mut source, LIMITS).unwrap_err();
        assert!(matches!(error, FetchError::Transport(_)), "{error}");
        assert_eq!(files_in(&dir), vec!["0".repeat(64)]);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_file_that_cannot_be_executed_is_not_placed() {
        let dir = scratch("text");
        let text: &[u8] = b"just some text, no program";
        let mut source = Counting::with(text);
        let error = placed(&dir, &blob_of(text), &mut source, LIMITS).unwrap_err();
        assert!(matches!(error, FetchError::NotExecutable(_)), "{error}");
        assert_eq!(files_in(&dir), Vec::<String>::new());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_placed_file_without_the_execute_bit_is_refused() {
        let dir = scratch("mode");
        let blob = blob_of(PROGRAM);
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join(&blob.sha256);
        fs::write(&path, PROGRAM).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
        let mut source = Counting::with(PROGRAM);
        assert!(matches!(placed(&dir, &blob, &mut source, LIMITS), Err(FetchError::NotExecutable(_))));
        assert_eq!(source.calls, 0);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_blob_over_the_size_limit_is_refused_announced_or_not() {
        let dir = scratch("large");
        let blob = blob_of(PROGRAM);
        let small = Limits { seconds: 60, bytes: PROGRAM.len() as u64 - 1 };
        let mut announced = Counting::with(PROGRAM);
        assert!(matches!(placed(&dir, &blob, &mut announced, small), Err(FetchError::TooLarge)));
        let mut silent = Counting::with(PROGRAM);
        silent.announce = None;
        assert!(matches!(placed(&dir, &blob, &mut silent, small), Err(FetchError::TooLarge)));
        assert_eq!(files_in(&dir), Vec::<String>::new());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_fetch_past_the_time_limit_is_refused() {
        let dir = scratch("slow");
        let mut source = Counting::with(PROGRAM);
        let none = Limits { seconds: 0, bytes: FETCH_BYTES_LIMIT };
        assert!(matches!(placed(&dir, &blob_of(PROGRAM), &mut source, none), Err(FetchError::TooSlow)));
        assert_eq!(files_in(&dir), Vec::<String>::new());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_body_shorter_than_announced_is_refused() {
        let dir = scratch("short");
        let mut source = Counting::with(PROGRAM);
        source.announce = Some(PROGRAM.len() as u64 + 10);
        assert!(matches!(placed(&dir, &blob_of(PROGRAM), &mut source, LIMITS), Err(FetchError::Transport(_))));
        assert_eq!(files_in(&dir), Vec::<String>::new());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_unwritable_store_ends_in_a_reason_not_a_fallback() {
        let dir = scratch("unwritable");
        fs::write(&dir, b"a file where the directory should be").unwrap();
        let mut source = Counting::with(PROGRAM);
        assert!(matches!(placed(&dir, &blob_of(PROGRAM), &mut source, LIMITS), Err(FetchError::Store(_))));
        let _ = fs::remove_file(&dir);
    }
}
