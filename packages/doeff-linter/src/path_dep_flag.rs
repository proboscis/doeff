//! `--path-dep NAME=DIR` of `defk-calls` — the dir a merge gate names for a path dependency of `[tool.uv.sources]` whose `path` reaches no sibling checkout in its tree.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// What a run is told about the path dependencies it cannot find beside the tree. It is empty when it is told nothing.
///
/// A dir is named for a path dependency, keyed by the `path` that dependency declares. A monorepo's packages are declared as `../repo` and `../repo/packages/x`.
/// Naming the dir of the first stands for the checkout of `../repo`, so the second is read from `<dir>/packages/x`.
/// A dependency can instead be said to be absent: it is left out of the index and no note is made for it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct PathDependencyDirs {
    dirs: Vec<(PathBuf, PathBuf)>,
    absent: Vec<String>,
}

impl PathDependencyDirs {
    /// Returns what `specs` (`NAME=DIR`, a relative DIR from `cwd`) and `absent` (`NAME`) tell about the path dependencies `declared` (package name, `path` as written), or the reason they cannot be used (malformed, NAME not declared, DIR not a dir, one NAME in both).
    pub fn parse(declared: &[(String, String)], cwd: &Path, specs: &[String], absent: &[String]) -> Result<Self, String> {
        let mut named = Vec::new();
        let mut said = Vec::new();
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
            said.push(name);
        }
        for name in absent {
            if !declared.iter().any(|(package, _)| package == name) {
                return Err(format!("--absent-path-dep {name}: `{name}` is not a path dependency of [tool.uv.sources]"));
            }
            if said.contains(&name.as_str()) {
                return Err(format!("--absent-path-dep {name}: `{name}` is also given a dir by --path-dep"));
            }
        }
        Ok(Self { dirs: named, absent: absent.to_vec() })
    }

    /// Returns the path dependencies said to be absent, in the order they were given.
    pub fn left_out(&self) -> &[String] {
        &self.absent
    }

    /// Returns whether a run told this reads no path dependency that a run told `other` does not: every dir named here is named there, with no package left out there but read here.
    pub(crate) fn reads_no_more_than(&self, other: &Self) -> bool {
        self.dirs.iter().all(|dir| other.dirs.contains(dir)) && other.absent.iter().all(|package| self.is_absent(package))
    }

    /// Returns whether the path dependency `package` is said to be absent.
    pub(crate) fn is_absent(&self, package: &str) -> bool {
        self.absent.iter().any(|name| name == package)
    }

    /// Returns the dir to use for a path dependency declared with `path`: the dir named for the closest declared path that contains `path` (under it for a deeper one), or `None` when none contains it.
    pub(crate) fn dir_of(&self, path: &str) -> Option<PathBuf> {
        let path = Path::new(path);
        self.dirs
            .iter()
            .filter_map(|(declared, dir)| path.strip_prefix(declared).ok().map(|rest| (declared.components().count(), dir.join(rest))))
            .max_by_key(|(depth, _)| *depth)
            .map(|(_, dir)| dir)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_run_told_of_fewer_path_dependencies_reads_no_more_and_one_told_of_another_reads_more() {
        let told = |dirs: &[(&str, &str)], absent: &[&str]| PathDependencyDirs {
            dirs: dirs.iter().map(|(path, dir)| (PathBuf::from(path), PathBuf::from(dir))).collect(),
            absent: absent.iter().map(|name| name.to_string()).collect(),
        };
        let (without, with) = (told(&[("../a", "/a")], &["b"]), told(&[("../a", "/a"), ("../b", "/b")], &[]));
        assert!(without.reads_no_more_than(&with) && with.reads_no_more_than(&with));
        assert!(!with.reads_no_more_than(&without));
        assert!(!told(&[("../a", "/elsewhere")], &[]).reads_no_more_than(&with), "another dir of the same dependency is another read");
        assert!(!told(&[], &[]).reads_no_more_than(&told(&[], &["b"])), "a package the other left out is read when it is not left out here");
    }
}
