//! The judgment of the changed files: the hits each has at the tip, less those its base blob already had.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use rayon::prelude::*;

use crate::path_dep_flag::PathDependencyDirs;
use crate::project::batch_memo::Reads;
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

/// One changed file's judgment: its new hits, with two flags on its base blob (judged, had a hit) that the gate's reads line counts.
pub(super) struct FileJudged {
    pub(super) new: Vec<Finding>,
    pub(super) base_judged: bool,
    pub(super) base_had_hits: bool,
}

/// What every changed file of one gate is judged with.
pub(super) struct FileJudge<'a> {
    pub(super) root: &'a Path,
    pub(super) settings: &'a ProjectSettings,
    pub(super) named: &'a PathDependencyDirs,
    pub(super) callers: BaseCallers<'a>,
    pub(super) reads: Reads<'a>,
    /// The defks the change made (names including the module).
    pub(super) fresh: &'a BTreeSet<String>,
}

impl FileJudge<'_> {
    /// The judgments of `blobs` (each changed file with its contents at the base) in their order, or the reason of the first file that cannot be judged.
    ///
    /// The first file is judged alone so the reads most files share (the registry, the lists, the modules a package's files all import) are made once and kept; the rest are judged
    /// on every core. A gate of many files is otherwise one serial process that keeps running alone after the land gate's other linters are done (L27790: 75 files, the gate's wall
    /// ran past 5 seconds with its CPU less than half the wall). The memo is shared: two threads that miss the same read both make it, the value is the same.
    pub(super) fn judge_all(&self, blobs: &[(String, Option<String>)]) -> Result<Vec<FileJudged>, String> {
        let judge = |(file, blob): &(String, Option<String>)| self.judge(file, blob.as_deref());
        let judged: Vec<Result<FileJudged, String>> = match blobs.split_first() {
            None => Vec::new(),
            Some((first, rest)) => std::iter::once(judge(first)).chain(rest.par_iter().map(judge).collect::<Vec<_>>()).collect(),
        };
        // The files are judged in their sorted order, so the first that cannot be judged is the one a serial gate would have stopped at.
        judged.into_iter().collect()
    }

    /// The judgment of one changed file against its base blob (`blob`: None when the base has no such file), or the reason it cannot be judged.
    fn judge(&self, file: &str, blob: Option<&str>) -> Result<FileJudged, String> {
        let source = std::fs::read_to_string(self.root.join(file)).map_err(|error| format!("cannot read {file}: {error}"))?;
        let tip = crate::timing::timed("defk-calls.gate.file", || self.hits_in(file, &source)).map_err(|reason| format!("{file} cannot be judged: {reason}"))?;
        // A file with no hit at the tip has nothing that can be new: its base blob is not judged (the usual case, and half of the gate's cost).
        if tip.is_empty() {
            return Ok(FileJudged { new: Vec::new(), base_judged: false, base_had_hits: false });
        }
        let had: Vec<BareCallee> = match blob {
            None => Vec::new(),
            Some(blob) => crate::timing::timed("defk-calls.gate.base", || self.hits_in(file, blob))
                .map_err(|reason| format!("the base of {file} cannot be judged: {reason}"))?
                .into_iter()
                .map(|hit| hit.callee)
                .collect(),
        };
        let base_had_hits = !had.is_empty();
        Ok(FileJudged { new: new_among(tip.into_iter().map(|hit| (hit.finding, hit.callee)).collect(), &had, self.fresh), base_judged: blob.is_some(), base_had_hits })
    }

    /// The DOEFF126 hits of one one-file run of `source` as the file `rel` (the defks it needs are read from the working tree), or the reason the run cannot be trusted.
    fn hits_in(&self, rel: &str, source: &str) -> Result<Vec<BareCallHit>, String> {
        let (report, hits) = project::bare_call_hits(self.root, self.settings, self.named, self.callers, self.reads, self.root.join(rel), source);
        trusted(&report, self.root).map(|()| hits)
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
