//! `--path-dep NAME=DIR` of `defk-calls` — the dir a merge gate names for a path dependency of `[tool.uv.sources]` whose `path` reaches no sibling checkout in its tree.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// The dir named for each path dependency by `use_dirs`, set once per run.
static DIRS: OnceLock<BTreeMap<String, PathBuf>> = OnceLock::new();

/// Returns the dir `--path-dep` named for the path dependency `package`, or `None` when none was named.
pub(crate) fn told_dir(package: &str) -> Option<PathBuf> {
    DIRS.get().and_then(|dirs| dirs.get(package)).cloned()
}

/// Remembers each `NAME=DIR` spec for the run, or returns the reason a spec cannot be used (a malformed spec, a NAME that is not a path dependency of `root`'s `[tool.uv.sources]`, a DIR that does not exist).
pub fn use_dirs(root: &Path, specs: &[String]) -> Result<(), String> {
    let declared: Vec<String> = crate::origins::path_dependencies(root).into_iter().map(|dependency| dependency.package).collect();
    let mut dirs = BTreeMap::new();
    for spec in specs {
        let (name, dir) = spec.split_once('=').filter(|(name, dir)| !name.is_empty() && !dir.is_empty()).ok_or_else(|| format!("--path-dep {spec} is not NAME=DIR"))?;
        if !declared.iter().any(|package| package == name) {
            return Err(format!("--path-dep {name}: `{name}` is not a path dependency of [tool.uv.sources] (declared: {})", declared.join(", ")));
        }
        let dir = std::env::current_dir().map(|cwd| cwd.join(dir)).map_err(|error| format!("cannot read the current dir: {error}"))?;
        if !dir.is_dir() {
            return Err(format!("--path-dep {name}={}: the dir does not exist", dir.display()));
        }
        dirs.insert(name.to_string(), dir);
    }
    let _ = DIRS.set(dirs);
    Ok(())
}
