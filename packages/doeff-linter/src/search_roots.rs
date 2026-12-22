//! The dirs a module is looked up from, with what a gate's files share of that lookup.

use std::path::PathBuf;

use crate::project::batch_memo::Reads;

/// The project root with the starting dirs nearest first, and how the lookups made from them are shared.
pub(crate) struct SearchRoots<'a> {
    pub(crate) project_root: PathBuf,
    pub(crate) dirs: Vec<PathBuf>,
    reads: Reads<'a>,
}

/// One lookup of these roots: made once for the gate's files when the reads are shared.
pub(crate) struct Keyed<'a> {
    reads: Reads<'a>,
    key: String,
}

impl<'a> SearchRoots<'a> {
    /// The roots `dirs` of the project at `project_root`, their lookups shared as `reads` says.
    pub(crate) fn new(project_root: PathBuf, dirs: Vec<PathBuf>, reads: Reads<'a>) -> Self {
        SearchRoots { project_root, dirs, reads }
    }

    /// Adds `dir` after the dirs there are (a dir already there is not added twice).
    pub(crate) fn add(&mut self, dir: PathBuf) {
        if !self.dirs.contains(&dir) {
            self.dirs.push(dir);
        }
    }

    /// The lookup of `kind` for `name`, keyed by the root and the dirs as they are now. It borrows nothing from these roots.
    pub(crate) fn keyed(&self, kind: &str, name: &str) -> Keyed<'a> {
        let key = match self.reads {
            Reads::Alone => String::new(),
            Reads::Shared(_) => format!("{kind}\0{}\0{:?}\0{name}", self.project_root.display(), self.dirs),
        };
        Keyed { reads: self.reads, key }
    }
}

impl Keyed<'_> {
    /// The value `make()` makes, kept for the gate's other files when the reads are shared.
    pub(crate) fn once<T: Clone + Send + Sync + 'static>(&self, make: impl FnOnce() -> T) -> T {
        self.reads.once(&self.key, make)
    }
}
