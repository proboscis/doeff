//! The count of the Hy source texts one judgment reads against the parses made meanwhile.
//!
//! The parses are told by the reader itself, so a caller that parses a whole text on its own, past `source_forms::read`, is counted too: more parses than files says that one did.

use std::collections::HashSet;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};

/// The whole texts parsed by this process.
static PARSED: AtomicUsize = AtomicUsize::new(0);

/// Adds one to the parses of a whole text this process made.
pub(super) fn count_parse() {
    PARSED.fetch_add(1, Ordering::Relaxed);
}

/// What one judgment has read.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ReadCounts {
    /// The different source texts it asked for.
    pub files: usize,
    /// The times it asked for one.
    pub asked: usize,
    /// The parses of a whole text the process made meanwhile, those that did not come through `source_forms::read` included.
    pub parsed: usize,
}

/// The questions of the judgment under way.
struct Questions {
    /// The numbers of the texts it asked for.
    texts: HashSet<usize>,
    asked: usize,
    /// The parses the process had made when it began.
    parsed_before: usize,
}

impl Questions {
    /// No question yet, with the parses made up to now left out.
    fn none_yet() -> Self {
        Self { texts: HashSet::new(), asked: 0, parsed_before: PARSED.load(Ordering::Relaxed) }
    }
}

/// The running count of what the judgment under way reads.
pub struct ReadTally {
    questions: Mutex<Questions>,
}

impl ReadTally {
    /// A tally of a judgment that begins now.
    pub(super) fn started() -> Self {
        Self { questions: Mutex::new(Questions::none_yet()) }
    }

    /// The questions under the lock (a thread that panicked while holding it left them countable).
    fn questions(&self) -> MutexGuard<'_, Questions> {
        self.questions.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Sets the counts back to zero for the next judgment.
    pub fn restart(&self) {
        *self.questions() = Questions::none_yet();
    }

    /// Adds one question for the text of number `text`.
    pub(super) fn ask(&self, text: usize) {
        let mut questions = self.questions();
        questions.texts.insert(text);
        questions.asked += 1;
    }

    /// What was read since the judgment began.
    pub fn counts(&self) -> ReadCounts {
        let questions = self.questions();
        ReadCounts { files: questions.texts.len(), asked: questions.asked, parsed: PARSED.load(Ordering::Relaxed) - questions.parsed_before }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_text_asked_for_twice_is_one_file_until_the_next_judgment_begins() {
        let tally = ReadTally::started();
        [0, 1, 0].into_iter().for_each(|text| tally.ask(text));
        assert_eq!((tally.counts().files, tally.counts().asked), (2, 3));
        tally.restart();
        assert_eq!((tally.counts().files, tally.counts().asked), (0, 0));
        tally.ask(0);
        assert_eq!((tally.counts().files, tally.counts().asked), (1, 1));
    }

    #[test]
    fn a_parse_of_a_whole_text_is_counted_whoever_makes_it() {
        let tally = ReadTally::started();
        count_parse();
        assert!(tally.counts().parsed >= 1);
    }
}
