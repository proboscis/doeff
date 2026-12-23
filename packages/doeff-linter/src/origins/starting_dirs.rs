//! The dirs modules are looked up from: the ones a project's own files name and the ones above a file.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use crate::path_dep_flag::PathDependencyDirs;
use crate::search_roots::DirList;

/// Where the walk up from a file stops (`StartingDirs::above`).
#[derive(Debug, Clone, Copy)]
pub(crate) enum RootBound<'a> {
    /// At this dir (the repo root the file is inside).
    Root(&'a Path),
    /// At the first dir that has `.git`.
    GitDir,
}

/// Where a project's modules are looked up from, derived from the project's own files: it is the same for every file of the project, so a gate derives it once.
#[derive(Debug, Clone)]
pub(crate) struct StartingDirs {
    pub(super) project_root: PathBuf,
    /// The project root, its `src`, the path dependencies and `.venv`, then the dirs the settings add.
    pub(super) dirs: DirList,
    /// The dirs of `dependency_roots`, then the dirs the settings add.
    pub(crate) outside: DirList,
}

impl StartingDirs {
    /// The dirs above the file `from` that become import starting points (those without `__init__.py`, each followed by its `src`), nearest first, up to `bound`.
    /// A package dir is not a starting point.
    pub(crate) fn above(from: &Path, bound: RootBound<'_>) -> Vec<PathBuf> {
        let mut roots = Vec::new();
        let mut dir = from.parent();
        while let Some(current) = dir {
            if !current.join("__init__.py").is_file() {
                for root in [current.to_path_buf(), current.join("src")] {
                    if !roots.contains(&root) {
                        roots.push(root);
                    }
                }
            }
            let at_root = match bound {
                RootBound::Root(root) => current == root,
                RootBound::GitDir => current.join(".git").exists(),
            };
            if at_root {
                break;
            }
            dir = current.parent();
        }
        roots
    }

    /// The starting dirs of the project at `root` (the path dependencies in `named` from their named dirs), with the dirs `added` after them.
    pub(crate) fn of(root: &Path, named: &PathDependencyDirs, added: &[PathBuf]) -> Self {
        let project_root = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
        let derived: Vec<PathBuf> = derived_dirs(root, named).into_iter().map(|dir| dir.canonicalize().unwrap_or(dir)).filter(|dir| dir.is_dir()).collect();
        let own = [root.to_path_buf(), root.join("src")].into_iter().map(|dir| dir.canonicalize().unwrap_or(dir)).filter(|dir| dir.is_dir());
        let dirs = each_once(own.chain(derived.iter().cloned()).chain(added.iter().cloned()));
        let outside = each_once(derived.into_iter().filter(|dir| !dir.starts_with(&project_root)).chain(added.iter().cloned()));
        StartingDirs { project_root, dirs: dirs.into(), outside: outside.into() }
    }
}

/// The dirs in their order, a dir that comes again left out.
fn each_once(dirs: impl Iterator<Item = PathBuf>) -> Vec<PathBuf> {
    let mut seen = HashSet::new();
    dirs.filter(|dir| seen.insert(dir.clone())).collect()
}

/// The starting dirs the resolver derives from the project root's own files, in lookup order: each path dependency of `[tool.uv.sources]` (its `src` first)
/// and the dirs of `.venv` (`uv_source_dirs`, `venv_dirs`).
fn derived_dirs(root: &Path, named: &PathDependencyDirs) -> Vec<PathBuf> {
    uv_source_dirs(root, named).into_iter().flat_map(|dir| [dir.join("src"), dir]).chain(venv_dirs(root)).collect()
}

/// The starting dirs outside the project root that the resolver derives from root's files (absolute, existing, in lookup order). A run on a copy of the project placed
/// elsewhere (the commit hook's HEAD tree under the fact cache) cannot derive them: the relative paths of `[tool.uv.sources]` (`../doeff/packages/…`) do not reach the package's
/// repo from there, and the copy has no `.venv`. So the hook reads them from the checkout and passes them to that run as `--import-root` (without them a name defined in
/// a path dependency does not resolve on the HEAD side only, and its hits look new on the tip).
/// The path dependencies in `named` are taken from their named dirs.
pub(crate) fn dependency_roots(root: &Path, named: &PathDependencyDirs) -> Vec<PathBuf> {
    StartingDirs::of(root, named, &[]).outside.to_vec()
}

/// The dir of a path dependency in `[tool.uv.sources]` of `pyproject.toml` (a path relative to root is from root), read by `path_dependencies`.
fn uv_source_dirs(root: &Path, named: &PathDependencyDirs) -> Vec<PathBuf> {
    path_dependencies(root, named).into_iter().map(|dependency| dependency.dir).collect()
}

/// A path dependency read from `[tool.uv.sources]` (the package key, the `path` as written, the dir that path names from the project root).
pub(crate) struct PathDependency {
    pub(crate) package: String,
    pub(crate) path: String,
    pub(crate) dir: PathBuf,
}

/// Returns the entries of `[tool.uv.sources]` in root's `pyproject.toml` that have a `path`, in the table's order, or none when the file or the table is absent or unreadable.
///
/// It is the one reader of that table. The resolver's starting dirs (`uv_source_dirs`) take the dirs; DOEFF126's note for a dependency missing beside the checkout
/// (`project::path_dependencies`) takes the entries whose dir does not exist. So the two cannot read the table differently.
/// Each entry's dir is the one `named` gives it, else the one its `path` names. The ones `named` says are absent are not entries.
pub(crate) fn path_dependencies(root: &Path, named: &PathDependencyDirs) -> Vec<PathDependency> {
    let Ok(text) = std::fs::read_to_string(root.join("pyproject.toml")) else { return Vec::new() };
    let Ok(value) = text.parse::<toml::Table>() else { return Vec::new() };
    let Some(sources) = value.get("tool").and_then(|t| t.get("uv")).and_then(|u| u.get("sources")).and_then(|s| s.as_table()) else {
        return Vec::new();
    };
    sources
        .iter()
        .filter(|(package, _)| !named.is_absent(package))
        .filter_map(|(package, source)| {
            let path = source.get("path")?.as_str()?;
            let dir = named.dir_of(path).unwrap_or_else(|| root.join(path));
            Some(PathDependency { package: package.clone(), path: path.to_string(), dir })
        })
        .collect()
}

/// The dirs of `.venv`'s site-packages with the dirs that the `.pth` files there list (lines starting with `import` are not read, nor are comments).
fn venv_dirs(root: &Path) -> Vec<PathBuf> {
    let Ok(libs) = std::fs::read_dir(root.join(".venv").join("lib")) else { return Vec::new() };
    let mut out = Vec::new();
    let mut site_dirs: Vec<PathBuf> = libs.filter_map(Result::ok).map(|e| e.path().join("site-packages")).filter(|p| p.is_dir()).collect();
    site_dirs.sort();
    for site in site_dirs {
        let mut pths: Vec<PathBuf> = std::fs::read_dir(&site)
            .map(|entries| entries.filter_map(Result::ok).map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x == "pth")).collect())
            .unwrap_or_default();
        pths.sort();
        for pth in pths {
            let Ok(text) = std::fs::read_to_string(&pth) else { continue };
            for line in text.lines().map(str::trim) {
                if line.is_empty() || line.starts_with('#') || line.starts_with("import ") || line.starts_with("import\t") {
                    continue;
                }
                out.push(site.join(line));
            }
        }
        out.push(site);
    }
    out
}
