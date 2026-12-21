//! `--path-dep NAME=DIR` of `defk-calls` — the dir a merge gate names for a path dependency of `[tool.uv.sources]` whose `path` reaches no sibling checkout in its tree.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// Returns the dir named for each path dependency (package name -> dir), or the reason a spec cannot be used (a malformed spec, a NAME that is not a path dependency of `root`'s `[tool.uv.sources]`, a DIR that does not exist).
pub fn parse(root: &Path, cwd: &Path, specs: &[String]) -> Result<BTreeMap<String, PathBuf>, String> {
    let declared: Vec<String> = crate::origins::path_dependencies(root).into_iter().map(|dependency| dependency.package).collect();
    let mut dirs = BTreeMap::new();
    for spec in specs {
        let (name, dir) = spec.split_once('=').filter(|(name, dir)| !name.is_empty() && !dir.is_empty()).ok_or_else(|| format!("--path-dep {spec} is not NAME=DIR"))?;
        if !declared.iter().any(|package| package == name) {
            return Err(format!("--path-dep {name}: `{name}` is not a path dependency of [tool.uv.sources] (declared: {})", declared.join(", ")));
        }
        let dir = cwd.join(dir);
        if !dir.is_dir() {
            return Err(format!("--path-dep {name}={}: the dir does not exist", dir.display()));
        }
        dirs.insert(name.to_string(), dir);
    }
    Ok(dirs)
}
