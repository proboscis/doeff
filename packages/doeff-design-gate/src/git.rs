//! The base commit and what is read at it, and the tree after the change (the work tree, the staged index, or a commit). The gate reads the declaration, the ledgers,
//! and the approvals only at the base, so a change cannot loosen what judges it.
//!
//! The number of git processes a judgment starts does not grow with the number of paths: one `git cat-file --batch` that resolves the base and `--head`, reads every
//! file at the base and in the index or the commit after the change, and lists the dirs a declaration glob names from their tree objects — plus, for `--index`,
//! one `git ls-files -s -z` to read the index modes, since `cat-file` reads only objects and the index stores modes outside any tree object (`--head` starts
//! only `["cat-file"]`; `--index` starts `["cat-file", "ls-files"]`). (A process per file spent most of the gate's seconds on a land of a few hundred files, and
//! `rev-parse` with an `ls-tree -r` of the whole base spent 230 ms of a 400 ms run on a repo of 28,806 paths.) Each object is read once: a second read of the
//! same name is answered from memory. Only `cohesion --include-meso` lists the whole base (`paths`, one `ls-tree`). A comparison of two commits reads, for a move
//! (`moves`), the entries of each dir a path was added to once at each side through the same batch (`CommitTree::listing`).
//!
//! A path is read by its git mode, not only by its object: a symlink (mode 120000 — its blob is the path it points at) and a submodule (160000 — a commit
//! of another repo) hold no source, so every reader is given `FileRead::Link` for them, never their blob as a file's text (a symlink `x.py` was parsed as
//! Python and failed every land that added one). A commit's mode is read from the tree of the path's dir (one tree read
//! per dir, kept), the index's from that one `git ls-files -s -z`, the work tree's from the path's own metadata.

use std::cell::{Cell, OnceCell, RefCell};
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

use serde::Serialize;

mod commit_tree;

pub(crate) use commit_tree::{grep_lines, CommitTree, EntryMode, GrepHit, TreeEntry};
use commit_tree::tree_entries;

/// A commit id checked to be 40 hex digits and to name a commit of the repo (the field is private: the only ways to make one are `CommitId::resolve` and the batch's
/// `resolve`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CommitId(String);

/// What a path is at the base.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum FileRead {
    Present(String),
    Absent,
    Unreadable(String),
    /// A git link: the path holds no source of its own (the file a symlink points at is read under its own path).
    Link(LinkKind),
}

/// The kind of a git link — an entry with no source of its own: a symlink (mode 120000) or a submodule (mode 160000).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum LinkKind {
    Symlink,
    Submodule,
}

impl LinkKind {
    /// The link a tree entry of the kind `mode` is (None for a file, an executable, or a dir).
    fn of(mode: EntryMode) -> Option<LinkKind> {
        match mode {
            EntryMode::Symlink => Some(LinkKind::Symlink),
            EntryMode::Submodule => Some(LinkKind::Submodule),
            EntryMode::File | EntryMode::Executable | EntryMode::Dir => None,
        }
    }
}

/// The repo the gate runs in and its base commit, with the one `git cat-file --batch` of the run.
pub(crate) struct BaseTree {
    repo: PathBuf,
    commit: CommitId,
    reader: Batch,
    /// Files read at the base (each name once — a second read is answered from memory and not counted).
    blobs_read: Cell<usize>,
}

/// Where the tree after the change is read: the work tree (the default), the staged index (`--index` — the index `GIT_INDEX_FILE` names, else the repo's), or a
/// commit (`--head <sha>`). A commit hook judges what it commits and a push hook what it pushes, so neither can be passed by a work tree that differs from it.
pub(crate) enum ReadSource {
    Worktree,
    Index,
    Commit(String),
}

/// The tree after the change, read where `ReadSource` says (the index and a commit through the base's `git cat-file --batch`).
pub(crate) struct ChangedTree<'a> {
    base: &'a BaseTree,
    at: ChangedAt,
}

enum ChangedAt {
    Worktree,
    /// The index, with its links (one `git ls-files -s`, read on the first read of a path).
    Index(OnceCell<Result<HashMap<String, LinkKind>, String>>),
    Commit(CommitId),
}

/// One `git cat-file --batch` started on the first read and started again after a failed one, and what it has read by object name.
struct Batch {
    cat: RefCell<Option<CatFile>>,
    read: RefCell<HashMap<String, FileRead>>,
    /// The entries of each tree read for the mode of a path (`<commit>:<dir>` → None when the commit has no such dir).
    listings: RefCell<Listings>,
}

/// Tree entries by tree name (`<commit>:<dir>`), None when the commit has no such dir.
type Listings = HashMap<String, Option<Vec<TreeEntry>>>;

/// The running `git cat-file --batch` (killed and waited for on drop, so a gate stopped early leaves no git behind).
struct CatFile {
    child: Child,
    input: ChildStdin,
    output: BufReader<ChildStdout>,
}

/// What `git cat-file --batch` says of one name.
enum Object {
    Missing,
    Found { id: String, kind: String, body: Vec<u8> },
}

impl CatFile {
    fn start(repo: &Path) -> Result<CatFile, String> {
        let mut child = Command::new("git")
            .args(["cat-file", "--batch"])
            .current_dir(repo)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| format!("cannot start git cat-file: {}", e))?;
        let input = child.stdin.take().ok_or("git cat-file has no stdin")?;
        let output = BufReader::new(child.stdout.take().ok_or("git cat-file has no stdout")?);
        Ok(CatFile { child, input, output })
    }

    /// One object by name (the header is read from the right, so a name with spaces is read as one name).
    fn object(&mut self, name: &str) -> Result<Object, String> {
        if name.contains('\n') {
            return Err(format!("git cat-file: {:?} holds a line break", name));
        }
        writeln!(self.input, "{}", name).and_then(|_| self.input.flush()).map_err(|e| format!("git cat-file: {}", e))?;
        let mut header = String::new();
        self.output.read_line(&mut header).map_err(|e| format!("git cat-file: {}", e))?;
        let header = header.trim_end();
        if header.ends_with(" missing") {
            return Ok(Object::Missing);
        }
        let fields: Vec<&str> = header.split(' ').collect();
        let [id, kind, size] = fields.as_slice() else { return Err(format!("git cat-file: {} gives {:?}", name, header)) };
        let size: usize = size.parse().map_err(|_| format!("git cat-file: unreadable header {:?}", header))?;
        let mut body = vec![0; size + 1];
        self.output.read_exact(&mut body).map_err(|e| format!("git cat-file: {}", e))?;
        body.truncate(size);
        Ok(Object::Found { id: id.to_string(), kind: kind.to_string(), body })
    }
}

impl Drop for CatFile {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn git(repo: &Path, args: &[&str]) -> Result<Vec<u8>, String> {
    let output = Command::new("git").args(args).current_dir(repo).stdin(Stdio::null()).output().map_err(|e| format!("cannot start git: {}", e))?;
    if output.status.success() {
        Ok(output.stdout)
    } else {
        Err(format!("git {} failed: {}", args.join(" "), String::from_utf8_lossy(&output.stderr).trim()))
    }
}

fn commit_id(reference: &str, id: &str) -> Result<CommitId, String> {
    if id.len() == 40 && id.bytes().all(|b| b.is_ascii_hexdigit()) {
        Ok(CommitId(id.to_string()))
    } else {
        Err(format!("{} does not name a commit ({:?})", reference, id))
    }
}

/// The link `rel` is at the commit `commit` (None = a file, a dir, or no such path), from the entries of its dir's tree read through `ask` and kept in
/// `listings` (one tree read per dir).
fn link_of(listings: &mut Listings, commit: &str, rel: &str, ask: &mut impl FnMut(&str) -> Result<Object, String>) -> Result<Option<LinkKind>, String> {
    let (dir, name) = rel.trim_end_matches('/').rsplit_once('/').unwrap_or(("", rel));
    let tree = format!("{}:{}", commit, dir);
    if !listings.contains_key(&tree) {
        let entries = match ask(&tree)? {
            Object::Found { kind, body, .. } if kind == "tree" => Some(tree_entries(&body)?),
            _ => None,
        };
        listings.insert(tree.clone(), entries);
    }
    Ok(listings.get(&tree).and_then(Option::as_ref).and_then(|entries| entries.iter().find(|entry| entry.name == name)).and_then(|entry| LinkKind::of(entry.mode)))
}

/// The path `rel` of the commit `commit` by its mode: a link, else its blob as a file (`at` names the commit in a reason).
fn read_in(listings: &mut Listings, commit: &str, rel: &str, at: &str, ask: &mut impl FnMut(&str) -> Result<Object, String>) -> FileRead {
    match link_of(listings, commit, rel, ask) {
        Ok(Some(kind)) => FileRead::Link(kind),
        Ok(None) => file_of(ask(&format!("{}:{}", commit, rel)), rel, at),
        Err(reason) => FileRead::Unreadable(reason),
    }
}

/// The file an object read gives: absent if git says it is missing, unreadable if git fails, it is not a file, or the bytes are not UTF-8 (`rel` and `at` name it in the reason).
fn file_of(object: Result<Object, String>, rel: &str, at: &str) -> FileRead {
    match object {
        Ok(Object::Missing) => FileRead::Absent,
        Ok(Object::Found { kind, body, .. }) if kind == "blob" => {
            String::from_utf8(body).map(FileRead::Present).unwrap_or_else(|_| FileRead::Unreadable(format!("{} {} is not UTF-8", rel, at)))
        }
        Ok(Object::Found { kind, .. }) => FileRead::Unreadable(format!("{} {} is a {}, not a file", rel, at, kind)),
        Err(reason) => FileRead::Unreadable(reason),
    }
}

impl Batch {
    fn new() -> Batch {
        Batch { cat: RefCell::new(None), read: RefCell::new(HashMap::new()), listings: RefCell::new(HashMap::new()) }
    }

    fn object(&self, repo: &Path, name: &str) -> Result<Object, String> {
        let mut cat = self.cat.borrow_mut();
        if cat.is_none() {
            *cat = Some(CatFile::start(repo)?);
        }
        let Some(reader) = cat.as_mut() else { return Err("git cat-file did not start".to_string()) };
        reader.object(name).inspect_err(|_| *cat = None)
    }

    /// The object `name` as text: absent if git says it is missing, unreadable if git fails, it is not a file, or the bytes are not UTF-8 (`rel` and `at` name it in
    /// the reason). Read once per name.
    fn read(&self, repo: &Path, name: &str, rel: &str, at: &str) -> FileRead {
        if let Some(known) = self.read.borrow().get(name) {
            return known.clone();
        }
        let read = file_of(self.object(repo, name), rel, at);
        self.read.borrow_mut().insert(name.to_string(), read.clone());
        read
    }

    /// The path `rel` of the commit `commit` by its mode (a link, else its blob as text — `at` names the commit in a reason). Read once per path.
    fn read_at(&self, repo: &Path, commit: &CommitId, rel: &str, at: &str) -> FileRead {
        let name = format!("{}:{}", commit.0, rel);
        if let Some(known) = self.read.borrow().get(&name) {
            return known.clone();
        }
        let read = read_in(&mut self.listings.borrow_mut(), &commit.0, rel, at, &mut |object| self.object(repo, object));
        self.read.borrow_mut().insert(name, read.clone());
        read
    }

    /// The files under the dir `dir` at `commit`, in path order, read from the tree objects under it (empty if the commit has no such dir; a submodule is
    /// neither file nor dir and is left out).
    fn files_under(&self, repo: &Path, commit: &CommitId, dir: &str) -> Result<Vec<String>, String> {
        let mut found = Vec::new();
        let mut pending = vec![dir.trim_end_matches('/').to_string()];
        while let Some(at) = pending.pop() {
            let Object::Found { kind, body, .. } = self.object(repo, &format!("{}:{}", commit.0, at))? else { continue };
            if kind != "tree" {
                continue;
            }
            for entry in tree_entries(&body)?.into_iter().filter(|entry| entry.mode != EntryMode::Submodule) {
                let rel = if at.is_empty() { entry.name.clone() } else { format!("{}/{}", at, entry.name) };
                if entry.mode == EntryMode::Dir {
                    pending.push(rel);
                } else {
                    found.push(rel);
                }
            }
        }
        found.sort();
        Ok(found)
    }

    /// The commit `reference` names, through the batch (no process of its own).
    fn resolve(&self, repo: &Path, reference: &str) -> Result<CommitId, String> {
        match self.object(repo, &format!("{}^{{commit}}", reference))? {
            Object::Found { id, kind, .. } if kind == "commit" => commit_id(reference, &id),
            _ => Err(format!("{} does not name a commit", reference)),
        }
    }
}

impl BaseTree {
    /// The base `reference` names, resolved through the batch (Err if it names no commit or git cannot start there).
    pub(crate) fn open(repo: &Path, reference: &str) -> Result<BaseTree, String> {
        let reader = Batch::new();
        let commit = reader.resolve(repo, reference)?;
        Ok(BaseTree { repo: repo.to_path_buf(), commit, reader, blobs_read: Cell::new(0) })
    }

    pub(crate) fn repo(&self) -> &Path {
        &self.repo
    }

    /// A file's contents at the base: absent if the base has no such path, a link if it is a symlink or a submodule, unreadable if git fails or the bytes
    /// are not UTF-8.
    pub(crate) fn read(&self, rel: &str) -> FileRead {
        let name = format!("{}:{}", self.commit.0, rel);
        if !self.reader.read.borrow().contains_key(&name) {
            self.blobs_read.set(self.blobs_read.get() + 1);
        }
        self.reader.read_at(&self.repo, &self.commit, rel, "at the base")
    }

    /// How many files the run read at the base (`--timings` and the refusal line report it).
    pub(crate) fn blobs_read(&self) -> usize {
        self.blobs_read.get()
    }

    /// The base as a commit tree (the declaration and the move are read through it).
    pub(crate) fn as_commit(&self) -> CommitTree<'_> {
        CommitTree::base(self)
    }

    /// The paths of the whole base's tree (one `ls-tree -r` — for `cohesion --include-meso`).
    pub(crate) fn paths(&self) -> Result<Vec<String>, String> {
        let out = git(&self.repo, &["ls-tree", "-r", "--name-only", &self.commit.0])?;
        Ok(String::from_utf8_lossy(&out).lines().map(str::to_string).collect())
    }
}

/// The paths of the whole diff between two commits, each list in path order.
pub(crate) struct WholeDiff {
    pub(crate) changed: Vec<String>,
    /// Those git judges binary.
    pub(crate) binary: Vec<String>,
}

/// The paths a change from `base` to the commit `head` touches (`None` when git fails: no list is not an empty one). One `git diff --numstat`, over the whole diff and
/// not only the gate's paths; a binary file is `-<TAB>-<TAB><path>`, a renamed one its two paths. The attributes are read at the base (`--attr-source`), so a change
/// cannot mark its own source `binary` in the `.gitattributes` it brings and hide it.
pub(crate) fn whole_diff(repo: &Path, base: &str, head: &str) -> Option<WholeDiff> {
    let attr_source = format!("--attr-source={}", base);
    let out = git(repo, &[&attr_source, "diff", "--numstat", "-z", "--no-renames", base, head]).ok()?;
    let (mut changed, mut binary) = (Vec::new(), Vec::new());
    for entry in out.split(|b| *b == 0) {
        let mut fields = entry.splitn(3, |b| *b == b'\t');
        let (Some(added), Some(_), Some(path)) = (fields.next(), fields.next(), fields.next()) else { continue };
        let path = String::from_utf8_lossy(path).into_owned();
        if added == b"-" {
            binary.push(path.clone());
        }
        changed.push(path);
    }
    for paths in [&mut changed, &mut binary] {
        paths.sort();
        paths.dedup();
    }
    Some(WholeDiff { changed, binary })
}

/// The index git reads: Err if `GIT_INDEX_FILE` names a file that is not there (git would read it as an empty index, and every path would pass as removed).
fn index_is_there(repo: &Path) -> Result<(), String> {
    match std::env::var_os("GIT_INDEX_FILE") {
        Some(named) if !repo.join(&named).is_file() => Err(format!("GIT_INDEX_FILE names {}, which is not a file", Path::new(&named).display())),
        _ => Ok(()),
    }
}

impl<'a> ChangedTree<'a> {
    /// The tree after the change in the base's repo (Err if `GIT_INDEX_FILE` names no file or `--head` does not name a commit).
    pub(crate) fn open(base: &'a BaseTree, source: ReadSource) -> Result<ChangedTree<'a>, String> {
        let at = match source {
            ReadSource::Worktree => ChangedAt::Worktree,
            ReadSource::Index => {
                index_is_there(&base.repo)?;
                ChangedAt::Index(OnceCell::new())
            }
            ReadSource::Commit(reference) => ChangedAt::Commit(base.reader.resolve(&base.repo, &reference)?),
        };
        Ok(ChangedTree { base, at })
    }

    /// A file of the tree after the change (absent if the change removed it — from the index or the commit, never from the work tree; a link if it is a
    /// symlink or a submodule).
    pub(crate) fn read(&self, rel: &str) -> FileRead {
        let (repo, reader) = (&self.base.repo, &self.base.reader);
        match &self.at {
            ChangedAt::Worktree => read_worktree(repo, rel),
            ChangedAt::Index(links) => match links.get_or_init(|| index_links(repo)) {
                Ok(links) => match links.get(rel) {
                    Some(kind) => FileRead::Link(*kind),
                    // `:<path>` is the path's entry of stage 0 in the index — the entry a commit takes (an unmerged path has none, and cannot be committed).
                    None => reader.read(repo, &format!(":{}", rel), rel, "in the index"),
                },
                Err(reason) => FileRead::Unreadable(reason.clone()),
            },
            ChangedAt::Commit(commit) => reader.read_at(repo, commit, rel, &format!("at {}", commit.0)),
        }
    }

    /// The tree after the change as a commit tree (None for the work tree and the index, which are not compared as a move).
    pub(crate) fn as_commit(&self) -> Option<CommitTree<'_>> {
        match &self.at {
            ChangedAt::Commit(commit) => Some(CommitTree::head(self.base, commit)),
            ChangedAt::Worktree | ChangedAt::Index(_) => None,
        }
    }

    /// Whether the tree after the change has the path (a path that cannot be read counts as there, so reading it fails closed).
    pub(crate) fn has(&self, rel: &str) -> bool {
        match &self.at {
            ChangedAt::Worktree => std::fs::symlink_metadata(self.base.repo.join(rel)).is_ok(),
            ChangedAt::Index(_) | ChangedAt::Commit(_) => !matches!(self.read(rel), FileRead::Absent),
        }
    }
}

/// The links of the index (its entries of mode 120000 and 160000 — one `git ls-files -s`; the index `GIT_INDEX_FILE` names, else the repo's).
fn index_links(repo: &Path) -> Result<HashMap<String, LinkKind>, String> {
    let out = git(repo, &["ls-files", "-s", "-z"])?;
    let mut links = HashMap::new();
    for entry in out.split(|b| *b == 0).filter(|entry| !entry.is_empty()) {
        let text = String::from_utf8_lossy(entry);
        let Some((head, path)) = text.split_once('\t') else { return Err(format!("git ls-files -s gives {:?}", text)) };
        let kind = match head.split(' ').next() {
            Some("120000") => LinkKind::Symlink,
            Some("160000") => LinkKind::Submodule,
            _ => continue,
        };
        links.insert(path.to_string(), kind);
    }
    Ok(links)
}

fn read_worktree(repo: &Path, rel: &str) -> FileRead {
    let path = repo.join(rel);
    let Ok(meta) = std::fs::symlink_metadata(&path) else { return FileRead::Absent };
    if meta.file_type().is_symlink() {
        return FileRead::Link(LinkKind::Symlink);
    }
    if meta.is_dir() && path.join(".git").exists() {
        return FileRead::Link(LinkKind::Submodule);
    }
    match std::fs::read_to_string(&path) {
        Ok(text) => FileRead::Present(text),
        Err(error) => FileRead::Unreadable(format!("{}: {}", rel, error)),
    }
}
