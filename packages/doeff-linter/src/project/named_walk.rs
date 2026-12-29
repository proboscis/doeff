//! Computes deduplicated start paths to walk under a directory for optional CLI focus paths, dropping paths through symlinks or excluded directories before opening them.
use std::path::{Component, Path, PathBuf};

/// Returns sorted deduplicated start paths under `dir` for `focus` (`None` returns `[dir]`), omitting missing paths, symlinked paths below `dir` or paths inside directories rejected by `descend`.
pub fn starts(dir: &Path, focus: Option<&[PathBuf]>, descend: fn(&str) -> bool) -> Vec<PathBuf> {
    let Some(focus) = focus else { return vec![dir.to_path_buf()] };
    let linked = |path: &Path| {
        path.ancestors().take_while(|at| *at != dir).any(|at| at.symlink_metadata().is_ok_and(|meta| meta.file_type().is_symlink()))
    };
    let mut starts: Vec<PathBuf> = focus
        .iter()
        .filter_map(|path| match path.strip_prefix(dir) {
            Ok(rel) => start_under_dir(dir, path, rel, &linked, descend),
            Err(_) => dir.starts_with(path).then(|| dir.to_path_buf()),
        })
        .collect();
    starts.sort();
    starts.dedup_by(|later, kept| later.starts_with(kept));
    starts
}

/// Validates a `focus` path under `dir`, returning `None` when it is missing, passes through a symlink below `dir`, or lies in a directory rejected by `descend`.
fn start_under_dir(dir: &Path, path: &Path, rel: &Path, linked: &impl Fn(&Path) -> bool, descend: fn(&str) -> bool) -> Option<PathBuf> {
    if rel.components().any(|c| matches!(c, Component::ParentDir)) {
        return None;
    }
    let names: Vec<_> = rel
        .components()
        .filter_map(|c| match c {
            Component::Normal(name) => Some(name),
            _ => None,
        })
        .collect();
    if names.is_empty() {
        return Some(dir.to_path_buf());
    }
    if linked(path) {
        return None;
    }
    let meta = path.symlink_metadata().ok()?;
    let dir_count = if meta.is_dir() { names.len() } else { names.len().saturating_sub(1) };
    names[..dir_count].iter().all(|name| descend(&name.to_string_lossy())).then(|| path.to_path_buf())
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

    fn no_hidden_or_venv(name: &str) -> bool {
        !name.starts_with('.') && name != "node_modules"
    }

    #[test]
    fn starts_drops_excluded_dirs_symlinks_and_missing_paths_before_walking() {
        let dir = tree(&[
            "app/core/a.hy",
            "app/core/.hidden_file.hy",
            "app/.venv/sub/d.hy",
            "app/node_modules/pkg/e.py",
        ]);
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(dir.path().join("app/core"), dir.path().join("app/linked")).unwrap();
            std::os::unix::fs::symlink(dir.path().join("app/core/a.hy"), dir.path().join("app/alias.hy")).unwrap();
        }
        let root = dir.path();
        assert_eq!(starts(root, None, no_hidden_or_venv), vec![root.to_path_buf()]);
        assert_eq!(starts(root, Some(&[root.parent().unwrap().to_path_buf()]), no_hidden_or_venv), vec![root.to_path_buf()]);
        // Excluded dirs and anything under them are dropped before opening them; a hidden regular file under an allowed dir is kept.
        let excluded = [
            root.join("app/.venv"),
            root.join("app/.venv/sub"),
            root.join("app/.venv/sub/d.hy"),
            root.join("app/node_modules"),
            root.join("app/node_modules/pkg/e.py"),
            root.join("app/missing.hy"),
            root.join("app/linked"),
            root.join("app/linked/a.hy"),
            root.join("app/alias.hy"),
        ];
        assert!(starts(root, Some(&excluded), no_hidden_or_venv).is_empty());
        // Overlapping paths collapse to the kept ancestor dir, while allowed hidden regular files remain.
        let mixed = [root.join("app/core/a.hy"), root.join("app/core"), root.join("app/.venv")];
        assert_eq!(starts(root, Some(&mixed), no_hidden_or_venv), vec![root.join("app/core")]);
        assert_eq!(
            starts(root, Some(&[root.join("app/core/.hidden_file.hy")]), no_hidden_or_venv),
            vec![root.join("app/core/.hidden_file.hy")]
        );
    }
}
