//! How a `defk-calls` run ends: the closed set of outcomes, with the exit code and the text each one is told by.

use std::io::Write;

use doeff_complexity::land_gate::Unparsed;

use crate::gate_share::Said;
use crate::project::Finding;

/// What every line a run says of itself starts with.
pub(super) const PREFIX: &str = "doeff-linter defk-calls: ";

/// How a run ends.
#[derive(Debug)]
pub enum Outcome {
    /// Exit 0. The lines are printed on stdout (nothing to say = empty).
    Passed(Vec<String>),
    /// Exit 0 when `new` is empty, else 1. `reads` (what the gate read) and `note` (how often it parsed, in the form the land gate keeps) are printed on stderr, each new hit with its hint on stdout and their count on stderr.
    Judged { reads: String, note: String, new: Vec<Finding> },
    /// Exit 2. The reason, printed on stderr.
    Unjudgeable(String),
    /// Exit 2. A changed file has a syntax error: the reason and the line for the land gate, printed on stderr.
    Unparsed(Unparsed),
}

impl Outcome {
    /// Exit code of the outcome (0 passed or judged with no new hit, 1 new hits, 2 cannot judge) with its lines and new hits printed on stdout and its reads, hit count and reason on stderr.
    pub fn finish(self) -> u8 {
        print(&self.said())
    }

    /// The exit code with the text for stdout and stderr (what `finish` prints).
    pub(super) fn said(self) -> Said {
        match self {
            Outcome::Passed(lines) => Said { code: 0, out: lines.iter().map(|line| format!("{line}\n")).collect(), err: String::new() },
            Outcome::Judged { reads, note, new } if new.is_empty() => Said { code: 0, out: String::new(), err: format!("{PREFIX}{reads}\n{note}\n") },
            Outcome::Judged { reads, note, new } => Said {
                code: 1,
                out: new.iter().map(|finding| format!("{}:{}: DOEFF126 {}\n  {}\n", finding.rel, finding.range.start.line + 1, finding.message, finding.hint)).collect(),
                err: format!("{PREFIX}{reads}\n{note}\n{PREFIX}{} new bare call(s) of a defk — the change is refused\n", new.len()),
            },
            Outcome::Unjudgeable(reason) => Said { code: 2, out: String::new(), err: format!("{PREFIX}cannot judge — {reason}\n") },
            Outcome::Unparsed(file) => Said { code: 2, out: String::new(), err: format!("{PREFIX}cannot judge — {}\n{}\n", file.reason, file.line()) },
        }
    }
}

/// The exit code of what a run says, after printing its text on stdout and stderr.
pub(super) fn print(said: &Said) -> u8 {
    print!("{}", said.out);
    eprint!("{}", said.err);
    // Said before a host goes on to serve: its own answer does not depend on what happens after.
    let _ = std::io::stdout().flush();
    said.code
}
