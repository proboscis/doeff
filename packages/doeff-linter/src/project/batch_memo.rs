//! What one process reads again and again while it judges many files in a row (the gate of `defk-calls` judges every changed file of a land in one process), kept for the process's life.
//!
//! A one-file run reads the registry, the judgment lists and, for each module the file imports, that module's facts (defk names, record fields). Of 87 changed files most import the same
//! few dozen modules, so with the fact cache off (a runner's gate runs with `DOEFF_LINTER_NO_CACHE`) the same module was parsed once per importer. The memo is off until a caller
//! turns it on with `begin` — an editor hook or a daemon that judges the same file twice must read the disk the second time — and a memoized fact is keyed by the SHA-256 of the file's
//! contents (never by its path alone), so a file that changed is read again.

use std::any::Any;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};

static ON: AtomicBool = AtomicBool::new(false);
static MADE: AtomicUsize = AtomicUsize::new(0);
static KEPT: AtomicUsize = AtomicUsize::new(0);

fn table() -> &'static Mutex<HashMap<String, Box<dyn Any + Send + Sync>>> {
    static TABLE: OnceLock<Mutex<HashMap<String, Box<dyn Any + Send + Sync>>>> = OnceLock::new();
    TABLE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Turns the memo on for the rest of the process (the caller judges many files that read the same things).
pub fn begin() {
    ON.store(true, Ordering::Relaxed);
}

/// Whether the memo is on.
pub fn is_on() -> bool {
    ON.load(Ordering::Relaxed)
}

/// The identity of a file for the memo: its path, size and modification time (a file the process judges many files over is not written meanwhile; reading and hashing every module every file imports
/// was most of the cost the memo was meant to save). `None` when the file cannot be read.
pub fn stamp(path: &std::path::Path) -> Option<String> {
    let meta = std::fs::metadata(path).ok()?;
    let modified = meta.modified().ok()?.duration_since(std::time::UNIX_EPOCH).ok()?;
    Some(format!("{}\0{}\0{}", path.display(), meta.len(), modified.as_nanos()))
}

/// The identities of all of `files` together (the key of something built from the files as a whole), or `None` when the memo is off or one of them cannot be read.
pub fn stamps(files: &[(String, std::path::PathBuf)]) -> Option<String> {
    if !is_on() {
        return None;
    }
    files.iter().map(|(rel, path)| stamp(path).map(|stamp| format!("{rel}\0{stamp}"))).collect::<Option<Vec<String>>>().map(|all| all.join("\u{1}"))
}

/// The (made, kept) counts since the memo was turned on: the values it made and the answers it took from what it kept.
pub fn counts() -> (usize, usize) {
    (MADE.load(Ordering::Relaxed), KEPT.load(Ordering::Relaxed))
}

/// The value kept under `key`, or `make()` kept and returned (without the lock held while `make` runs, so two threads that both miss both make it — the value is the same).
/// With the memo off it is just `make()`.
pub fn once<T: Clone + Send + Sync + 'static>(key: &str, make: impl FnOnce() -> T) -> T {
    once_when(is_on(), key, make)
}

/// `once`, with whether the memo is on given (so a test does not turn the process-wide switch on for every other test).
fn once_when<T: Clone + Send + Sync + 'static>(on: bool, key: &str, make: impl FnOnce() -> T) -> T {
    if !on {
        return make();
    }
    let kept = table().lock().ok().and_then(|held| held.get(key).and_then(|value| value.downcast_ref::<T>().cloned()));
    if let Some(value) = kept {
        KEPT.fetch_add(1, Ordering::Relaxed);
        return value;
    }
    let made = make();
    MADE.fetch_add(1, Ordering::Relaxed);
    if let Ok(mut held) = table().lock() {
        held.insert(key.to_string(), Box::new(made.clone()));
    }
    made
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_value_is_made_once_when_the_memo_is_on_and_every_time_when_it_is_off() {
        let calls = AtomicUsize::new(0);
        let make = || calls.fetch_add(1, Ordering::Relaxed);
        once_when(false, "memo-test-off", make);
        once_when(false, "memo-test-off", make);
        assert_eq!(calls.load(Ordering::Relaxed), 2);
        let first = once_when(true, "memo-test-on", make);
        let second = once_when(true, "memo-test-on", make);
        assert_eq!(first, second);
        assert_eq!(calls.load(Ordering::Relaxed), 3);
    }

    #[test]
    fn a_file_that_changed_has_another_identity() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.hy");
        std::fs::write(&path, "(defk a [] 1)").unwrap();
        let before = stamp(&path).unwrap();
        std::fs::write(&path, "(defk a [] 12)").unwrap();
        assert_ne!(stamp(&path).unwrap(), before);
        assert!(stamp(&dir.path().join("missing.hy")).is_none());
    }
}
