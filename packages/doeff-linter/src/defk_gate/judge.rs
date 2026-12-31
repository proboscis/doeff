//! The judgment of the changed files: the hits each has at the tip, less those its base blob already had.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use doeff_complexity::land_gate::Unparsed;
use doeff_indexer::hy_index::source_forms;
use rayon::prelude::*;

use super::change::{ChangedFile, Touched};
use super::gate_reads::GateReads;
use crate::path_dep_flag::PathDependencyDirs;
use crate::project::settings::ProjectSettings;
use crate::project::spelled_callers::BaseCallers;
use crate::project::{self, BareCallHit, BareCallee, Finding, ProjectReport};

/// Ok when the run has no note and no read error, else the reason the run cannot be trusted.
fn trusted(report: &ProjectReport, root: &Path) -> Result<(), String> {
    if let Some(note) = report.notes.first() {
        return Err(format!("{note}{}", if report.notes.len() > 1 { format!(" (and {} more notes)", report.notes.len() - 1) } else { String::new() }));
    }
    if let Some(error) = report.errors.first() {
        return Err(format!("the run could not read something under {}: {error}", root.display()));
    }
    Ok(())
}

/// The new hits of `tip`: those beyond the base's count of the same callee and every one that calls a defk the change made a defk (`fresh`: names including the module).
fn new_among<Hit>(tip: Vec<(Hit, BareCallee)>, base: &[BareCallee], fresh: &BTreeSet<String>) -> Vec<Hit> {
    let mut left: BTreeMap<&BareCallee, usize> = BTreeMap::new();
    base.iter().for_each(|callee| *left.entry(callee).or_default() += 1);
    tip.into_iter()
        .filter(|(_, callee)| {
            if calls_one_of(callee, fresh) {
                return true;
            }
            match left.get_mut(callee) {
                Some(count) if *count > 0 => {
                    *count -= 1;
                    false
                }
                _ => true,
            }
        })
        .map(|(finding, _)| finding)
        .collect()
}

/// Whether the hit calls a defk named in `defks` (names including the module — an argument call names no defk of its own and is never one of them).
fn calls_one_of(callee: &BareCallee, defks: &BTreeSet<String>) -> bool {
    match callee {
        BareCallee::Defk { qualified, .. } => defks.contains(qualified),
        BareCallee::Argument { .. } => false,
    }
}

/// Why the changed files were not all judged.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Stopped {
    /// A file, or what the run read, cannot be judged (the reason).
    Cannot(String),
    /// A changed file has a syntax error, so it cannot be judged.
    Unparsed(Unparsed),
    /// The CPU limit came near while the files were judged for a guest (`FileJudge::may_go_on`).
    NoRoom,
}

impl Stopped {
    /// This stop as the stop of judging `source`, the contents of `rel` after the change: a source with a syntax error is why it could not be judged.
    fn at_tip(self, rel: &str, source: &str) -> Self {
        match self {
            Self::Cannot(reason) if !source_forms::read(source).issues.is_empty() => Self::Unparsed(Unparsed { path: rel.to_string(), reason }),
            other => other,
        }
    }
}

impl From<String> for Stopped {
    /// The stop with `reason`, so a step that fails with a reason alone is passed on with `?`.
    fn from(reason: String) -> Self {
        Self::Cannot(reason)
    }
}

/// One changed file's judgment: its new hits, with two flags on its base blob (judged, had a hit) that the gate's reads line counts.
pub(super) struct FileJudged {
    pub(super) new: Vec<Finding>,
    pub(super) base_judged: bool,
    pub(super) base_had_hits: bool,
}

/// What a one-file run of each changed file of one gate is made with.
pub(super) struct OneFileRun<'a> {
    pub(super) root: &'a Path,
    pub(super) settings: &'a ProjectSettings,
    pub(super) named: &'a PathDependencyDirs,
    pub(super) callers: BaseCallers<'a>,
    pub(super) reads: &'a GateReads,
}

impl OneFileRun<'_> {
    /// The DOEFF126 hits of the run on `source` as the file `rel` (the defks it needs are read from the working tree), or the reason the run cannot be trusted.
    fn hits_in(&self, rel: &str, source: &str) -> Result<Vec<BareCallHit>, String> {
        let (report, hits) = self.reads.run(|reads| {
            let (report, hits, unread) = project::bare_call_hits(self.root, self.settings, self.named, self.callers, reads, self.root.join(rel), source);
            ((report, hits), unread)
        });
        trusted(&report, self.root).map(|()| hits)
    }
}

/// The judge of the changed files of one gate: one run on each text, for as long as it may go on.
pub(super) struct FileJudge<'a> {
    pub(super) run: OneFileRun<'a>,
    /// Whether one more text may be judged, asked before each: a judgment made for another run is stopped when this process's CPU limit comes near.
    pub(super) may_go_on: fn() -> bool,
}

impl FileJudge<'_> {
    /// The judgments of the files `touched` has to judge in their order, or why the first file that was not judged was not.
    ///
    /// The first file is judged alone so the reads most files share (the registry, the lists, the modules a package's files all import) are made once and kept; the rest are judged
    /// on every core. A gate of many files is otherwise one serial process that keeps running alone after the land gate's other linters are done (L27790: 75 files, the gate's wall
    /// ran past 5 seconds with its CPU less than half the wall). The memo is shared: two threads that miss the same read both make it, the value is the same.
    pub(super) fn judge_all(&self, touched: &Touched) -> Result<Vec<FileJudged>, Stopped> {
        let judged: Vec<Result<FileJudged, Stopped>> = match touched.files.split_first() {
            None => Vec::new(),
            Some((first, rest)) => std::iter::once(self.judge(first, &touched.fresh)).chain(rest.par_iter().map(|file| self.judge(file, &touched.fresh)).collect::<Vec<_>>()).collect(),
        };
        // The files are judged in their sorted order, so the first that cannot be judged is the one a serial gate would have stopped at.
        judged.into_iter().collect()
    }

    /// The judgment of one changed file against its contents at the base (`fresh`: the defks the change made), or why it was not judged.
    fn judge(&self, changed: &ChangedFile, fresh: &BTreeSet<String>) -> Result<FileJudged, Stopped> {
        let file = changed.rel.as_str();
        let source = std::fs::read_to_string(self.run.root.join(file)).map_err(|error| format!("cannot read {file}: {error}"))?;
        let tip = crate::timing::timed("defk-calls.gate.file", || self.hits_in(file, &source, "")).map_err(|stopped| stopped.at_tip(file, &source))?;
        // A file with no hit at the tip has nothing that can be new: its base blob is not judged (the usual case, and half of the gate's cost).
        if tip.is_empty() {
            return Ok(FileJudged { new: Vec::new(), base_judged: false, base_had_hits: false });
        }
        let had: Vec<BareCallee> = match &changed.at_base {
            None => Vec::new(),
            Some(blob) => crate::timing::timed("defk-calls.gate.base", || self.hits_in(file, blob, "the base of "))?
                .into_iter()
                .map(|hit| hit.callee)
                .collect(),
        };
        let base_had_hits = !had.is_empty();
        Ok(FileJudged { new: new_among(tip.into_iter().map(|hit| (hit.finding, hit.callee)).collect(), &had, fresh), base_judged: changed.at_base.is_some(), base_had_hits })
    }

    /// The hits of the run on `source` as the file `rel`, or why there are none to trust (`which`: what the reason calls the text, put before `rel`).
    fn hits_in(&self, rel: &str, source: &str, which: &str) -> Result<Vec<BareCallHit>, Stopped> {
        if !(self.may_go_on)() {
            return Err(Stopped::NoRoom);
        }
        self.run.hits_in(rel, source).map_err(|reason| Stopped::Cannot(format!("{which}{rel} cannot be judged: {reason}")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn defk(definition: &str, qualified: &str) -> BareCallee {
        BareCallee::Defk { definition: definition.into(), qualified: qualified.into() }
    }

    #[test]
    fn a_hit_is_new_beyond_the_base_count_of_its_callee_or_when_it_calls_a_defk_the_change_made() {
        let fresh = BTreeSet::from(["app.b.load".to_string()]);
        let base = [defk("run", "app.a.fetch")];
        let tip = vec![
            ("kept", defk("run", "app.a.fetch")),
            ("second", defk("run", "app.a.fetch")),
            ("made-a-defk", defk("run", "app.b.load")),
            ("same-short-name-elsewhere", defk("run", "app.c.load")),
            ("argument", BareCallee::Argument { definition: "run".into(), param: "load".into() }),
        ];
        assert_eq!(new_among(tip, &base, &fresh), vec!["second", "made-a-defk", "same-short-name-elsewhere", "argument"]);
        let base = [defk("run", "app.c.load"), BareCallee::Argument { definition: "run".into(), param: "load".into() }];
        let tip = vec![("same-short-name-elsewhere", defk("run", "app.c.load")), ("argument", BareCallee::Argument { definition: "run".into(), param: "load".into() })];
        assert!(new_among(tip, &base, &fresh).is_empty(), "a hit of the base whose callee only shares the fresh defk's short name is not new");
    }
}
