//! The walk of the sleep rules (DOEFF210, 211) over the Hy files of a repo.

use std::path::{Path, PathBuf};

use rayon::prelude::*;

use super::draft::Draft;
use super::facts::Language;
use super::hy_files;
use super::source_files::SourceFile;

/// Whole run of the sleep rules: reads and judges, one at a time, the Hy files in the walked range (under the root, and the settings' include) that match the population —
/// if there are named paths, judges only the files under them (the same predicate as the definition rules).
pub(super) struct SleepWalk<'a> {
    pub(super) root: &'a Path,
    pub(super) include: &'a [PathBuf],
    pub(super) focus: Option<&'a [PathBuf]>,
    /// Name of the time measurement.
    pub(super) label: &'static str,
}

impl SleepWalk<'_> {
    /// Drafts per file of the population (the reason for an unreadable file).
    pub(super) fn judge(&self, in_population: impl Fn(&str) -> bool, judge: impl Fn(&SourceFile, &str) -> Vec<Draft> + Sync) -> Vec<Result<Vec<Draft>, String>> {
        let files: Vec<SourceFile> = hy_files::walked(self.root, self.include, self.focus)
            .into_iter()
            .filter(|(rel, _)| in_population(rel))
            .map(|(rel, path)| SourceFile { rel, path, language: Language::Hy })
            .collect();
        crate::timing::timed(self.label, || {
            files
                .par_iter()
                .map(|file| {
                    std::fs::read_to_string(&file.path).map(|source| judge(file, &source)).map_err(|error| format!("{}: could not read: {}", file.rel, error))
                })
                .collect()
        })
    }
}
