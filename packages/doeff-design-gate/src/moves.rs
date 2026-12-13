//! Which paths a comparison of two commits added are one file moved inside its dir: the fact "the same source moved inside the same responsibility", bound to the
//! two commits, the old path, the new path and the one blob both name. `cohesion` reads it to name, on the new path, the findings the old file already had; the
//! review decides what to do with them (srp-design-gate's trigger) — this module only says whether the move holds.
//!
//! A move holds only when all of these are read:
//! - the comparison is of two commits (`--head`): the work tree and the index are not compared;
//! - the dir of the added path has, at the base, exactly one file whose blob is the added file's blob, and after the change exactly one (the added file) — a
//!   copy that leaves the old file, two files of the same body on either side, or a changed body is no move;
//! - the old file is gone after the change, is a file of the same mode, and has the same extension (the same language);
//! - the declaration (pyproject.toml's `[tool.doeff-linter] architecture` — the files `declaration` resolves) is read at both commits through the same reader,
//!   the base's declaration names the old file nowhere and the declaration after the change names the new file nowhere (a path, a path from a declaration's
//!   dir, or a dotted module), and the globs that match the old file at the base are the globs that match the new file after it. A declaration that names a
//!   file can give it a layer, a population or an exemption of its own, so such a file's move is not one of the same standing; a comment is not read.
//!
//! Anything not read — a dir or a declaration that cannot be read, no declaration — holds no move (the measure stays what it was; nothing is let through).
//! Each dir with an added path is listed once at each commit (`git::listing`, through the one batch — no process per path and no body read); the declaration
//! is read only when a dir has a candidate.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use doeff_indexer::hy_index::reader::{Form, Node, Reader};
use doeff_linter::project::paths::segments_match;

use crate::declaration::{declaration_files, DeclaredTree};
use crate::git::{BaseTree, ChangedTree, TreeEntry};

/// A path added by the change that is a file moved inside its dir: `from` = the old path (gone after the change), `oid` = the blob both name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Moved {
    pub(crate) from: String,
    pub(crate) oid: String,
}

/// The dir and the name of a path (`""` for a path at the root).
fn split(rel: &str) -> (&str, &str) {
    rel.rsplit_once('/').unwrap_or(("", rel))
}

fn join(dir: &str, name: &str) -> String {
    if dir.is_empty() {
        name.to_string()
    } else {
        format!("{}/{}", dir, name)
    }
}

/// The one old file of `before` that `added` (an entry of `after`) is moved from (None when the blob is on more or fewer files than one on either side, the old
/// file is still there, or the mode or the extension differs).
fn old_of<'e>(added: &TreeEntry, before: &'e [TreeEntry], after: &[TreeEntry]) -> Option<&'e TreeEntry> {
    if !added.is_file() || after.iter().filter(|e| e.oid == added.oid).count() != 1 {
        return None;
    }
    let mut same = before.iter().filter(|e| e.oid == added.oid);
    let old = same.next().filter(|_| same.next().is_none())?;
    let gone = !after.iter().any(|e| e.name == old.name);
    let extension = |name: &str| Path::new(name).extension().map(|x| x.to_os_string());
    (gone && old.is_file() && old.mode == added.mode && old.name != added.name && extension(&old.name) == extension(&added.name)).then_some(old)
}

/// The candidates of `added` (paths absent at the base) read from the listing of each of their dirs at both commits (a dir that cannot be listed holds none).
fn candidates(base: &BaseTree, now: &ChangedTree, added: &[String]) -> BTreeMap<String, Moved> {
    let mut by_dir: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for rel in added {
        let (dir, name) = split(rel);
        by_dir.entry(dir).or_default().push(name);
    }
    let mut found = BTreeMap::new();
    for (dir, names) in by_dir {
        let (Ok(Some(before)), Ok(Some(after))) = (base.listing(dir), now.listing(dir)) else { continue };
        for name in names {
            let Some(added) = after.iter().find(|e| e.name == name) else { continue };
            if let Some(old) = old_of(added, &before, &after) {
                found.insert(join(dir, name), Moved { from: join(dir, &old.name), oid: added.oid.clone() });
            }
        }
    }
    found
}

/// The string literals of one declaration file's forms (comments are not forms), with the dir of the file.
struct Literals {
    dir: String,
    words: Vec<String>,
}

fn collect(source: &str, form: &Form, out: &mut Vec<String>) {
    match &form.node {
        Node::Str { body, .. } => out.push(source[body.start..body.end].to_string()),
        Node::Seq { items, .. } => items.iter().for_each(|item| collect(source, item, out)),
        Node::Prefixed { inner, .. } | Node::Tagged { inner } => inner.iter().for_each(|inner| collect(source, inner, out)),
        Node::Annotated { annotation, target } => annotation.iter().chain(target.iter()).for_each(|inner| collect(source, inner, out)),
        Node::Symbol | Node::Keyword | Node::Number | Node::Discarded => {}
    }
}

/// The literals of every declaration file of `tree` (None = no declaration, or one that cannot be read or parsed).
fn literals_of(tree: &impl DeclaredTree) -> Option<Vec<Literals>> {
    let files = declaration_files(tree).ok()??;
    let mut read = Vec::new();
    for (rel, source) in &files {
        let mut reader = Reader::new(source, 0, source.len());
        let forms = reader.read_all();
        if !reader.issues.is_empty() {
            return None;
        }
        let mut words = Vec::new();
        forms.iter().for_each(|form| collect(source, form, &mut words));
        read.push(Literals { dir: split(rel).0.to_string(), words });
    }
    Some(read)
}

/// Whether `word` holds `name` followed by no letter, digit, `_` or `-` (so `pkg.queue` is not read in `pkg.queue_entries`).
fn mentions(word: &str, name: &str) -> bool {
    word.match_indices(name).any(|(at, _)| !word[at + name.len()..].starts_with(|c: char| c.is_alphanumeric() || c == '_' || c == '-'))
}

/// The spellings a declaration in `dir` can name the file `rel` by: the path, the path from `dir`, and the dotted module (last).
fn spellings(rel: &str, dir: &str) -> Vec<String> {
    let mut out = vec![rel.to_string()];
    if let Some(under) = rel.strip_prefix(&format!("{}/", dir)).filter(|_| !dir.is_empty()) {
        out.push(under.to_string());
    }
    let stem = rel.rsplit_once('.').map_or(rel, |(stem, _)| stem);
    out.push(stem.replace('/', "."));
    out
}

/// Whether a declaration names `rel` itself (by a spelling — a glob is read by `globs_on`).
fn names(declaration: &[Literals], rel: &str) -> bool {
    declaration.iter().any(|file| {
        let spelled = spellings(rel, &file.dir);
        file.words.iter().any(|word| spelled.iter().any(|name| mentions(word, name)))
    })
}

/// The globs of a declaration that match `rel` (as a path from the root or from the declaration's dir, or as a dotted module).
fn globs_on(declaration: &[Literals], rel: &str) -> BTreeSet<String> {
    let mut found = BTreeSet::new();
    for file in declaration {
        let spelled = spellings(rel, &file.dir);
        for word in file.words.iter().filter(|word| word.contains('*') && !word.contains(char::is_whitespace)) {
            let by_path = spelled.iter().any(|name| segments_match(&word.split('/').collect::<Vec<_>>(), &name.split('/').collect::<Vec<_>>()));
            let module = spelled.last().map(String::as_str).unwrap_or_default();
            let by_module = segments_match(&word.split('.').collect::<Vec<_>>(), &module.split('.').collect::<Vec<_>>());
            if by_path || by_module {
                found.insert(word.clone());
            }
        }
    }
    found
}

/// The added paths of a comparison of two commits (`added` — paths the base does not have) that are a file moved inside its dir, by the new path (empty for the
/// work tree and the index).
pub(crate) fn moved_paths(base: &BaseTree, now: &ChangedTree, added: &[String]) -> BTreeMap<String, Moved> {
    if !now.is_commit() || added.is_empty() {
        return BTreeMap::new();
    }
    let found = candidates(base, now, added);
    if found.is_empty() {
        return found;
    }
    let (Some(before), Some(after)) = (literals_of(base), literals_of(now)) else { return BTreeMap::new() };
    found
        .into_iter()
        .filter(|(rel, moved)| !names(&before, &moved.from) && !names(&after, rel) && globs_on(&before, &moved.from) == globs_on(&after, rel))
        .collect()
}
