//! The dirs a module is looked up from, with what a gate's files share of that lookup.

use std::hash::{Hash, Hasher};
use std::ops::Deref;
use std::path::PathBuf;
use std::sync::Arc;

use crate::project::batch_memo::{BatchMemo, MemoKey, Reads};
use crate::project::file_stamp::Stamp;

/// Dirs in lookup order held as the key part of a shared lookup, whose clones share one list with one precomputed hash.
/// A gate asks tens of thousands of lookups of the same few dozen dirs, where copying then hashing each path per lookup cost more CPU than the lookups themselves.
#[derive(Debug, Clone)]
pub struct DirList {
    dirs: Arc<[PathBuf]>,
    digest: u64,
}

impl From<Vec<PathBuf>> for DirList {
    /// The list of `dirs` in their order.
    fn from(dirs: Vec<PathBuf>) -> Self {
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        dirs.hash(&mut hasher);
        DirList { dirs: dirs.into(), digest: hasher.finish() }
    }
}

impl Deref for DirList {
    /// The list is read as the slice of its dirs.
    type Target = [PathBuf];

    /// The dirs in lookup order.
    fn deref(&self) -> &[PathBuf] {
        &self.dirs
    }
}

impl PartialEq for DirList {
    /// Whether both hold the same dirs in the same order (the paths are compared only when the lists are not the same one).
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.dirs, &other.dirs) || (self.digest == other.digest && self.dirs == other.dirs)
    }
}

impl Eq for DirList {}

impl Hash for DirList {
    /// Feeds the hash taken when the list was made.
    fn hash<H: Hasher>(&self, state: &mut H) {
        state.write_u64(self.digest);
    }
}

/// The project root with the starting dirs nearest first, whose lookups are shared as the reads say.
pub(crate) struct SearchRoots<'a> {
    pub(crate) project_root: PathBuf,
    pub(crate) dirs: DirList,
    reads: Reads<'a>,
}

/// What one lookup of the resolver is about, besides the root and the dirs.
#[derive(Clone, PartialEq, Eq, Hash)]
pub enum SearchLookup {
    /// The canonical name of `name` written in a file of the dir `from`.
    Origin { from: Option<PathBuf>, name: String },
    /// The file of `module` looked up from the file's dir `from`.
    ModuleFile { from: Option<PathBuf>, module: String },
    /// The names the import forms of `file` spell, as it was when read.
    ImportedNames { file: PathBuf, stamp: Stamp },
    /// The import starting dirs above the files of `dir`.
    NearRoots { dir: Option<PathBuf> },
    /// The reading of `file` as it was when read.
    OriginFacts { file: PathBuf, stamp: Stamp },
}

/// One lookup of these roots: made once for the gate's files when the reads are shared.
pub(crate) struct Keyed<'a> {
    shared: Option<(&'a BatchMemo, MemoKey)>,
}

impl<'a> SearchRoots<'a> {
    /// The roots `dirs` of the project at `project_root`, their lookups shared as `reads` says.
    pub(crate) fn new(project_root: PathBuf, dirs: DirList, reads: Reads<'a>) -> Self {
        SearchRoots { project_root, dirs, reads }
    }

    /// Adds `dir` after the dirs there are (a dir already there is not added twice).
    pub(crate) fn add(&mut self, dir: PathBuf) {
        if !self.dirs.contains(&dir) {
            self.dirs = self.dirs.iter().cloned().chain([dir]).collect::<Vec<_>>().into();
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lists_of_the_same_dirs_are_one_key_and_another_order_is_another() {
        let list = |dirs: &[&str]| DirList::from(dirs.iter().map(PathBuf::from).collect::<Vec<_>>());
        let held = std::collections::HashSet::from([list(&["a", "b"])]);
        assert!(held.contains(&list(&["a", "b"])), "a list made again holds the same dirs");
        assert!(!held.contains(&list(&["b", "a"])), "the order decides which file a module is");
        assert!(!held.contains(&list(&["a"])));
    }
}
