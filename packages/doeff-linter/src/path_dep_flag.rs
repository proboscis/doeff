//! `--path-dep NAME=DIR` of `defk-calls` — the dir a merge gate names for a path dependency of `[tool.uv.sources]` whose `path` reaches no sibling checkout in its tree.

use std::path::{Path, PathBuf};

/// The dir named for each path dependency, keyed by the `path` that dependency declares. It is empty when none is named.
///
/// A monorepo's packages are declared as `../repo` and `../repo/packages/x`. Naming the dir of the first stands for the checkout of `../repo`, so the second is read from `<dir>/packages/x`.
#[derive(Debug, Clone, Default)]
pub struct PathDependencyDirs(Vec<(PathBuf, PathBuf)>);

impl PathDependencyDirs {
    /// Returns the named dirs of the `specs` (`NAME=DIR`, a relative DIR from `cwd`) for the path dependencies `declared` (package name, `path` as written), or the reason a spec cannot be used (malformed, NAME not declared, DIR not a dir).
    pub fn parse(declared: &[(String, String)], cwd: &Path, specs: &[String]) -> Result<Self, String> {
        let mut named = Vec::new();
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
            named.push((PathBuf::from(declared_path), dir));
        }
        Ok(Self(named))
    }

    /// Returns the dir to use for a path dependency declared with `path`: the dir named for the closest declared path that contains `path` (under it for a deeper one), or `None` when none contains it.
    pub(crate) fn dir_of(&self, path: &str) -> Option<PathBuf> {
        let path = Path::new(path);
        self.0
            .iter()
            .filter_map(|(declared, dir)| path.strip_prefix(declared).ok().map(|rest| (declared.components().count(), dir.join(rest))))
            .max_by_key(|(depth, _)| *depth)
            .map(|(_, dir)| dir)
    }
}
