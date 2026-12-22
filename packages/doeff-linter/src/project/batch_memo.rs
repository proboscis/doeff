//! What one gate keeps while it judges many files in a row, and drops when it is done.
//!
//! The gate of `defk-calls` judges every changed file of a land as a one-file run. Each run reads the registry, the judgment lists and, for each module its file imports, that module's facts; most of
//! the changed files import the same few dozen modules, so with the fact cache off (the charter runner's gate runs with `DOEFF_LINTER_NO_CACHE`) the same module was parsed once per importer.
//! A `BatchMemo` is made by one `gate`, handed to the one-file runs as an explicit argument and dropped with the `gate`; a run that is given none (the editor's, the commit hook's, `count`) reads as it always did.
//!
//! The memo takes the tree to stay as it is while it lives, which holds for a gate (it only reads). A fact of one file is still keyed by the file's path, size and modification time (`stamp`), so a file that was
//! written meanwhile is read again; what the memo keeps by a name alone (the registry, the judgment lists, the dirs a module is looked up in) is a read of the tree as the gate found it.

use std::any::Any;
use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use super::shared_forms::Parsed;

/// How many sources are kept parsed (the file being judged and the few modules read between its readers).
const PARSED_KEPT: usize = 4;

/// The reads one gate shares between the files it judges.
#[derive(Default)]
pub struct BatchMemo {
    table: Mutex<HashMap<String, Box<dyn Any + Send + Sync>>>,
    /// The sources parsed last, each with its parse (found by comparing the text, never by address).
    parsed: Mutex<Vec<(String, Parsed)>>,
    made: AtomicUsize,
    kept: AtomicUsize,
}

thread_local! {
    /// The memo of the gate this thread is judging for (`BatchMemo::enter`), which the readers of one file share their parse through.
    static CURRENT: RefCell<Option<Arc<BatchMemo>>> = const { RefCell::new(None) };
}

/// Keeps a thread's current memo set until it is dropped.
pub struct Scope(());

impl Drop for Scope {
    fn drop(&mut self) {
        CURRENT.with(|current| *current.borrow_mut() = None);
    }
}

/// The memo of the gate the calling thread is judging for, if any.
pub fn current() -> Option<Arc<BatchMemo>> {
    CURRENT.with(|current| current.borrow().clone())
}

impl BatchMemo {
    /// Makes `memo` the current one of this thread until the returned scope is dropped (the readers that are not handed the memo parse through it).
    pub fn enter(memo: &Arc<BatchMemo>) -> Scope {
        CURRENT.with(|current| *current.borrow_mut() = Some(Arc::clone(memo)));
        Scope(())
    }

    /// The value kept under `key`, or `make()` kept and returned (the lock is not held while `make` runs, so two threads that both miss both make it — the value is the same).
    pub fn once<T: Clone + Send + Sync + 'static>(&self, key: &str, make: impl FnOnce() -> T) -> T {
        let kept = self.table.lock().ok().and_then(|held| held.get(key).and_then(|value| value.downcast_ref::<T>().cloned()));
        if let Some(value) = kept {
            self.kept.fetch_add(1, Ordering::Relaxed);
            return value;
        }
        let made = make();
        self.made.fetch_add(1, Ordering::Relaxed);
        if let Ok(mut held) = self.table.lock() {
            held.insert(key.to_string(), Box::new(made.clone()));
        }
        made
    }

    /// The values it made and the answers it took from what it kept, as a pair.
    pub fn counts(&self) -> (usize, usize) {
        (self.made.load(Ordering::Relaxed), self.kept.load(Ordering::Relaxed))
    }

    /// The parse of `source` made by `parse`, or the one made a moment ago for the same text.
    pub fn parse_once(&self, source: &str, parse: impl FnOnce(&str) -> Parsed) -> Parsed {
        let found = self.parsed.lock().ok().and_then(|held| held.iter().find(|(text, _)| text == source).map(|(_, parsed)| parsed.clone()));
        if let Some(parsed) = found {
            return parsed;
        }
        let parsed = parse(source);
        if let Ok(mut held) = self.parsed.lock() {
            if held.len() >= PARSED_KEPT {
                held.remove(0);
            }
            held.push((source.to_string(), parsed.clone()));
        }
        parsed
    }
}

/// The identity of a file for a memo key: its path, size and modification time. None when the file cannot be read.
pub fn stamp(path: &Path) -> Option<String> {
    let meta = std::fs::metadata(path).ok()?;
    let modified = meta.modified().ok()?.duration_since(std::time::UNIX_EPOCH).ok()?;
    Some(format!("{}\0{}\0{}", path.display(), meta.len(), modified.as_nanos()))
}

/// The identities of all of `files` together (the key of something built from the files as a whole). None when one of them cannot be read.
pub fn stamps(files: &[(String, PathBuf)]) -> Option<String> {
    files.iter().map(|(rel, path)| stamp(path).map(|stamp| format!("{rel}\0{stamp}"))).collect::<Option<Vec<String>>>().map(|all| all.join("\u{1}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_value_is_made_once_per_memo() {
        let calls = AtomicUsize::new(0);
        let make = || calls.fetch_add(1, Ordering::Relaxed);
        let memo = BatchMemo::default();
        let first = memo.once("key", make);
        let second = memo.once("key", make);
        assert_eq!(first, second);
        assert_eq!(calls.load(Ordering::Relaxed), 1);
        assert_eq!(memo.counts(), (1, 1));
        // Another memo keeps nothing of the first.
        BatchMemo::default().once("key", make);
        assert_eq!(calls.load(Ordering::Relaxed), 2);
    }

    #[test]
    fn a_source_is_parsed_once_while_the_memo_is_current_and_the_scope_ends_with_its_drop() {
        let memo = Arc::new(BatchMemo::default());
        assert!(current().is_none());
        {
            let _scope = BatchMemo::enter(&memo);
            assert!(current().is_some());
            let parses = AtomicUsize::new(0);
            let parse = |text: &str| {
                parses.fetch_add(1, Ordering::Relaxed);
                (Arc::new(Vec::new()), text.len())
            };
            assert_eq!(memo.parse_once("(a)", parse).1, 3);
            assert_eq!(memo.parse_once("(a)", parse).1, 3);
            assert_eq!(parses.load(Ordering::Relaxed), 1);
        }
        assert!(current().is_none());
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
