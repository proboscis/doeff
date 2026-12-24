//! Keeps one answer of the commit hook's child linter in a dir, under the key that names what it depends on.

use serde_json::Value;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// The place of one answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct KeptAnswer {
    dir: PathBuf,
    key: String,
    /// How many answers the dir holds at most.
    limit: usize,
}

/// A report together with where it came from.
pub(super) struct Answered {
    pub(super) report: Value,
    /// Whether the report was kept before (nothing was measured).
    pub(super) reused: bool,
}

impl KeptAnswer {
    /// Names the place of the answer `key` in `dir`, touching no file.
    pub(super) fn new(dir: &Path, key: String, limit: usize) -> Self {
        KeptAnswer { dir: dir.to_path_buf(), key, limit }
    }

    /// Returns the kept report, or the one `measure` returns after keeping it, or the failure of `measure` as Err.
    pub(super) fn read_or_measure<E>(&self, measure: impl FnOnce() -> Result<Value, E>) -> Result<Answered, E> {
        if let Some(report) = self.read() {
            return Ok(Answered { report, reused: true });
        }
        let report = measure()?;
        self.keep(&report);
        Ok(Answered { report, reused: false })
    }

    /// Whether there is a kept report to read.
    pub(super) fn is_kept(&self) -> bool {
        self.read().is_some()
    }

    /// Returns the kept report, None when there is none that can be read as one.
    ///
    /// JSON without a list of violations is not a report: read as an answer it would pass every hit.
    fn read(&self) -> Option<Value> {
        let bytes = std::fs::read(self.file()).ok()?;
        serde_json::from_slice(&bytes).ok().filter(|report: &Value| report["violations"].is_array())
    }

    /// Writes the report to its place, removing the oldest answers beyond the limit.
    ///
    /// It is placed by rename. A failure only loses the reuse.
    fn keep(&self, report: &Value) {
        if std::fs::create_dir_all(&self.dir).is_err() {
            return;
        }
        let partial = self.dir.join(format!("{}.partial-{}", self.key, std::process::id()));
        if std::fs::write(&partial, report.to_string()).is_err() || std::fs::rename(&partial, self.file()).is_err() {
            let _ = std::fs::remove_file(&partial);
            return;
        }
        let Ok(entries) = std::fs::read_dir(&self.dir) else { return };
        let mut kept: Vec<(SystemTime, PathBuf)> = entries
            .flatten()
            .filter(|e| e.path().extension().is_some_and(|x| x == "json"))
            .filter_map(|e| Some((e.metadata().ok()?.modified().ok()?, e.path())))
            .collect();
        kept.sort();
        let surplus = kept.len().saturating_sub(self.limit);
        for (_, path) in kept.into_iter().take(surplus) {
            let _ = std::fs::remove_file(path);
        }
    }

    /// The file of the answer.
    fn file(&self) -> PathBuf {
        self.dir.join(format!("{}.json", self.key))
    }
}
