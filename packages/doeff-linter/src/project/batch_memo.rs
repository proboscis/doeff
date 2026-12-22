//! What one gate keeps while it judges many files in a row, dropped when the gate is done.
//!
//! The gate of `defk-calls` judges every changed file of a land as a one-file run. Each run reads the registry, the judgment lists and, for each module its file imports, that module's facts. Most of the
//! changed files import the same few dozen modules, so with the fact cache off (the charter runner's gate runs with `DOEFF_LINTER_NO_CACHE`) the same module was parsed once per importer.
//! A `BatchMemo` is made by one `gate` and handed to the one-file runs in a `Reads`. A run that is given `Reads::Alone` (the editor, the commit hook, `count`) reads as it always did.
//!
//! The memo takes the tree to stay as it is while it lives, which holds for a gate since it only reads. A fact of one file is keyed by the file's identity (`file_stamp`), so a file written meanwhile is read again.
//! What the memo keeps by a name (the registry, the judgment lists, the dirs a module is looked up in) is a read of the tree as the gate found it.

use std::any::Any;
use std::collections::HashMap;
use std::sync::Mutex;

/// What the memo holds: the values kept by key, with the number of values made and of answers taken from them.
#[derive(Default)]
struct Held {
    values: HashMap<String, Box<dyn Any + Send + Sync>>,
    made: usize,
    kept: usize,
}

/// The reads one gate shares between the files it judges.
#[derive(Default)]
pub struct BatchMemo {
    held: Mutex<Held>,
}

impl BatchMemo {
    /// The value kept under `key`, counted as an answer taken from what was kept (None when nothing of that type is kept under it).
    fn recall<T: Clone + 'static>(&self, key: &str) -> Option<T> {
        let mut held = self.held.lock().ok()?;
        let found = held.values.get(key).and_then(|value| value.downcast_ref::<T>().cloned());
        held.kept += usize::from(found.is_some());
        found
    }

    /// Keeps `value` under `key` with one more value counted as made.
    fn remember<T: Clone + Send + Sync + 'static>(&self, key: &str, value: T) -> T {
        if let Ok(mut held) = self.held.lock() {
            held.made += 1;
            held.values.insert(key.to_string(), Box::new(value.clone()));
        }
        value
    }

    /// The value kept under `key`, else `make()` kept and returned (the lock is not held while `make` runs, so two threads that both miss both make it — the value is the same).
    pub fn once<T: Clone + Send + Sync + 'static>(&self, key: &str, make: impl FnOnce() -> T) -> T {
        match self.recall(key) {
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
    /// The value `make()` makes — kept for the other files of the gate when the reads are shared.
    pub fn once<T: Clone + Send + Sync + 'static>(&self, key: &str, make: impl FnOnce() -> T) -> T {
        match self {
            Reads::Alone => make(),
            Reads::Shared(memo) => memo.once(key, make),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_value_is_made_once_per_memo_and_alone_it_is_made_each_time() {
        let calls = std::sync::atomic::AtomicUsize::new(0);
        let make = || calls.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let memo = BatchMemo::default();
        let first = Reads::Shared(&memo).once("key", make);
        let second = Reads::Shared(&memo).once("key", make);
        assert_eq!(first, second);
        assert_eq!((calls.load(std::sync::atomic::Ordering::Relaxed), memo.made(), memo.kept()), (1, 1, 1));
        // Another memo keeps nothing of the first, and `Alone` keeps nothing.
        Reads::Shared(&BatchMemo::default()).once("key", make);
        Reads::Alone.once("key", make);
        Reads::Alone.once("key", make);
        assert_eq!(calls.load(std::sync::atomic::Ordering::Relaxed), 4);
    }
}
