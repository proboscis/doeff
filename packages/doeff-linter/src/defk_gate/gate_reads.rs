//! What one gate read: kept while the gate lives and shared by its changed files, by its own judgment and by those it makes for the gates started beside it.

use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use doeff_indexer::hy_index::source_forms::KeptForms;

use super::reads_note::{self, JudgedBy};
use crate::project::batch_memo::{BatchMemo, Reads};
use crate::project::facts_cache::Answers;
use crate::unread::{self, Unread};

/// The reads of one gate.
pub(super) struct GateReads {
    /// The changed files share what they read (the registry, the lists, the modules they import): each is read once for the whole gate, and let go when the gate is done.
    memo: BatchMemo,
    /// The questions asked of one source share its parse, in this run and in those of the guests.
    forms: Arc<KeptForms>,
    /// The files that names led to and that could not be read, of every judgment so far: with the shared reads only the first judgment that follows a name meets the file.
    unread: Mutex<Unread>,
}

impl GateReads {
    /// The reads of a gate that has read nothing yet.
    pub(super) fn open() -> Self {
        Self { memo: BatchMemo::default(), forms: KeptForms::open(), unread: Mutex::default() }
    }

    /// The answer of one run that takes the shared reads. The files the run could not read are kept.
    pub(super) fn run<Answer>(&self, run: impl FnOnce(Reads<'_>) -> (Answer, Unread)) -> Answer {
        let (answer, unread) = run(Reads::Shared(&self.memo));
        self.unread().extend(unread);
        answer
    }

    /// How often a shared read was made and how often it was taken from what was kept, in the words of the gate's line about its reads.
    pub(super) fn shared_counts(&self) -> String {
        format!("shared_reads_made={} shared_reads_kept={}", self.memo.made(), self.memo.kept())
    }

    /// The start of a judgment: what the fact cache answered up to now. The counts of the sources read are set back to zero.
    pub(super) fn start(&self) -> Answers {
        self.forms.reads().restart();
        Answers::so_far()
    }

    /// The note for the land gate's log that the judgment made by `by` since `start` leaves (`reads_note::note`).
    pub(super) fn note(&self, start: Answers, by: JudgedBy, root: &Path) -> String {
        let unread: Vec<String> = unread::lines(root, &self.unread()).collect();
        reads_note::note(self.forms.reads().counts(), start, by, &unread)
    }

    /// The files kept as unread (a judgment that panicked while it held them left only finished entries).
    fn unread(&self) -> MutexGuard<'_, Unread> {
        self.unread.lock().unwrap_or_else(PoisonError::into_inner)
    }
}
