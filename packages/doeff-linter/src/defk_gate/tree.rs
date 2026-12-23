//! The git working tree a `defk-calls` run reads.

use std::path::Path;

use crate::commit_hook::{git, git_toplevel};

/// A tree checked to be a git root at a commit.
pub(super) struct GitTree<'a> {
    pub(super) root: &'a Path,
    /// The commit the tree is at.
    pub(super) head: String,
}

impl<'a> GitTree<'a> {
    /// The tree at `root` with the commit it is at, or the reason it cannot be read as one (a config root that is not the git root is refused: the paths `gate` is given are read from the git root).
    pub(super) fn open(root: &'a Path) -> Result<Self, String> {
        let toplevel = git_toplevel(root).map_err(|reason| format!("the repo root is not in a git working tree: {reason}"))?;
        if toplevel.canonicalize().ok() != root.canonicalize().ok() {
            return Err(format!("the config root {} is not the git root {} — --paths are read from the git root", root.display(), toplevel.display()));
        }
        let head = git(root, &["rev-parse", "HEAD"]).map(|out| String::from_utf8_lossy(&out).trim().to_string()).map_err(|reason| format!("cannot read HEAD: {reason}"))?;
        Ok(Self { root, head })
    }

    /// The commit `--base` names (`name`: any spelling git knows), or the reason it is none of this repo.
    pub(super) fn base_rev(&self, name: &str) -> Result<String, String> {
        let spec = format!("{name}^{{commit}}");
        git(self.root, &["rev-parse", "--verify", "--quiet", &spec])
            .map(|out| String::from_utf8_lossy(&out).trim().to_string())
            .map_err(|_| format!("--base {name} is not a commit of this repo"))
    }
}
