//! The top-level defks of a repo's Hy files: the one place that says how a file's defks are read and under which key the facts cache keeps them.
//!
//! A whole run looks all the files up together; what it holds is handed to `defk_finder`, which would otherwise look the same files up again one by one. A run on one file looks up only the files its names lead to.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

use super::affected_tests::module_name;
use super::bare_calls::{defk_names_in, DefkNames};
use super::batch_memo::Reads;
use super::facts_cache::{self, NamedFacts, Reach};
use super::rule::ProjectRule;
use super::hy_files::hy_rel_files;

/// The kind under which the facts cache keeps a file's top-level defks. They are decided by the file's contents and its path from the root alone, so only changed files are re-read.
const KIND: &str = "defk-names";

/// The top-level defks of the Hy file `rel` (at `path`) under the module name it has in the repo at `root`, or None when it cannot be read or spells no `(defk`.
fn defk_names_at(root: &Path, rel: &str, path: &Path) -> Option<DefkNames> {
    let source = std::fs::read_to_string(path).ok()?;
    source.contains("(defk").then(|| defk_names_in(&source, &module_name(root, rel)))
}

/// The defks of the Hy files `files`, looked up as `reach` says, as one set (empty if DOEFF126 is disabled).
pub fn defk_names_over(root: &Path, enabled: &BTreeSet<ProjectRule>, reach: Reach, files: &[(String, PathBuf)], reads: Reads<'_>) -> DefkNames {
    let mut all = DefkNames::default();
    if enabled.contains(&ProjectRule::DefkCalledBare) {
        for names in facts_cache::per_file_in_with(reads, reach, root, KIND, "", files, |rel, path| defk_names_at(root, rel, path)) {
            all.extend(&names);
        }
    }
    all
}

/// The defks of the repo's Hy files, file by file.
pub struct RepoDefks<'a> {
    root: &'a Path,
    reads: Reads<'a>,
    /// Path from the root -> defks, for the files looked up together (a file that defines none is there with an empty set).
    listed: BTreeMap<String, Arc<DefkNames>>,
    /// The lookup of one file at a time, opened when a file that is not listed is asked for.
    single: OnceLock<NamedFacts<'a>>,
}

impl<'a> RepoDefks<'a> {
    /// The defks of `files`, looked up together (a whole run). With no files the facts cache is not opened.
    pub fn listed(root: &'a Path, files: &[(String, PathBuf)]) -> Self {
        if files.is_empty() {
            return Self::asked_for(root, Reads::Alone);
        }
        let none = Arc::new(DefkNames::default());
        let mut listed: BTreeMap<String, Arc<DefkNames>> = files.iter().map(|(rel, _)| (rel.clone(), Arc::clone(&none))).collect();
        let compute = |rel: &str, path: &Path| defk_names_at(root, rel, path);
        listed.extend(facts_cache::per_file_finished(root, KIND, files, compute, |names, rel, _| (rel.to_string(), Arc::new(names))));
        RepoDefks { listed, ..Self::asked_for(root, Reads::Alone) }
    }

    /// No file looked up yet: each is looked up when it is asked for (a run on one file), once for all the files a gate judges when `reads` are shared.
    pub fn asked_for(root: &'a Path, reads: Reads<'a>) -> Self {
        RepoDefks { root, reads, listed: BTreeMap::new(), single: OnceLock::new() }
    }

    /// The defks of the listed files as one set.
    pub fn all(&self) -> DefkNames {
        let mut all = DefkNames::default();
        self.listed.values().for_each(|names| all.extend(names));
        all
    }

    /// The defks of the file `rel` (at `path`), after the module name that their full names start with.
    pub(super) fn of_file(&self, rel: &str, path: &Path) -> (String, Arc<DefkNames>) {
        let names = self.listed.get(rel).cloned().unwrap_or_else(|| {
            let single = self.single.get_or_init(|| NamedFacts::open(self.reads, self.root, KIND, ""));
            single.of(rel, path, |rel, path| defk_names_at(self.root, rel, path)).unwrap_or_default()
        });
        (module_name(self.root, rel), names)
    }
}

/// Collects the set of defks for DOEFF126 from the repo's Hy files (only when the rule is enabled — otherwise empty). Reads only files that contain the spelling `(defk`, and
/// makes the top-level defk names into names including the module. Unreadable files are skipped.
pub(super) fn defk_names_for<'a>(root: &'a Path, enabled: &BTreeSet<ProjectRule>) -> RepoDefks<'a> {
    let files = if enabled.contains(&ProjectRule::DefkCalledBare) { hy_rel_files(root) } else { Vec::new() };
    RepoDefks::listed(root, &files)
}
