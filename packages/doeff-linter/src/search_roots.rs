//! The dirs a module is looked up from, with what a gate's files share of that lookup.

use std::path::{Path, PathBuf};

use crate::project::batch_memo::Reads;

/// The project root with the starting dirs nearest first, and with how the lookups made from them are shared.
pub(crate) struct SearchRoots<'a> {
    pub(crate) project_root: PathBuf,
    pub(crate) dirs: Vec<PathBuf>,
    reads: Reads<'a>,
    /// The part of every shared key that the root and the dirs decide.
    prefix: String,
}

/// The part of a shared key that the root and the dirs decide.
fn prefix_of(project_root: &Path, dirs: &[PathBuf]) -> String {
    format!("{}\0{:?}", project_root.display(), dirs)
}

impl<'a> SearchRoots<'a> {
    /// The roots `dirs` of the project at `project_root`, their lookups shared as `reads` says.
    pub(crate) fn new(project_root: PathBuf, dirs: Vec<PathBuf>, reads: Reads<'a>) -> Self {
        let prefix = prefix_of(&project_root, &dirs);
        SearchRoots { project_root, dirs, reads, prefix }
    }

    /// Adds `dir` after the dirs there are (a dir already there is not added twice), and keys the shared lookups by the dirs as they are now.
    pub(crate) fn add(&mut self, dir: PathBuf) {
        if !self.dirs.contains(&dir) {
            self.dirs.push(dir);
            self.prefix = prefix_of(&self.project_root, &self.dirs);
        }
    }

    /// How the lookups are shared.
    pub(crate) fn reads(&self) -> Reads<'a> {
        self.reads
    }

    /// The key of the lookup of `kind` for `name` among the shared ones of these roots.
    pub(crate) fn key(&self, kind: &str, name: &str) -> String {
        format!("{kind}\0{}\0{name}", self.prefix)
    }
}
