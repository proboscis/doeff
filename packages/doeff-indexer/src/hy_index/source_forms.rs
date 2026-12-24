//! The one entry that reads a whole Hy source into its top-level forms.
//!
//! Many questions are asked of one source (its definitions, its imports, its bare calls, its declared effects …) and each reads the forms of the whole text. A run that asks many of them of the same few
//! hundred files — the land gate of `defk-calls` — read each file three times over (L28234: 300 contents, 1001 parses). Such a run opens a `KeptForms`; while it lives, `read` answers the same text from the
//! forms made the first time. With none open (the editor, the commit hook, a whole-repo run) `read` parses each time and keeps nothing, so the forms of thousands of files are never held together.
//!
//! The forms are kept by the text itself, not by a path or a time stamp, so an answer can never be that of another text. Two threads that ask for the same text at once make one parse: the later one waits.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError, Weak};

use super::read_tally::ReadTally;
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

/// Where the forms of one text are kept: made by the first who asks.
struct Slot {
    /// The number of the text among those kept.
    text: usize,
    forms: Arc<OnceLock<SourceForms>>,
}

/// The forms of every source read while it is open. They are let go when the last owner drops it.
pub struct KeptForms {
    slots: Mutex<HashMap<Box<str>, Slot>>,
    reads: ReadTally,
}

/// The kept forms `read` answers from (nothing when no run opened one, or it is gone).
static OPEN: Mutex<Weak<KeptForms>> = Mutex::new(Weak::new());

/// The value under the lock (a thread that panicked while holding it left whole values: each is written in one step).
fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl KeptForms {
    /// Kept forms with no text yet.
    fn empty() -> Self {
        Self { slots: Mutex::default(), reads: ReadTally::started() }
    }

    /// New kept forms that `read` answers from, in place of those opened before, as long as the returned owner lives.
    pub fn open() -> Arc<Self> {
        let kept = Arc::new(Self::empty());
        *locked(&OPEN) = Arc::downgrade(&kept);
        kept
    }

    /// The tally of the questions these forms were asked.
    pub fn reads(&self) -> &ReadTally {
        &self.reads
    }

    /// The forms of `source`, counted as one question, parsed only when no one asked for this text before.
    fn read(&self, source: &str) -> SourceForms {
        let forms = self.slot(source);
        // The lock is not held here: other texts are read meanwhile, and whoever asks for this one waits for the one parse.
        forms.get_or_init(|| SourceForms::parsed(source)).clone()
    }

    /// Where the forms of `source` are kept, made for a text not asked for before, with one question added to the tally.
    fn slot(&self, source: &str) -> Arc<OnceLock<SourceForms>> {
        let mut slots = locked(&self.slots);
        let next = slots.len();
        if !slots.contains_key(source) {
            slots.insert(source.into(), Slot { text: next, forms: Arc::default() });
        }
        let slot = &slots[source];
        self.reads.ask(slot.text);
        Arc::clone(&slot.forms)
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

    // Each test keeps its own forms (`empty`, not `open`), so the other tests of the process do not read from them.

    #[test]
    fn the_same_text_is_answered_from_the_first_parse_and_another_text_is_not() {
        let kept = KeptForms::empty();
        let first = kept.read(ONE);
        assert!(Arc::ptr_eq(&first.forms, &kept.read(&ONE.to_string()).forms));
        let other = kept.read("(defk one [] 1");
        assert_eq!((first.forms.len(), first.issues.len(), other.issues.len()), (1, 0, 1));
        let counts = kept.reads().counts();
        assert_eq!((counts.files, counts.asked), (2, 3));
    }

    #[test]
    fn a_text_kept_for_one_judgment_is_counted_again_in_the_next_and_not_parsed_again() {
        let kept = KeptForms::empty();
        let first = kept.read(ONE);
        kept.reads().restart();
        assert_eq!((kept.reads().counts().files, kept.reads().counts().asked), (0, 0));
        assert!(Arc::ptr_eq(&first.forms, &kept.read(ONE).forms));
        assert_eq!((kept.reads().counts().files, kept.reads().counts().asked), (1, 1));
    }

    #[test]
    fn threads_that_ask_for_one_text_at_once_get_the_one_parse() {
        let kept = KeptForms::empty();
        let read: Vec<SourceForms> = std::thread::scope(|scope| {
            let threads: Vec<_> = (0..8).map(|_| scope.spawn(|| kept.read(ONE))).collect();
            threads.into_iter().map(|thread| thread.join().unwrap()).collect()
        });
        assert!(read.iter().all(|one| Arc::ptr_eq(&one.forms, &read[0].forms)));
        assert_eq!((kept.reads().counts().files, kept.reads().counts().asked), (1, 8));
    }
}
