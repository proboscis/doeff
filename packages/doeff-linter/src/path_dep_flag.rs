//! `--path-dep NAME=DIR` of `defk-calls` — the dir a merge gate names for a path dependency of `[tool.uv.sources]` whose `path` reaches no sibling checkout in its tree.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// The dir named for each path dependency (package name -> dir) to use instead of the dir its `path` names. It is empty when none is named.
#[derive(Debug, Clone, Default)]
pub struct PathDependencyDirs(BTreeMap<String, PathBuf>);

impl PathDependencyDirs {
    /// Returns the named dirs of the `specs` (`NAME=DIR`, a relative DIR from `cwd`) for the path dependencies `declared`, or the reason a spec cannot be used (malformed, NAME not declared, DIR not a dir).
    pub fn parse(declared: &[String], cwd: &Path, specs: &[String]) -> Result<Self, String> {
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
        Ok(Self(dirs))
    }

    /// Returns the dir named for the path dependency `package`, or `None` when none is named.
    pub(crate) fn dir_of(&self, package: &str) -> Option<&Path> {
        self.0.get(package).map(PathBuf::as_path)
    }
}
