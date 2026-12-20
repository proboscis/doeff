//! One commit of a comparison read as a tree — the base, or the commit after the change (`--head`) — and the entries of one of its dirs. A reader that needs a
//! commit (the move of a file, the declaration read at both sides) takes a `CommitTree`, so the work tree and the index never reach it: the narrowing is the one
//! `as_commit` of `BaseTree` and `ChangedTree`. Everything is read through the base's one `git cat-file --batch`.

use std::path::Path;

use super::{read_in, BaseTree, CatFile, CommitId, FileRead, Listings, Object};

mod grep;

pub(crate) use grep::{grep_lines, GrepHit};

/// The kind of a tree entry, read from the mode git writes (`100644`, `100755`, `120000`, `40000`, `160000` — any other mode is a tree git did not write).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum EntryMode {
    File,
    Executable,
    Symlink,
    Dir,
    Submodule,
}

impl EntryMode {
    /// The kind the mode `mode` names (Err for a mode git does not write).
    fn of(mode: &[u8]) -> Result<EntryMode, String> {
        match mode {
            b"100644" => Ok(EntryMode::File),
            b"100755" => Ok(EntryMode::Executable),
            b"120000" => Ok(EntryMode::Symlink),
            b"40000" => Ok(EntryMode::Dir),
            b"160000" => Ok(EntryMode::Submodule),
            other => Err(format!("git cat-file: a tree entry has the mode {:?}", String::from_utf8_lossy(other))),
        }
    }
}

/// One entry of a tree object (its name, its kind, the hex id of its object).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TreeEntry {
    pub(crate) name: String,
    pub(crate) mode: EntryMode,
    pub(crate) oid: String,
}

/// The entries of a tree object (the body is `<mode> <name>\0<20-byte id>` per entry).
pub(super) fn tree_entries(body: &[u8]) -> Result<Vec<TreeEntry>, String> {
    let mut entries = Vec::new();
    let mut rest = body;
    while !rest.is_empty() {
        let space = rest.iter().position(|b| *b == b' ').ok_or("git cat-file: a tree entry has no mode")?;
        let nul = rest.iter().position(|b| *b == 0).ok_or("git cat-file: a tree entry has no end")?;
        if nul < space || rest.len() < nul + 21 {
            return Err("git cat-file: a tree entry is cut short".to_string());
        }
        let oid = rest[nul + 1..nul + 21].iter().map(|b| format!("{:02x}", b)).collect();
        entries.push(TreeEntry { name: String::from_utf8_lossy(&rest[space + 1..nul]).into_owned(), mode: EntryMode::of(&rest[..space])?, oid });
        rest = &rest[nul + 21..];
    }
    Ok(entries)
}

/// One worker of `CommitTree::read_apart`: the files `chunk` of the commit `commit` (`at` names it in a reason), each read by its mode through the worker's own
/// `git cat-file --batch` (started on the first read and started again after a failed one) and made into `T` by `make`, in the order of `chunk`.
fn read_chunk<T>(repo: &Path, commit: &str, at: &str, chunk: &[&str], make: &impl Fn(FileRead) -> T) -> Vec<T> {
    let mut cat: Option<CatFile> = None;
    let mut ask = |name: &str| -> Result<Object, String> {
        match cat.take().map_or_else(|| CatFile::start(repo), Ok) {
            Ok(mut started) => {
                let object = started.object(name);
                if object.is_ok() {
                    cat = Some(started);
                }
                object
            }
            Err(reason) => Err(reason),
        }
    };
    // The modes are read per worker: a tree read through another worker's batch would serialize the workers again.
    let mut listings = Listings::new();
    chunk.iter().map(|rel| make(read_in(&mut listings, commit, rel, at, &mut ask))).collect()
}

/// Which commit a `CommitTree` reads.
enum At<'a> {
    /// The base (its file reads are the base's, counted in `blobs_read`).
    Base,
    /// The commit after the change.
    Head(&'a CommitId),
}

/// One commit of the comparison, read through the base's batch.
pub(crate) struct CommitTree<'a> {
    base: &'a BaseTree,
    at: At<'a>,
}

impl<'a> CommitTree<'a> {
    /// The base commit of `base`.
    pub(super) fn base(base: &'a BaseTree) -> CommitTree<'a> {
        CommitTree { base, at: At::Base }
    }

    /// The commit `commit` after the change, read through `base`'s batch.
    pub(super) fn head(base: &'a BaseTree, commit: &'a CommitId) -> CommitTree<'a> {
        CommitTree { base, at: At::Head(commit) }
    }

    /// The id of the commit read.
    fn commit(&self) -> &CommitId {
        match self.at {
            At::Base => &self.base.commit,
            At::Head(commit) => commit,
        }
    }

    /// A file of the commit: absent if it has no such path, a link if it is a symlink or a submodule, unreadable if git fails or the bytes are not UTF-8.
    pub(crate) fn read(&self, rel: &str) -> FileRead {
        match self.at {
            At::Base => self.base.read(rel),
            At::Head(commit) => self.base.reader.read_at(&self.base.repo, commit, rel, &format!("at {}", commit.0)),
        }
    }

    /// How many git processes of their own read `files` files of the commit at once: one per `PER_WORKER` files, at most one per core the run may use and `MOST_WORKERS`
    /// (1 = the files are read through the base's batch).
    pub(crate) fn workers_for(files: usize) -> usize {
        const PER_WORKER: usize = 256;
        const MOST_WORKERS: usize = 8;
        let cores = std::thread::available_parallelism().map_or(1, |n| n.get());
        (files / PER_WORKER).min(cores).min(MOST_WORKERS).max(1)
    }

    /// The files `paths` of the commit read by `workers` git processes of their own at once (each worker has one `git cat-file --batch`, started on its first file and
    /// started again after a failed one) and made into `T` by `make` (in the worker), in the order of `paths`. A file that cannot be read is what `read` gives for it.
    pub(crate) fn read_apart<T: Send>(&self, paths: &[&str], workers: usize, make: impl Fn(FileRead) -> T + Sync) -> Vec<T> {
        let (repo, commit) = (&self.base.repo, &self.commit().0);
        let at = format!("at {}", commit);
        let per = paths.len().div_ceil(workers.max(1)).max(1);
        std::thread::scope(|scope| {
            let handles: Vec<_> = paths
                .chunks(per)
                .map(|chunk| {
                    let (at, make) = (&at, &make);
                    scope.spawn(move || read_chunk(repo, commit, at, chunk, make))
                })
                .collect();
            handles.into_iter().flat_map(|handle| handle.join().unwrap_or_else(|panic| std::panic::resume_unwind(panic))).collect()
        })
    }

    /// The files under the dir `dir` of the commit (`""` for the root), in path order (empty if the commit has no such dir).
    pub(crate) fn files_under(&self, dir: &str) -> Result<Vec<String>, String> {
        self.base.reader.files_under(&self.base.repo, self.commit(), dir)
    }

    /// The entries of the dir `dir` of the commit (None if it has no such dir — one tree read).
    pub(crate) fn listing(&self, dir: &str) -> Result<Option<Vec<TreeEntry>>, String> {
        match self.base.reader.object(&self.base.repo, &format!("{}:{}", self.commit().0, dir.trim_end_matches('/')))? {
            Object::Found { kind, body, .. } if kind == "tree" => tree_entries(&body).map(Some),
            _ => Ok(None),
        }
    }
}
