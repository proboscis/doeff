//! Walking only what a run names (`focus` = the paths named on the command line; None = none is named, so everything is walked). A named run (the commit hook) opens no dir or
//! file of the rest of the repo through these.
use std::path::{Path, PathBuf};

use doeff_indexer::hy_index;

use super::hy_files;

/// Where to start walking `dir` when a run names paths (`focus`; None = no path is named, so `dir` itself): the named paths under `dir`, or `dir` itself when a named path holds it.
/// A named run walks only these, so it does not open the dirs of the rest of the repo. A path reached through a symlink below `dir` is left out, as a walk of `dir` (which follows
/// no symlink) would not reach it. In path order, and a path under another kept one is dropped, so walking them in turn lists each file once.
pub fn starts(dir: &Path, focus: Option<&[PathBuf]>) -> Vec<PathBuf> {
    let Some(focus) = focus else { return vec![dir.to_path_buf()] };
    let linked = |path: &Path| {
        path.ancestors().take_while(|at| *at != dir).any(|at| at.symlink_metadata().is_ok_and(|meta| meta.file_type().is_symlink()))
    };
    let mut starts: Vec<PathBuf> = focus
        .iter()
        .filter_map(|path| match path.strip_prefix(dir) {
            Ok(_) => (!linked(path)).then(|| path.clone()),
            Err(_) => dir.starts_with(path).then(|| dir.to_path_buf()),
        })
        .collect();
    starts.sort();
    starts.dedup_by(|later, kept| later.starts_with(kept));
    starts
}

/// `hy_files::collect(root)` narrowed to the files under the named paths, walking only those paths.
pub fn hy(root: &Path, focus: Option<&[PathBuf]>) -> Vec<PathBuf> {
    starts(root, focus)
        .iter()
        .flat_map(|start| if start == root { hy_files::collect(root) } else { hy_index::collect_hy_files(start) })
        .filter(|path| path.strip_prefix(root).is_ok_and(|rel| hy_files::walks_to(&hy_files::HY_WALK, &rel.to_string_lossy())))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tree(files: &[&str]) -> tempfile::TempDir {
        let dir = tempfile::TempDir::new().unwrap();
        for rel in files {
            let path = dir.path().join(rel);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, "").unwrap();
        }
        dir
    }

    /// Walking only the named paths lists what the whole walk lists under them: files and dirs, overlapping names, a dir that holds the root, dirs not descended into and symlinks.
    #[test]
    fn walking_the_named_paths_lists_what_the_whole_walk_lists_under_them() {
        let dir = tree(&["app/core/a.hy", "app/core/deep/b.hy", "app/other/c.hy", "app/.venv/d.hy", "app/core/notes.txt", "top.hy"]);
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(dir.path().join("app/core"), dir.path().join("app/linked")).unwrap();
            std::os::unix::fs::symlink(dir.path().join("top.hy"), dir.path().join("app/alias.hy")).unwrap();
        }
        let whole = hy_index::collect_hy_files(dir.path());
        let named: [&[&str]; 8] = [
            &["app/core"],
            &["app/core/a.hy", "app/core", "top.hy"],
            &["app/other/c.hy", "app/missing.hy"],
            &["app/.venv/d.hy", "app/.venv"],
            &["app/linked", "app/linked/a.hy"],
            &["app/alias.hy", "app/core/notes.txt"],
            &["."],
            &[],
        ];
        for names in named {
            let focus: Vec<PathBuf> = names.iter().map(|name| if *name == "." { dir.path().to_path_buf() } else { dir.path().join(name) }).collect();
            let expected: Vec<PathBuf> = whole.iter().filter(|path| focus.iter().any(|p| path.starts_with(p))).cloned().collect();
            assert_eq!(hy(dir.path(), Some(&focus)), expected, "{names:?}");
        }
        let parent = vec![dir.path().parent().unwrap().to_path_buf()];
        assert_eq!(hy(dir.path(), Some(&parent)), whole);
    }
}
