//! The dirs a module is looked up from, with what a gate's files share of that lookup.

use std::path::PathBuf;

use crate::project::batch_memo::Reads;

/// The project root with the starting dirs, nearest first, and how the lookups made from them are shared.
pub(crate) struct SearchRoots<'a> {
    pub(crate) project_root: PathBuf,
    pub(crate) dirs: Vec<PathBuf>,
    reads: Reads<'a>,
    /// The part of every shared key that the root and the dirs decide (empty unless the reads are shared).
    prefix: String,
}

impl<'a> SearchRoots<'a> {
    /// The roots `dirs` of the project at `project_root`, with nothing shared.
    pub(crate) fn new(project_root: PathBuf, dirs: Vec<PathBuf>) -> Self {
        SearchRoots { project_root, dirs, reads: Reads::Alone, prefix: String::new() }
    }

    /// The same roots with their lookups shared as `reads` says, keyed by the dirs as they are now.
    pub(crate) fn sharing(mut self, reads: Reads<'a>) -> Self {
        self.prefix = format!("{}\0{:?}", self.project_root.display(), self.dirs);
        self.reads = reads;
        self
    }

    /// Adds `dir` after the dirs there are (a dir already there is not added twice); more dirs end the sharing, since the keys were made from the dirs before.
    pub(crate) fn add(&mut self, dir: PathBuf) {
        if !self.dirs.contains(&dir) {
            self.dirs.push(dir);
            self.reads = Reads::Alone;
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
