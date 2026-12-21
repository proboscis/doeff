//! DOEFF126's note for a path dependency that is not beside the checkout.
//!
//! The defks of a package the repo imports (`doeff_hy._wire.dump-json`) are found by `bare_calls::DependencyDefks`, which reads the package's files from the path dependencies of
//! `[tool.uv.sources]` and from `.venv`. When such a dependency's directory is missing (a checkout without its sibling — a merge gate's worktree), that lookup finds nothing and the run
//! would report 0 hits as if the package had no defks. This returns one note per missing path dependency, so the report says what the index did not see (not a silent 0).
//!
//! Only a dependency with a `path` is expected beside the checkout. A package taken from an index or a git URL is installed into `.venv`, which a checkout without one cannot see,
//! and noting the dozens of those (agora-controllers has 27) would hold every run forever.

use std::path::Path;

use crate::origins::{path_dependencies, PathDependency};
use crate::path_dep_flag::PathDependencyDirs;

/// Returns what `specs` (`--path-dep NAME=DIR`) and `absent` (`--absent-path-dep NAME`) tell about the path dependencies of `root`'s `[tool.uv.sources]` (read by `origins::path_dependencies`), or the reason they cannot be used.
pub fn named_dirs(root: &Path, cwd: &Path, specs: &[String], absent: &[String]) -> Result<PathDependencyDirs, String> {
    let declared: Vec<(String, String)> = sources(root, &PathDependencyDirs::default()).into_iter().map(|dependency| (dependency.package, dependency.path)).collect();
    PathDependencyDirs::parse(&declared, cwd, specs, absent)
}

/// The path dependencies of `root`, each in the dir `named` gives it. It is the one read both functions of this module go through, so the names a spec may use are the ones a note is judged on.
fn sources(root: &Path, named: &PathDependencyDirs) -> Vec<PathDependency> {
    path_dependencies(root, named)
}

/// Returns one note per path dependency of `[tool.uv.sources]` (read by `origins::path_dependencies`, the reader the index's lookup uses, with the dirs in `named`) whose directory does not exist.
pub fn missing_notes(root: &Path, named: &PathDependencyDirs) -> Vec<String> {
    sources(root, named)
        .into_iter()
        .filter(|dependency| !dependency.dir.is_dir())
        .map(|PathDependency { package, path, .. }| {
            format!(
                "DOEFF126: path dependency `{}` (`{package}` of [tool.uv.sources], path = \"{path}\") does not exist beside this checkout — its defks are not in the index, so a bare call of one of them is not found",
                package.trim().to_lowercase().replace(['-', '.'], "_")
            )
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tree(files: &[(&str, &str)]) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        for (path, text) in files {
            let path = dir.path().join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        dir
    }

    const SOURCES: &str = "[project]\nname = \"app\"\ndependencies = [\"missing-pkg\", \"from-index\", \"from-git\", \"present\"]\n[tool.uv.sources]\nmissing-pkg = { path = \"../missing-pkg\", editable = true }\nfrom-git = { git = \"https://example.com/x.git\", rev = \"abc\" }\npresent = { path = \"../present\" }\n";

    #[test]
    fn a_path_dependency_that_does_not_exist_is_a_note_and_one_that_does_is_not() {
        let dir = tree(&[("app/pyproject.toml", SOURCES), ("present/pyproject.toml", "")]);
        let notes = missing_notes(&dir.path().join("app"), &PathDependencyDirs::default());
        assert_eq!(notes.len(), 1, "{notes:?}");
        assert!(notes[0].contains("`missing_pkg`") && notes[0].contains("../missing-pkg"), "{notes:?}");
    }

    #[test]
    fn a_package_from_an_index_or_a_git_url_is_not_noted() {
        let dir = tree(&[("app/pyproject.toml", SOURCES), ("present/pyproject.toml", ""), ("missing-pkg/pyproject.toml", "")]);
        assert!(missing_notes(&dir.path().join("app"), &PathDependencyDirs::default()).is_empty());
    }

    #[test]
    fn a_repo_with_no_pyproject_or_no_sources_has_nothing_to_note() {
        let dir = tree(&[("app/pyproject.toml", "[project]\nname = \"app\"\n"), ("bare/x.txt", "")]);
        assert!(missing_notes(&dir.path().join("app"), &PathDependencyDirs::default()).is_empty());
        assert!(missing_notes(&dir.path().join("bare"), &PathDependencyDirs::default()).is_empty());
    }
}
