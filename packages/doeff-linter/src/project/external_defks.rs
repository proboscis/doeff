//! DOEFF126's index of the defks that live outside the repo (a package the repo imports — `doeff_hy._wire.dump-json`).
//!
//! `bare_calls::defk_names_over` knows only the defks of the repo's own Hy files, so a bare call of an imported package's defk was never found (agora-controllers `f49e758fd8a`
//! returned `doeff_hy._wire`'s `dump-json` bare from a `:post str` defk, and stopped the turn start in production). This file adds the names those imports reach.
//!
//! The resolution is not written again here: `origins::Origins` already finds the file of an imported module (the repo, the path dependencies of `[tool.uv.sources]`, `.venv`, and the
//! `--import-root` of the commit hook) and follows a re-export (`from m import x as x` under `if TYPE_CHECKING:`, a `_LAZY_EXPORTS` table) to the module that defines the name. The defks of that file
//! are read by the same `bare_calls::defk_names_in` as the repo's. The spelling the repo used (`doeff_hy.dump_json`) and the defining module's (`doeff_hy._wire.dump_json`) both enter the set,
//! so a call is matched whichever way it was imported.
//!
//! A name that cannot be traced into a package the repo declares as a local path dependency (`[tool.uv.sources]` with a `path`) is returned as a note (not silently 0): the index does not know that package's defks.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use doeff_indexer::hy_index::reader::{Node, Reader};

use super::bare_calls::{defk_names_in, DefkNames};
use super::facts::hy_bindings;
use super::facts_cache;
use super::smells::{children, Hy, Scope};
use crate::origins::{Located, Origins};

/// What the imports of some files reach outside the repo.
#[derive(Debug, Default)]
pub struct ExternalDefks {
    /// The defks (both spellings — as imported and as defined).
    pub names: DefkNames,
    /// One note per package the repo declares as a dependency that could not be traced (the index does not know that package's defks).
    pub notes: Vec<String>,
}

/// The names (`module.name`, mangled) a Hy source spells through its imports — the candidates that may be a defk of an imported package.
/// A name of the file's own module (a bare symbol with no import) is not a candidate.
fn imported_names_in(source: &str, own: &str) -> BTreeSet<String> {
    let bindings = hy_bindings(source, own);
    if bindings.is_empty() {
        return BTreeSet::new();
    }
    let scope = Scope { module: own, bindings: &bindings };
    let mut reader = Reader::new(source, 0, source.len());
    let forms = reader.read_all();
    let hy = Hy { src: source };
    let mut found = BTreeSet::new();
    let mut pending: Vec<&doeff_indexer::hy_index::reader::Form> = forms.iter().collect();
    while let Some(form) = pending.pop() {
        if let Some(symbol) = hy.symbol(form) {
            if spelled_through_an_import(symbol, &bindings) {
                let qualified = scope.qualify(symbol);
                if qualified.rsplit_once('.').is_some_and(|(module, _)| !module.is_empty() && module != own) {
                    found.insert(qualified);
                }
            }
        }
        if !matches!(form.node, Node::Symbol) {
            pending.extend(children(form));
        }
    }
    found
}

/// Whether the symbol starts with an imported name (`dump-json`, `w.dump-json`, `doeff-hy.-wire.dump-json` for `(import doeff-hy._wire)`).
fn spelled_through_an_import(symbol: &str, bindings: &BTreeMap<String, String>) -> bool {
    if bindings.contains_key(symbol.split('.').next().unwrap_or(symbol)) {
        return true;
    }
    symbol.rmatch_indices('.').any(|(at, _)| bindings.contains_key(&symbol[..at]))
}

/// The candidates of each file (cached per file by contents — the same kind of fact for a whole run and a one-file run), with the file they were spelled in.
fn candidates_over(root: &Path, reach: facts_cache::Reach, files: &[(String, PathBuf)]) -> Vec<(String, BTreeSet<String>)> {
    facts_cache::per_file_in(reach, root, "imported-names-by-file", "", files, |rel, path| {
        let source = std::fs::read_to_string(path).ok()?;
        let names = source.contains("(import").then(|| imported_names_in(&source, &super::affected_tests::module_name(root, rel)))?;
        (!names.is_empty()).then(|| (rel.to_string(), names))
    })
}

/// The defks outside `root` that the imports of the Hy `files` reach (a whole run, or the few files a one-file run names). `import_roots` are the extra starting dirs of the
/// architecture declaration (and the commit hook's `--import-root`).
pub fn over(root: &Path, import_roots: &[PathBuf], reach: facts_cache::Reach, files: &[(String, PathBuf)]) -> ExternalDefks {
    let candidates = crate::timing::timed("external-defks.candidates", || candidates_over(root, reach, files));
    crate::timing::timed("external-defks.resolve", || resolve(root, import_roots, &candidates))
}

/// The defks outside `root` that the imports of the file `rel` (its `source` as the run holds it) reach.
pub fn of_source(root: &Path, import_roots: &[PathBuf], rel: &str, source: &str) -> ExternalDefks {
    let names = imported_names_in(source, &super::affected_tests::module_name(root, rel));
    resolve(root, import_roots, &[(rel.to_string(), names)])
}

/// The defks among the candidates of each file that live outside `root` (the import roots above a file are tried first for its candidates — a package in a nested dir).
fn resolve(root: &Path, import_roots: &[PathBuf], per_file: &[(String, BTreeSet<String>)]) -> ExternalDefks {
    let mut out = ExternalDefks::default();
    if per_file.is_empty() {
        return out;
    }
    let empty = std::collections::HashMap::new();
    let mut origins = Origins::new(root, &empty).with_roots(import_roots.iter().cloned());
    let declared = declared_packages(root);
    // The defks of one defining module, read once (module -> its names; None when its file could not be read).
    let mut read: BTreeMap<String, Option<DefkNames>> = BTreeMap::new();
    let mut unresolved: BTreeSet<String> = BTreeSet::new();
    // The modules known to live in the repo (every name of them is the repo's own index's business, and a whole run asks about thousands of them).
    let mut inside_modules: BTreeSet<String> = BTreeSet::new();
    for (written_in, qualified) in per_file.iter().flat_map(|(rel, names)| names.iter().map(move |name| (rel.as_str(), name))) {
        let Some((module, _)) = qualified.rsplit_once('.') else { continue };
        if inside_modules.contains(module) {
            continue;
        }
        match origins.locate(qualified, Some(written_in)) {
            Located::Inside => {
                inside_modules.insert(module.to_string());
            }
            Located::Outside { canonical, file } => {
                let (defining, _) = canonical.rsplit_once('.').unwrap_or((module, ""));
                let names = read.entry(defining.to_string()).or_insert_with(|| {
                    std::fs::read_to_string(&file).ok().filter(|source| source.contains("(defk")).map(|source| defk_names_in(&source, defining))
                });
                if let Some(names) = names.as_ref().filter(|names| names.contains(&canonical)) {
                    out.names.extend(names.only(&canonical));
                    out.names.alias(&canonical, qualified);
                }
            }
            Located::Missing => {
                let package = module.split('.').next().unwrap_or(module);
                if declared.contains(package) {
                    unresolved.insert(package.to_string());
                }
            }
        }
    }
    out.notes = unresolved
        .into_iter()
        .map(|package| {
            format!(
                "DOEFF126: package `{package}` is a path dependency of [tool.uv.sources] but its source was not found from the import roots (the path, .venv, --import-root) — its defks are not in the index"
            )
        })
        .collect();
    out
}

/// The import names of the packages the repo declares as local path dependencies (the keys of `[tool.uv.sources]` that have a `path`; lowercase, `-` and `.` as `_`). A package the repo
/// takes from an index or a git URL is installed into `.venv` and is not expected beside the checkout (a checkout with no `.venv` — a merge gate — cannot see it, and holding every run for
/// the dozens of them would hold every run forever), so only a path dependency that cannot be found is a note.
fn declared_packages(root: &Path) -> BTreeSet<String> {
    let Ok(text) = std::fs::read_to_string(root.join("pyproject.toml")) else { return BTreeSet::new() };
    let Ok(value) = text.parse::<toml::Table>() else { return BTreeSet::new() };
    let Some(sources) = value.get("tool").and_then(|t| t.get("uv")).and_then(|u| u.get("sources")).and_then(|s| s.as_table()) else { return BTreeSet::new() };
    sources
        .iter()
        .filter(|(_, source)| source.get("path").is_some())
        .map(|(key, _)| key.trim().to_lowercase().replace(['-', '.'], "_"))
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

    /// A project `app` with a path dependency `lib` whose `lib/__init__.py` re-exports `dump_json` from `lib._wire`.
    fn project(extra: &[(&str, &str)]) -> tempfile::TempDir {
        let mut files = vec![
            ("app/pyproject.toml", "[project]\nname = \"app\"\ndependencies = [\"lib\"]\n[tool.uv.sources]\nlib = { path = \"../lib\", editable = true }\n"),
            ("lib/src/lib/__init__.py", "from typing import TYPE_CHECKING\nif TYPE_CHECKING:\n    from lib._wire import dump_json as dump_json\n_LAZY_EXPORTS = {\"dump_json\": \"lib._wire\"}\ndef __getattr__(name):\n    raise AttributeError(name)\n"),
            ("lib/src/lib/_wire.hy", "(defk dump-json [value]\n  {:post [(: % str)]}\n  \"x\")\n(defn plain [x] x)\n"),
        ];
        files.extend_from_slice(extra);
        tree(&files)
    }

    fn resolved(dir: &tempfile::TempDir, source: &str) -> ExternalDefks {
        let root = dir.path().join("app");
        let candidates = imported_names_in(source, "app.m");
        resolve(&root, &[], &[("m.hy".to_string(), candidates)])
    }

    #[test]
    fn a_defk_imported_from_its_defining_module_is_indexed() {
        let dir = project(&[]);
        let found = resolved(&dir, "(import lib._wire [dump-json])\n(defk f [x] (dump-json x))\n");
        assert!(found.names.contains("lib._wire.dump_json"), "{:?}", found.names);
        assert!(found.notes.is_empty(), "{:?}", found.notes);
    }

    #[test]
    fn a_defk_imported_through_the_package_that_re_exports_it_is_indexed_under_both_spellings() {
        let dir = project(&[]);
        let found = resolved(&dir, "(import lib [dump-json])\n(defk f [x] (dump-json x))\n");
        assert!(found.names.contains("lib.dump_json"), "{:?}", found.names);
        assert!(found.names.contains("lib._wire.dump_json"), "{:?}", found.names);
    }

    #[test]
    fn a_plain_function_of_the_package_is_not_a_defk() {
        let dir = project(&[]);
        let found = resolved(&dir, "(import lib._wire [plain])\n(defk f [x] (plain x))\n");
        assert!(found.names.is_empty());
    }

    #[test]
    fn a_path_dependency_that_cannot_be_found_is_a_note_and_an_index_package_or_an_undeclared_one_is_not() {
        let dir = tree(&[("app/pyproject.toml", "[project]\nname = \"app\"\ndependencies = [\"missing-pkg>=1\", \"from-index\"]\n[tool.uv.sources]\nmissing-pkg = { path = \"../missing-pkg\" }\n")]);
        let root = dir.path().join("app");
        let candidates = imported_names_in("(import missing-pkg._x [f])\n(import from-index._y [g])\n(import os.path [join])\n(f 1)\n(g 1)\n(join 1)\n", "app.m");
        let found = resolve(&root, &[], &[("m.hy".to_string(), candidates)]);
        assert!(found.names.is_empty());
        assert_eq!(found.notes.len(), 1, "{:?}", found.notes);
        assert!(found.notes[0].contains("`missing_pkg`"), "{:?}", found.notes);
    }

    #[test]
    fn a_module_of_the_repo_is_not_read_again() {
        let dir = tree(&[("app/pyproject.toml", "[project]\nname = \"app\"\ndependencies = []\n"), ("app/app/__init__.py", ""), ("app/app/inner.hy", "(defk f [x] x)\n")]);
        let root = dir.path().join("app");
        let candidates = imported_names_in("(import app.inner [f])\n(f 1)\n", "app.m");
        let found = resolve(&root, &[], &[("m.hy".to_string(), candidates)]);
        assert!(found.names.is_empty());
    }

    #[test]
    fn only_names_spelled_through_an_import_are_candidates() {
        let names = imported_names_in("(import a.b [c])\n(import x.y)\n(defn g [] (c 1) (local 2) (x.y.z 3) (len []))\n", "app.m");
        assert_eq!(names.into_iter().collect::<Vec<_>>(), vec!["a.b.c".to_string(), "x.y.z".to_string()]);
    }
}
