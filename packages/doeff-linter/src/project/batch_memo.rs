//! What one gate keeps while it judges many files in a row, dropped when the gate is done.
//!
//! The gate of `defk-calls` judges every changed file of a land as a one-file run. Each run reads the registry, the judgment lists and, for each module its file imports, that module's facts. Most of the
//! changed files import the same few dozen modules, so with the fact cache off (the charter runner's gate runs with `DOEFF_LINTER_NO_CACHE`) the same module was parsed once per importer.
//! A `BatchMemo` is made by one `gate` and handed to the one-file runs in a `Reads`. A run that is given `Reads::Alone` (the editor, the commit hook, `count`) reads as it always did.
//!
//! The memo takes the tree to stay as it is while it lives, which holds for a gate since it only reads. A fact of one file is keyed by the file's identity (`file_stamp`), so a file written meanwhile is read again.
//! What the memo keeps by a name (the registry, the judgment lists, the dirs a module is looked up in) is a read of the tree as the gate found it.

use std::any::{Any, TypeId};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Mutex;

use super::file_stamp::Stamp;
use crate::path_dep_flag::PathDependencyDirs;
use crate::search_roots::{DirList, SearchLookup};

/// What a read of a gate is about: one variant for each kind of read the gate shares, holding what decides its answer.
#[derive(Clone, PartialEq, Eq, Hash)]
pub enum MemoKey {
    /// The registry loaded from the settings' dirs and files.
    Registry { root: PathBuf, dirs: Vec<String>, files: Vec<String> },
    /// The judgment lists of the semantic rules (None when the settings have no semantic section).
    Labels { root: PathBuf, lists: Option<(Vec<String>, Vec<String>)> },
    /// The Python files under a source root.
    PyModuleFiles(PathBuf),
    /// The Hy file that defines a module, looked up in the dirs outside the project.
    OutsideFile { roots: DirList, module: String },
    /// The names the import forms of a Hy file of the project spell, as it was when read.
    ImportedNames { file: PathBuf, stamp: Stamp },
    /// The defks of an outside file as it was when read.
    OutsideDefks { file: PathBuf, stamp: Stamp, module: String },
    /// A lookup of the module resolver, which the project root and its starting dirs decide.
    Search { project_root: PathBuf, dirs: DirList, lookup: SearchLookup },
    /// The dirs the resolver starts from, derived from the project's own files (`pyproject.toml`, `.venv`) with the dirs the settings add.
    StartingDirs { root: PathBuf, named: PathDependencyDirs, added: Vec<PathBuf> },
    /// The notes for the path dependencies that are not beside the tree.
    MissingDependencies { root: PathBuf, named: PathDependencyDirs },
    /// The fact of one file as it was when read.
    FileFact { identity: String, rel: String, file: PathBuf, stamp: Stamp },
}

/// What the memo holds: the values kept by key and by their type, with the number of values made and of answers taken from them.
#[derive(Default)]
struct Held {
    values: HashMap<MemoKey, HashMap<TypeId, Box<dyn Any + Send + Sync>>>,
    made: usize,
    kept: usize,
}

/// The reads one gate shares between the files it judges.
#[derive(Default)]
pub struct BatchMemo {
    held: Mutex<Held>,
}

impl BatchMemo {
    /// The value of type `T` kept under `key`, counted as an answer taken from what was kept (None when there is none).
    fn recall<T: Clone + 'static>(&self, key: &MemoKey) -> Option<T> {
        let mut held = self.held.lock().ok()?;
        let found = held.values.get(key).and_then(|by_type| by_type.get(&TypeId::of::<T>())).and_then(|value| value.downcast_ref::<T>().cloned());
        held.kept += usize::from(found.is_some());
        found
    }

    /// Keeps `value` under `key` with one more value counted as made.
    fn remember<T: Clone + Send + Sync + 'static>(&self, key: MemoKey, value: T) -> T {
        if let Ok(mut held) = self.held.lock() {
            held.made += 1;
            held.values.entry(key).or_default().insert(TypeId::of::<T>(), Box::new(value.clone()));
        }
        value
    }

    /// The value of type `T` kept under `key`, else `make()` kept and returned (the lock is not held while `make` runs, so two threads that both miss both make it — the value is the same).
    pub fn once<T: Clone + Send + Sync + 'static>(&self, key: MemoKey, make: impl FnOnce() -> T) -> T {
        match self.recall(&key) {
            Some(value) => value,
            None => self.remember(key, make()),
        }
    }

    /// How many values the memo made.
    pub fn made(&self) -> usize {
        self.held.lock().map_or(0, |held| held.made)
    }

    /// How many answers the memo took from what it kept.
    pub fn kept(&self) -> usize {
        self.held.lock().map_or(0, |held| held.kept)
    }
}

/// Where a read is shared: with the files of one gate (`Shared`), or with none (`Alone`: the read is made each time it is asked).
#[derive(Clone, Copy)]
pub enum Reads<'a> {
    Alone,
    Shared(&'a BatchMemo),
}

impl Reads<'_> {
    /// The value `make()` makes — kept for the other files of the gate when the reads are shared (the key is made only then).
    pub fn once<T: Clone + Send + Sync + 'static>(&self, key: impl FnOnce() -> MemoKey, make: impl FnOnce() -> T) -> T {
        match self {
            Reads::Alone => make(),
            Reads::Shared(memo) => memo.once(key(), make),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key() -> MemoKey {
        MemoKey::PyModuleFiles(PathBuf::from("a"))
    }

    #[test]
    fn a_value_is_made_once_per_memo_and_alone_it_is_made_each_time() {
        let calls = std::sync::atomic::AtomicUsize::new(0);
        let make = || calls.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let memo = BatchMemo::default();
        let first = Reads::Shared(&memo).once(key, make);
        let second = Reads::Shared(&memo).once(key, make);
        assert_eq!(first, second);
        assert_eq!((calls.load(std::sync::atomic::Ordering::Relaxed), memo.made(), memo.kept()), (1, 1, 1));
        // Another memo keeps nothing of the first, and `Alone` keeps nothing.
        Reads::Shared(&BatchMemo::default()).once(key, make);
        Reads::Alone.once(key, make);
        Reads::Alone.once(key, make);
        assert_eq!(calls.load(std::sync::atomic::Ordering::Relaxed), 4);
    }

    #[test]
    fn two_types_made_under_one_key_are_kept_apart() {
        let memo = BatchMemo::default();
        assert_eq!(memo.once(key(), || 7_usize), 7);
        assert_eq!(memo.once(key(), || "seven".to_string()), "seven");
        assert_eq!((memo.once(key(), || 0_usize), memo.made(), memo.kept()), (7, 2, 1));
    }
}
