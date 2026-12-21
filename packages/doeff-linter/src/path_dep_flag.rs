//! `--path-dep NAME=DIR` of `defk-calls` — the dir a merge gate names for a path dependency of `[tool.uv.sources]` whose `path` reaches no sibling checkout in its tree.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// The dir named for each path dependency (package name -> dir) to use instead of the dir its `path` names, and the dirs under it. It is empty when none is named.
///
/// A monorepo's packages are declared as `../repo` and `../repo/packages/x`. Naming the dir of the first stands for the checkout of `../repo`, so the second is read from `<dir>/packages/x`.
#[derive(Debug, Clone, Default)]
pub struct PathDependencyDirs {
    by_package: BTreeMap<String, PathBuf>,
    by_declared_path: Vec<(PathBuf, PathBuf)>,
}

impl PathDependencyDirs {
    /// Returns the named dirs of the `specs` (`NAME=DIR`, a relative DIR from `cwd`) for the path dependencies `declared` (package name, `path` as written), or the reason a spec cannot be used (malformed, NAME not declared, DIR not a dir).
    pub fn parse(declared: &[(String, String)], cwd: &Path, specs: &[String]) -> Result<Self, String> {
        let mut named = Self::default();
        for spec in specs {
            let (name, dir) = spec.split_once('=').filter(|(name, dir)| !name.is_empty() && !dir.is_empty()).ok_or_else(|| format!("--path-dep {spec} is not NAME=DIR"))?;
            let Some((_, declared_path)) = declared.iter().find(|(package, _)| package == name) else {
                let names: Vec<&str> = declared.iter().map(|(package, _)| package.as_str()).collect();
                return Err(format!("--path-dep {name}: `{name}` is not a path dependency of [tool.uv.sources] (declared: {})", names.join(", ")));
            };
            let dir = cwd.join(dir);
            if !dir.is_dir() {
                return Err(format!("--path-dep {name}={}: the dir does not exist", dir.display()));
            }
            named.by_declared_path.push((PathBuf::from(declared_path), dir.clone()));
            named.by_package.insert(name.to_string(), dir);
        }
        Ok(named)
    }

    /// Returns the dir to use for the path dependency `package` declared with `path`: the dir named for it, else the one under the dir named for the closest dependency whose `path` contains `path`, else `None`.
    pub(crate) fn dir_of(&self, package: &str, path: &str) -> Option<PathBuf> {
        if let Some(dir) = self.by_package.get(package) {
            return Some(dir.clone());
        }
        let path = Path::new(path);
        self.by_declared_path
            .iter()
            .filter_map(|(declared, dir)| path.strip_prefix(declared).ok().map(|rest| (declared.components().count(), dir.join(rest))))
            .max_by_key(|(depth, _)| *depth)
            .map(|(_, dir)| dir)
    }
}
