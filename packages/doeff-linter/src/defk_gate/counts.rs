//! The counts file of `defk-calls`: what `count` writes of the base tree, read back by `gate` only when it is of the same base, format and linter build.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};

use super::outcome::Outcome;
use super::tree::GitTree;
use crate::build_info::INPUT_KEY;
use crate::path_dep_flag::PathDependencyDirs;
use crate::project::batch_memo::Reads;
use crate::project::rule::ProjectRule;
use crate::project::spell_index::SpellIndex;
use crate::project::{self, bare_calls, facts_cache, path_dependencies};

/// Bumped when the shape of the counts file changes (a file of another format is not read).
const FORMAT: u32 = 3;

/// What `count` writes: the base the gate may compare against.
#[derive(Debug, Serialize, Deserialize)]
pub(super) struct Counts {
    format: u32,
    /// The commit the base tree was at (`git rev-parse HEAD` of the repo `count` ran in).
    rev: String,
    /// The linter build (`INPUT_KEY`): a hit is what this build says, so another build's counts are not compared.
    linter: String,
    /// How many defks the base tree's Hy files define (the names the gate reads from the fact cache `count` warmed).
    pub(super) defks: usize,
    /// Which of the base tree's Hy files spell each name the tree defines: the gate finds the callers of a changed definition from it instead of reading the repo.
    pub(super) callers: SpellIndex,
}

/// The counts of the base tree, or the reason the base cannot be trusted: not at a commit, or a path dependency is missing (making them warms the fact cache of the defk names).
fn counts_of(root: &Path, named: &PathDependencyDirs) -> Result<Counts, String> {
    let rev = GitTree::open(root)?.head;
    if let Some(note) = path_dependencies::missing_notes(root, named).first() {
        return Err(format!("the base tree cannot be judged: {note}"));
    }
    let files: Vec<(String, PathBuf)> = project::hy_files::collect(root).into_iter().filter_map(|path| project::relative_path(root, &path).map(|rel| (rel, path))).collect();
    let rules = BTreeSet::from([ProjectRule::DefkCalledBare]);
    let defks = crate::timing::timed("defk-calls.count", || bare_calls::defk_names_over(root, &rules, facts_cache::Reach::Whole, &files, Reads::Alone)).len();
    let callers = crate::timing::timed("defk-calls.count.callers", || SpellIndex::build(root, &files));
    Ok(Counts { format: FORMAT, rev, linter: INPUT_KEY.to_string(), defks, callers })
}

/// The base tree's counts spelled as one line of JSON, or the reason there are none.
fn counts_json(root: &Path, named: &PathDependencyDirs) -> Result<String, String> {
    serde_json::to_string(&counts_of(root, named)?).map_err(|error| format!("cannot turn the counts into JSON: {error}"))
}

/// The outcome that tells the base tree's counts as one line of JSON, or why there are none (it also warms the fact cache of the defk names the gate reads).
pub fn count(root: &Path, named: &PathDependencyDirs) -> Outcome {
    match counts_json(root, named) {
        Ok(text) => Outcome::Passed(vec![text]),
        Err(reason) => Outcome::Unjudgeable(reason),
    }
}

/// The outcome of writing the base tree's counts to the file `out`, or why it could not be done (it also warms the fact cache of the defk names the gate reads).
pub fn count_to(root: &Path, named: &PathDependencyDirs, out: &Path) -> Outcome {
    match counts_json(root, named).and_then(|text| write_atomic(out, text.as_bytes())) {
        Ok(()) => Outcome::Passed(Vec::new()),
        Err(reason) => Outcome::Unjudgeable(reason),
    }
}

/// Places `bytes` at `path` through a temporary file in the same dir (created when missing) so a reader never sees half a file, or tells why it could not.
fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), String> {
    if let Some(parent) = path.parent().filter(|parent| !parent.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent).map_err(|error| format!("cannot create {}: {error}", parent.display()))?;
    }
    let partial = path.with_extension(format!("partial-{}", std::process::id()));
    std::fs::write(&partial, bytes).map_err(|error| format!("cannot write {}: {error}", partial.display()))?;
    std::fs::rename(&partial, path).map_err(|error| {
        let _ = std::fs::remove_file(&partial);
        format!("cannot place {}: {error}", path.display())
    })
}

/// The text of the counts file at `path`, or the reason it cannot be read.
fn counts_text(path: &Path) -> Result<String, String> {
    std::fs::read_to_string(path).map_err(|error| format!("the counts file {} cannot be read: {error} (run `defk-calls count --out` in the base tree first)", path.display()))
}

/// The counts `text` holds, or the reason they are not those of `base` (`path` is the file it was read from, named in the reason).
fn counts_in(text: &str, path: &Path, base: &str) -> Result<Counts, String> {
    let counts: Counts = serde_json::from_str(text).map_err(|error| format!("the counts file {} is broken: {error}", path.display()))?;
    if counts.format != FORMAT {
        return Err(format!("the counts file {} has format {} (this build reads {FORMAT}) — write it again with `count`", path.display(), counts.format));
    }
    if counts.rev != base {
        return Err(format!("the counts file {} was written at rev {} but --base is {base} — write it again with `count` at the base", path.display(), counts.rev));
    }
    if counts.linter != INPUT_KEY {
        return Err(format!("the counts file {} was written by another linter build ({}) — write it again with `count`", path.display(), counts.linter));
    }
    Ok(counts)
}

/// The counts files read against one base, the last one kept by the text it was read from: the counts files of two rows hold the same text.
pub(super) struct BaseCounts {
    base: String,
    last: Mutex<Option<(String, Arc<Counts>)>>,
}

impl BaseCounts {
    /// The reader of the counts files written at the commit `base`, with none read yet.
    pub(super) fn of(base: String) -> Self {
        Self { base, last: Mutex::new(None) }
    }

    /// The counts the file at `path` holds (kept for the next file of the same text), or the reason they are not those of the base.
    pub(super) fn at(&self, path: &Path) -> Result<Arc<Counts>, String> {
        let text = counts_text(path)?;
        let mut last = self.last.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some((read, counts)) = last.as_ref() {
            if *read == text {
                return Ok(counts.clone());
            }
        }
        let counts = Arc::new(counts_in(&text, path, &self.base)?);
        *last = Some((text, counts.clone()));
        Ok(counts)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read_counts(path: &Path, base: &str) -> Result<Counts, String> {
        counts_in(&counts_text(path)?, path, base)
    }

    #[test]
    fn a_rev_that_is_not_a_counts_rev_is_refused_with_both_revs_in_the_reason() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("counts.json");
        let counts = Counts { format: FORMAT, rev: "aaa".into(), linter: INPUT_KEY.to_string(), defks: 0, callers: SpellIndex::default() };
        std::fs::write(&path, serde_json::to_string(&counts).unwrap()).unwrap();
        assert!(read_counts(&path, "aaa").is_ok());
        let reason = read_counts(&path, "bbb").unwrap_err();
        assert!(reason.contains("aaa") && reason.contains("bbb"), "{reason}");
    }

    #[test]
    fn counts_of_another_format_or_linter_build_or_a_broken_file_are_refused() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("counts.json");
        let mut counts = Counts { format: FORMAT + 1, rev: "aaa".into(), linter: INPUT_KEY.to_string(), defks: 0, callers: SpellIndex::default() };
        std::fs::write(&path, serde_json::to_string(&counts).unwrap()).unwrap();
        assert!(read_counts(&path, "aaa").unwrap_err().contains("format"));
        counts.format = FORMAT;
        counts.linter = "another-build".into();
        std::fs::write(&path, serde_json::to_string(&counts).unwrap()).unwrap();
        assert!(read_counts(&path, "aaa").unwrap_err().contains("another linter build"));
        std::fs::write(&path, "{ nope").unwrap();
        assert!(read_counts(&path, "aaa").unwrap_err().contains("broken"));
        assert!(read_counts(&dir.path().join("absent.json"), "aaa").unwrap_err().contains("cannot be read"));
    }

    #[test]
    fn the_atomic_write_places_the_whole_file_and_creates_the_dir() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("deep/er/counts.json");
        write_atomic(&path, b"{}").unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "{}");
        assert_eq!(std::fs::read_dir(path.parent().unwrap()).unwrap().count(), 1, "no partial file is left");
    }
}
