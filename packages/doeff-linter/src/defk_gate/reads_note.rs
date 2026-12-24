//! The line about its own reads that a judgment leaves in the land gate's log.
//!
//! The land gate drops the output of a linter that passes, except the lines that start with `charter-gate-note: `. The line tells how many files were read,
//! how often they were parsed and what was taken from what was kept: without it nobody can tell from a land's log that a source was parsed twice.

use doeff_indexer::hy_index::read_tally::{ReadCounts, ReadTally};

use crate::project::facts_cache::{self, Answers};

/// The run that made a judgment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum JudgedBy {
    /// The run that prints it.
    Itself,
    /// The gate run of this process id, started beside the one that prints it.
    GateBeside(u32),
}

/// What was read up to the start of one judgment.
pub(super) struct ReadsSince<'a> {
    reads: &'a ReadTally,
    answers: Answers,
}

/// `part` of `whole` in percent, rounded down (`-` of nothing).
fn percent(part: usize, whole: usize) -> String {
    (part * 100).checked_div(whole).map_or_else(|| "-".to_string(), |share| format!("{share}%"))
}

/// The line that tells `counts`, what the fact cache answered (None when it is off) and `by`.
fn line(counts: ReadCounts, answers: Option<Answers>, by: JudgedBy) -> String {
    let ReadCounts { files, asked, parsed } = counts;
    let cache = answers.map_or_else(|| "off".to_string(), |Answers { found, made }| format!("{} ({found} of {})", percent(found, found + made), found + made));
    let by = match by {
        JudgedBy::Itself => "itself".to_string(),
        JudgedBy::GateBeside(pid) => format!("the-gate-beside-{pid}"),
    };
    format!("charter-gate-note: defk-calls reads files={files} parsed={parsed} asked={asked} from_kept={} fact_cache={cache} judged_by={by}", percent(asked.saturating_sub(parsed), asked))
}

impl<'a> ReadsSince<'a> {
    /// The start of a judgment, made by setting the counts of `reads` back to zero.
    pub(super) fn now(reads: &'a ReadTally) -> Self {
        reads.restart();
        Self { reads, answers: Answers::so_far() }
    }

    /// The line that tells what was read since, in a judgment made by `by`.
    pub(super) fn note(&self, by: JudgedBy) -> String {
        line(self.reads.counts(), facts_cache::cache_base().map(|_| Answers::so_far().since(self.answers)), by)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_line_tells_the_counts_with_the_share_taken_from_what_was_kept() {
        let counts = ReadCounts { files: 300, asked: 1000, parsed: 300 };
        assert_eq!(line(counts, None, JudgedBy::Itself), "charter-gate-note: defk-calls reads files=300 parsed=300 asked=1000 from_kept=70% fact_cache=off judged_by=itself");
        let warm = line(ReadCounts::default(), Some(Answers { found: 3, made: 1 }), JudgedBy::GateBeside(7));
        assert_eq!(warm, "charter-gate-note: defk-calls reads files=0 parsed=0 asked=0 from_kept=- fact_cache=75% (3 of 4) judged_by=the-gate-beside-7");
    }
}
