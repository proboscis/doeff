//! The line about its own reads that a judgment leaves in the land gate's log.
//!
//! The land gate drops the output of a linter that passes, except the lines that start with `charter-gate-note: `. The line tells how many files were read,
//! how often they were parsed and what was taken from what was kept: without it nobody can tell from a land's log that a source was parsed twice.

use doeff_indexer::hy_index::read_tally::ReadCounts;

use crate::project::facts_cache::{self, Answers};

/// What a line starts with that the land gate keeps of a linter that passes, with the name of this one.
const KEPT: &str = "charter-gate-note: defk-calls ";

/// The run that made a judgment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum JudgedBy {
    /// The run that prints it.
    Itself,
    /// The gate run of this process id, started beside the one that prints it.
    GateBeside(u32),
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
    format!("{KEPT}reads files={files} parsed={parsed} asked={asked} from_kept={} fact_cache={cache} judged_by={by}", percent(asked.saturating_sub(parsed), asked))
}

/// The line that tells what was read since `start` (`counts`, with what the fact cache answered) in a judgment made by `by`, followed by one for each of `unread`, which tell a file that could not be
/// read: a defk reached through it is not known, so a bare call of it is not found.
pub(super) fn note(counts: ReadCounts, start: Answers, by: JudgedBy, unread: &[String]) -> String {
    let reads = line(counts, facts_cache::cache_base().map(|_| Answers::so_far().since(start)), by);
    std::iter::once(reads).chain(unread.iter().map(|told| format!("{KEPT}{told}"))).collect::<Vec<_>>().join("\n")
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
