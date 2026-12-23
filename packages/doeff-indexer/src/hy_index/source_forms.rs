//! The one entry that reads a whole Hy source into its top-level forms, and the place a run may keep them.
//!
//! Many questions are asked of one source (its definitions, its imports, its bare calls, its declared effects …) and each reads the forms of the whole text. A run that asks many of them of the same few
//! hundred files — the land gate of `defk-calls` — read each file three times over (L28234: 300 contents, 1001 parses). Such a run opens a `KeptForms`; while it lives, `read` answers the same text from the
//! forms made the first time. With none open (the editor, the commit hook, a whole-repo run) `read` parses each time and keeps nothing, so the forms of thousands of files are never held together.
//!
//! The forms are kept by the text itself, not by a path or a time stamp, so an answer can never be that of another text. Two threads that ask for the same text at once make one parse: the later one waits.

use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError, Weak};

use super::reader::{Form, ReadIssue, Reader};

/// The top-level forms of one source with the places the reader could not read.
#[derive(Debug, Clone)]
pub struct SourceForms {
    pub forms: Arc<Vec<Form>>,
    pub issues: Arc<Vec<ReadIssue>>,
}

impl SourceForms {
    /// The forms of `source`, parsed now.
    fn parsed(source: &str) -> Self {
        let mut reader = Reader::new(source, 0, source.len());
        let forms = Arc::new(reader.read_all());
        Self { forms, issues: Arc::new(reader.issues) }
    }
}

/// What the judgment being counted has read.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ReadCounts {
    /// The different source texts it asked for.
    pub files: usize,
    /// The times it asked for one.
    pub asked: usize,
    /// The parses of a whole text the process made meanwhile, those that did not come through `read` included: more than `files` says that a reader goes around the kept forms.
    pub parsed: usize,
}

/// One text's forms, made by the first who asks, with the judgment that last asked for them.
#[derive(Default)]
struct Entry {
    forms: Arc<OnceLock<SourceForms>>,
    judgment: usize,
}

/// The forms kept, with the counts of the judgment under way.
#[derive(Default)]
struct Held {
    entries: HashMap<Box<str>, Entry>,
    judgment: usize,
    files: usize,
    asked: usize,
    parsed_before: usize,
}

/// The forms of every source read while it is open. They are let go when the last owner drops it.
#[derive(Default)]
pub struct KeptForms {
    held: Mutex<Held>,
}

/// The kept forms `read` answers from (nothing when no run opened one, or it is gone).
static OPEN: Mutex<Weak<KeptForms>> = Mutex::new(Weak::new());
/// The whole texts parsed by this process.
static PARSED: AtomicUsize = AtomicUsize::new(0);

/// Counts one parse of a whole text (told by the reader itself, so no reader is left out).
pub(super) fn count_parse() {
    PARSED.fetch_add(1, Ordering::Relaxed);
}

/// The value under the lock (a thread that panicked while holding it left whole values: each is written in one step).
fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl KeptForms {
    /// Kept forms that `read` answers from as long as the returned owner lives. It counts from here on.
    pub fn open() -> Arc<Self> {
        let kept = Arc::new(Self::default());
        kept.start_counting();
        *locked(&OPEN) = Arc::downgrade(&kept);
        kept
    }

    /// Starts the counts of the next judgment at zero; the forms stay.
    pub fn start_counting(&self) {
        let mut held = locked(&self.held);
        held.judgment += 1;
        held.files = 0;
        held.asked = 0;
        held.parsed_before = PARSED.load(Ordering::Relaxed);
    }

    /// What was read since the counts were started.
    pub fn counts(&self) -> ReadCounts {
        let held = locked(&self.held);
        ReadCounts { files: held.files, asked: held.asked, parsed: PARSED.load(Ordering::Relaxed) - held.parsed_before }
    }

    /// The forms of `source`, parsed only when no one asked for this text before.
    fn read(&self, source: &str) -> SourceForms {
        let slot = self.slot(source);
        // The lock is not held here: other texts are read meanwhile, and whoever asks for this one waits for the one parse.
        slot.get_or_init(|| SourceForms::parsed(source)).clone()
    }

    /// Where the forms of `source` are kept, with the question counted.
    fn slot(&self, source: &str) -> Arc<OnceLock<SourceForms>> {
        let mut held = locked(&self.held);
        let judgment = held.judgment;
        if !held.entries.contains_key(source) {
            held.entries.insert(source.into(), Entry::default());
        }
        let entry = held.entries.get_mut(source).expect("the entry was just made");
        let first = std::mem::replace(&mut entry.judgment, judgment) != judgment;
        let slot = Arc::clone(&entry.forms);
        held.files += usize::from(first);
        held.asked += 1;
        slot
    }
}

/// The top-level forms of the whole of `source`: from the open `KeptForms`, else parsed now.
pub fn read(source: &str) -> SourceForms {
    let open = locked(&OPEN).upgrade();
    match open {
        Some(kept) => kept.read(source),
        None => SourceForms::parsed(source),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ONE: &str = "(defk one [] 1)\n";

    /// Kept forms of the test alone (not opened, so the other tests of the process do not read from them).
    fn kept() -> KeptForms {
        let kept = KeptForms::default();
        kept.start_counting();
        kept
    }

    #[test]
    fn the_same_text_is_answered_from_the_first_parse_and_another_text_is_not() {
        let kept = kept();
        let first = kept.read(ONE);
        assert!(Arc::ptr_eq(&first.forms, &kept.read(&ONE.to_string()).forms));
        let other = kept.read("(defk one [] 1");
        assert_eq!((first.forms.len(), first.issues.len(), other.issues.len()), (1, 0, 1));
        let counts = kept.counts();
        assert_eq!((counts.files, counts.asked), (2, 3));
    }

    #[test]
    fn a_text_kept_for_one_judgment_is_counted_again_in_the_next_and_not_parsed_again() {
        let kept = kept();
        let first = kept.read(ONE);
        kept.start_counting();
        assert_eq!((kept.counts().files, kept.counts().asked), (0, 0));
        assert!(Arc::ptr_eq(&first.forms, &kept.read(ONE).forms));
        assert_eq!((kept.counts().files, kept.counts().asked), (1, 1));
    }

    #[test]
    fn threads_that_ask_for_one_text_at_once_get_the_one_parse() {
        let kept = kept();
        let read: Vec<SourceForms> = std::thread::scope(|scope| {
            let threads: Vec<_> = (0..8).map(|_| scope.spawn(|| kept.read(ONE))).collect();
            threads.into_iter().map(|thread| thread.join().unwrap()).collect()
        });
        assert!(read.iter().all(|one| Arc::ptr_eq(&one.forms, &read[0].forms)));
        assert_eq!((kept.counts().files, kept.counts().asked), (1, 8));
    }
}
