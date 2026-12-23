//! The change a `gate` run judges: the changed files with their contents at the base, read from git at most once.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::OnceLock;

use doeff_complexity::git::{FileRead, GitRepo};
use doeff_indexer::hy_index::HY_EXTENSIONS;

use super::tree::GitTree;
use crate::commit_hook::git;
use crate::project::{self, bare_calls};

/// The changed files to judge: `.hy` files of `--paths` that still exist (a deleted file, and a file of another kind, has nothing to judge). Sorted, each once.
fn files_to_judge(root: &Path, paths: &[String]) -> Vec<String> {
    let mut found: Vec<String> = paths
        .iter()
        .map(|path| path.trim_start_matches("./").to_string())
        .filter(|path| Path::new(path).extension().and_then(|extension| extension.to_str()).is_some_and(|extension| HY_EXTENSIONS.contains(&extension)) && root.join(path).is_file())
        .collect();
    found.sort();
    found.dedup();
    found
}

/// What the tracked files differ by between the base and the tree.
struct Diff {
    /// The path a file had at the base, for the files this change renamed.
    renamed: BTreeMap<String, String>,
    /// The Hy files (paths from the root) the change touched, each side of a rename included: the files whose text the base's index does not describe.
    changed: BTreeSet<String>,
}

/// The tracked files that differ between the base and the tree, or the reason git cannot list them (`git diff -M --name-status`: `R<score>\t<old>\t<new>`, `M\t<path>`, …).
fn diff_since(root: &Path, base: &str) -> Result<Diff, String> {
    let out = git(root, &["diff", "-M", "--name-status", base, "--"]).map_err(|reason| format!("cannot list the files that differ from {base}: {reason}"))?;
    let text = String::from_utf8_lossy(&out);
    let rows: Vec<Vec<&str>> = text.lines().map(|line| line.split('\t').collect()).collect();
    let renamed = rows.iter().filter(|fields| fields.first().is_some_and(|status| status.starts_with('R'))).filter_map(|fields| Some((fields.get(2)?.to_string(), fields.get(1)?.to_string()))).collect();
    let changed = rows.iter().flat_map(|fields| fields.iter().skip(1)).filter(|rel| project::hy_files::walks_to(&project::hy_files::HY_WALK, rel)).map(|rel| rel.to_string()).collect();
    Ok(Diff { renamed, changed })
}

/// The file's contents at the base: None when the base has no such file (Err with the reason when the blob cannot be read, which is not the same as being absent).
fn blob_at(repo: &GitRepo, base: &str, rel: &str) -> Result<Option<String>, String> {
    match repo.read_blob(&format!("{base}:{rel}")) {
        FileRead::Present(text) => Ok(Some(text)),
        FileRead::Absent => Ok(None),
        FileRead::Unreadable(reason) => Err(format!("{base}:{rel} cannot be read: {reason}")),
    }
}

/// The defks the change made: those of the changed files that their base blobs did not have (a file that cannot be read gives none; names including the module, as a hit's `BareCallee` names its defk).
fn fresh_defks(root: &Path, files: &[ChangedFile]) -> BTreeSet<String> {
    let mut fresh = BTreeSet::new();
    for ChangedFile { rel, at_base } in files {
        let Ok(source) = std::fs::read_to_string(root.join(rel)) else { continue };
        let module = project::affected_tests::module_name(root, rel);
        let tip = bare_calls::defk_names_in(&source, &module);
        let base = at_base.as_deref().map(|blob| bare_calls::defk_names_in(blob, &module)).unwrap_or_default();
        fresh.extend(tip.not_in(&base));
    }
    fresh
}

/// One file to judge.
pub(super) struct ChangedFile {
    /// Its path from the root, at the tip.
    pub(super) rel: String,
    /// Its contents at the base (None when the base has no such file).
    pub(super) at_base: Option<String>,
}

/// What the change touches: the files to judge with their base blobs, beside what judging any of them needs to know of the others.
pub(super) struct Touched {
    /// How many files the change renamed.
    pub(super) renamed: usize,
    /// The Hy files the change touched (`Diff::changed`).
    pub(super) changed: BTreeSet<String>,
    /// The files to judge, sorted by path.
    pub(super) files: Vec<ChangedFile>,
    /// The defks the change made (`fresh_defks`).
    pub(super) fresh: BTreeSet<String>,
}

impl Touched {
    /// What the change since `base` of the tree `root` touches, of which `files` are to be judged, or the reason git cannot tell it.
    fn read(root: &Path, base: &str, files: &[String]) -> Result<Self, String> {
        let diff = diff_since(root, base)?;
        let files: Vec<ChangedFile> = crate::timing::timed("defk-calls.gate.blobs", || {
            let repo = GitRepo::new(root.to_path_buf());
            files.iter().map(|file| blob_at(&repo, base, diff.renamed.get(file).unwrap_or(file)).map(|at_base| ChangedFile { rel: file.clone(), at_base })).collect::<Result<_, String>>()
        })?;
        let fresh = crate::timing::timed("defk-calls.gate.fresh", || fresh_defks(root, &files));
        Ok(Self { renamed: diff.renamed.len(), changed: diff.changed, files, fresh })
    }
}

/// One change of one tree since the commit `base`.
pub(super) struct Change<'a> {
    pub(super) root: &'a Path,
    pub(super) base: String,
    /// How many paths were given as changed.
    pub(super) given: usize,
    /// The files to judge (`files_to_judge`).
    pub(super) files: Vec<String>,
    touched: OnceLock<Result<Touched, String>>,
}

impl<'a> Change<'a> {
    /// The change of the tree `root` since `base` in the files `paths`, or the reason it cannot be told (`root` is no git root at a commit, or `base` names no commit).
    pub(super) fn since(root: &'a Path, base: &str, paths: &[String]) -> Result<Self, String> {
        let base = GitTree::open(root)?.base_rev(base)?;
        Ok(Self { root, base, given: paths.len(), files: files_to_judge(root, paths), touched: OnceLock::new() })
    }

    /// What the change touches, or the reason git cannot tell it (read when first asked, the answer kept).
    pub(super) fn touched(&self) -> Result<&Touched, String> {
        self.touched.get_or_init(|| Touched::read(self.root, &self.base, &self.files)).as_ref().map_err(String::clone)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keys(items: &[&str]) -> Vec<String> {
        items.iter().map(|item| item.to_string()).collect()
    }

    #[test]
    fn files_to_judge_keeps_the_existing_hy_files_once_and_drops_the_rest() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("a")).unwrap();
        for name in ["a/x.hy", "a/y.hyk", "a/z.py", "a/w.md"] {
            std::fs::write(dir.path().join(name), "").unwrap();
        }
        let given = keys(&["./a/x.hy", "a/x.hy", "a/y.hyk", "a/z.py", "a/w.md", "a/gone.hy"]);
        assert_eq!(files_to_judge(dir.path(), &given), keys(&["a/x.hy", "a/y.hyk"]));
        assert!(files_to_judge(dir.path(), &[]).is_empty());
    }
}
