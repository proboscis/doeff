//! The dirs a module is looked up from, with what a gate's files share of that lookup.

use std::path::PathBuf;

use crate::project::batch_memo::{BatchMemo, MemoKey, Reads};
use crate::project::file_stamp::Stamp;

/// The project root with the starting dirs nearest first, whose lookups are shared as the reads say.
pub(crate) struct SearchRoots<'a> {
    pub(crate) project_root: PathBuf,
    pub(crate) dirs: Vec<PathBuf>,
    reads: Reads<'a>,
}

/// What one lookup of the resolver is about, besides the root and the dirs.
#[derive(Clone, PartialEq, Eq, Hash)]
pub enum SearchLookup {
    /// The canonical name of `name` written in a file of the dir `from`.
    Origin { from: Option<PathBuf>, name: String },
    /// The file of `module` looked up from the file's dir `from`.
    ModuleFile { from: Option<PathBuf>, module: String },
    /// The reading of `file` as it was when read.
    OriginFacts { file: PathBuf, stamp: Stamp },
}

/// One lookup of these roots: made once for the gate's files when the reads are shared.
pub(crate) struct Keyed<'a> {
    shared: Option<(&'a BatchMemo, MemoKey)>,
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

    /// The lookup `lookup` makes, keyed by the root and the dirs as they are now (built only when the reads are shared). It borrows nothing from these roots.
    pub(crate) fn keyed(&self, lookup: impl FnOnce() -> SearchLookup) -> Keyed<'a> {
        let shared = match self.reads {
            Reads::Alone => None,
            Reads::Shared(memo) => Some((memo, MemoKey::Search { project_root: self.project_root.clone(), dirs: self.dirs.clone(), lookup: lookup() })),
        };
        Keyed { shared }
    }
}

impl Keyed<'_> {
    /// The value `make()` makes, kept for the gate's other files when the reads are shared.
    pub(crate) fn once<T: Clone + Send + Sync + 'static>(&self, make: impl FnOnce() -> T) -> T {
        match &self.shared {
            Some((memo, key)) => memo.once(key.clone(), make),
            None => make(),
        }
    }
}
