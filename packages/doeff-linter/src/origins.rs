//! The single resolver that resolves where a name is defined (the canonical name).
//!
//! The same object can be imported both from the module that defined it and from an entry point that re-exports it (`from x import Y as Y`, the name -> module table of `__getattr__`, Hy's
//! `(import x [Y])`). The index name (`qualify.rs` of doeff-indexer) is the spelling that chains the written import statements, and merely re-importing from an entry point
//! changes the spelling. The rules that match by name (the effect-section keys of DOEFF143, 157, 164, 167, 206, the table matching, and the layer judgment), and DOEFF002 (`rules::class_inheritance`), which resolves a class's base
//! to a class in the same repo, use the re-export tracing here and read names that do not depend on the spelling.
//!
//! - Reads the bindings of a Python module (`import`, `from … import …`, including inside `if TYPE_CHECKING:`), and for a module that has `__getattr__`, the
//!   table from string names to modules (the `_LAZY_EXPORTS` shape — a lazily loaded entry point).
//! - For Hy modules, reads the doeff-indexer index (top-level definitions and imports).
//! - The starting dirs for looking up a module's file are decided by the caller (DOEFF002 only inside the repo; for effect names, the project root and the path dependencies outside it —
//!   the paths in `[tool.uv.sources]` of `pyproject.toml`, the dirs in `.pth` of `.venv`, and site-packages).
//! - The tracing goes up to `MAX_REEXPORT_DEPTH` steps. A name that cannot be resolved returns None and is not silently reduced to the spelling (the caller reports it as a finding).

mod module_files;
mod python_module;
mod starting_dirs;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use doeff_indexer::hy_index::{self, HyFileIndex};
use rustpython_parser::{parse, Mode};

use crate::path_dep_flag::PathDependencyDirs;
use crate::project::batch_memo::Reads;
use crate::project::file_stamp;
use crate::search_roots::{DirList, SearchLookup, SearchRoots};

use module_files::SOURCE_FILES;
use python_module::{absolute, PythonModule};

pub(crate) use module_files::{lookup, ModuleFile, PYTHON_FILES};
pub(crate) use python_module::{dotted_parts, lazy_exports, python_bindings, reexport_hop, Binding, Hop};
pub(crate) use starting_dirs::{dependency_roots, path_dependencies, PathDependency, RootBound, StartingDirs};

/// The upper limit on the steps of tracing a re-export.
pub(crate) const MAX_REEXPORT_DEPTH: usize = 8;

/// The reading of one module file.
enum Facts {
    Python(PythonModule),
    Hy(Arc<HyFileIndex>),
    Unreadable,
}

/// Resolves a name of an effect and the like (full name `<module>.<name>`) to the canonical name of its definition. Resolved once per name and per file within one judgment.
pub(crate) struct Origins<'a> {
    search: SearchRoots<'a>,
    /// The index of the project's Hy files (path from root -> index) — used without re-reading.
    project_hy: &'a HashMap<String, HyFileIndex>,
    /// The modules of the project's Hy files (index name — `-` in a dir becomes `_`) -> path from root.
    project_modules: HashMap<String, String>,
    files: HashMap<PathBuf, Arc<Facts>>,
    /// (The dir of the file where the name was written, name) -> the resolved name.
    names: HashMap<(Option<PathBuf>, String), Option<String>>,
}

impl<'a> Origins<'a> {
    /// The resolver that looks up the project root `root`'s modules and the sources of path dependencies outside it (the ones in `named` from their named dirs), sharing nothing.
    pub(crate) fn new(root: &Path, project_hy: &'a HashMap<String, HyFileIndex>, named: &PathDependencyDirs) -> Self {
        Self::starting_from(StartingDirs::of(root, named, &[]), project_hy, Reads::Alone)
    }

    /// The resolver that looks modules up from `starting`. Its lookups are shared as `reads` says, but only when it looks nothing up in a file's own index (`project_hy` empty), since a name's answer
    /// then depends on the starting dirs and the dir it was written in alone.
    pub(crate) fn starting_from(starting: StartingDirs, project_hy: &'a HashMap<String, HyFileIndex>, reads: Reads<'a>) -> Self {
        let project_modules = project_hy.iter().map(|(rel, index)| (index.module.clone(), rel.clone())).collect();
        Self {
            search: SearchRoots::new(starting.project_root, starting.dirs, if project_hy.is_empty() { reads } else { Reads::Alone }),
            project_hy,
            project_modules,
            files: HashMap::new(),
            names: HashMap::new(),
        }
    }

    /// The canonical name of the definition of the full name `name` (the defining module + name). None when the module's file is not found, or the name's definition is not found and no traceable re-export exists.
    #[cfg(test)]
    fn origin(&mut self, name: &str) -> Option<String> {
        self.origin_from(name, None)
    }

    /// The same as `origin` — also looks up the import starting dirs above the file where the name was written (path from the project root) (packages in nested dirs).
    pub(crate) fn origin_from(&mut self, name: &str, written_in: Option<&str>) -> Option<String> {
        let from = written_in.map(|rel| self.search.project_root.join(rel));
        let dir = from.as_ref().and_then(|f| f.parent().map(Path::to_path_buf));
        let key = (dir.clone(), name.to_string());
        if let Some(hit) = self.names.get(&key) {
            return hit.clone();
        }
        let shared = self.search.keyed(|| SearchLookup::Origin { from: dir.clone(), name: name.to_string() });
        let found = shared.once(|| self.resolve(name, from.as_deref()));
        self.names.insert(key, found.clone());
        found
    }

    /// The file of `module` as named from `written_in` when it is a Hy file of the project, else None.
    pub(crate) fn project_hy_file(&self, module: &str, written_in: &str) -> Option<PathBuf> {
        let file = self.module_file(module, Some(&self.search.project_root.join(written_in)))?;
        (file.starts_with(&self.search.project_root) && file.extension().is_some_and(|ext| ext == "hy")).then_some(file)
    }

    /// The canonical name of `name` (the walk of `origin_from`, without the answers kept).
    fn resolve(&mut self, name: &str, from: Option<&Path>) -> Option<String> {
        name.rsplit_once('.').and_then(|(module, short)| self.walk(module, short, 0, from))
    }

    /// The module's file — looked up in the order of the project's Hy module (index name), the starting dirs above the file where the name was written, and the starting dirs of the project and path dependencies.
    fn module_file(&self, module: &str, from: Option<&Path>) -> Option<PathBuf> {
        if let Some(rel) = self.project_modules.get(module) {
            return Some(self.search.project_root.join(rel));
        }
        let shared = self.search.keyed(|| SearchLookup::ModuleFile { from: from.and_then(Path::parent).map(Path::to_path_buf), module: module.to_string() });
        shared.once(|| {
            let parts: Vec<String> = dotted_parts(module).collect();
            let Some(written_in) = from else { return self.search.dirs.iter().find_map(|root| lookup(root, &parts, SOURCE_FILES)) };
            // The dirs near the file differ from dir to dir, the starting dirs do not: what those hold is looked up once for all the dirs that name the module.
            self.near_roots(written_in).iter().find_map(|root| lookup(root, &parts, SOURCE_FILES)).or_else(|| self.module_file(module, None))
        })
    }

    /// The import starting dirs above `written_in` (`StartingDirs::above`, up to the project root for a file inside it), the same for every file of its dir.
    fn near_roots(&self, written_in: &Path) -> DirList {
        let bound = if written_in.starts_with(&self.search.project_root) { RootBound::Root(&self.search.project_root) } else { RootBound::GitDir };
        self.search.keyed(|| SearchLookup::NearRoots { dir: written_in.parent().map(Path::to_path_buf) }).once(|| StartingDirs::above(written_in, bound).into())
    }

    fn walk(&mut self, module: &str, name: &str, depth: usize, from: Option<&Path>) -> Option<String> {
        if depth > MAX_REEXPORT_DEPTH {
            return None;
        }
        let file = self.module_file(module, from)?;
        let facts = self.facts(&file);
        let next = match facts.as_ref() {
            Facts::Python(python) => {
                if python.defined.contains(name) {
                    return Some(format!("{}.{}", module, name));
                }
                match reexport_hop(&python.bindings, &python.lazy, name) {
                    Some(hop) => hop,
                    None => {
                        let stars = python.stars.clone();
                        return stars.iter().find_map(|star| {
                            let target = absolute(module, &file, star)?;
                            self.walk(&target, name, depth + 1, Some(&file))
                        });
                    }
                }
            }
            Facts::Hy(index) => {
                let mangled = hy_index::mangle(name);
                if index.definitions.iter().any(|d| d.container.is_none() && d.mangled == mangled) {
                    return Some(format!("{}.{}", module, name));
                }
                let import = index.imports.iter().find(|i| {
                    !i.is_require && i.name.is_some() && hy_index::mangle(i.alias.as_deref().or(i.name.as_deref()).unwrap_or_default()) == mangled
                })?;
                let written = import.module.trim_start_matches('.');
                Hop {
                    module: written.to_string(),
                    level: (import.module.len() - written.len()) as u32,
                    name: hy_index::mangle(import.name.as_deref().unwrap_or_default()),
                }
            }
            Facts::Unreadable => return None,
        };
        let target = absolute(module, &file, &next)?;
        self.walk(&target, &next.name, depth + 1, Some(&file))
    }

    fn facts(&mut self, file: &Path) -> Arc<Facts> {
        if let Some(hit) = self.files.get(file) {
            return Arc::clone(hit);
        }
        let hy_file = file.extension().is_some_and(|ext| ext == "hy");
        let facts = if hy_file {
            let rel = file.strip_prefix(&self.search.project_root).ok().map(|rel| rel.to_string_lossy().replace('\\', "/"));
            match rel.and_then(|rel| self.project_hy.get(&rel)) {
                Some(index) => Arc::new(Facts::Hy(Arc::new(index.clone()))),
                None => self.kept_by_contents(file, || Facts::Hy(Arc::new(hy_index::index_file(file.parent().unwrap_or(file), file)))),
            }
        } else {
            self.kept_by_contents(file, || {
                std::fs::read_to_string(file)
                    .ok()
                    .and_then(|source| parse(&source, Mode::Module, &file.to_string_lossy()).ok())
                    .map_or(Facts::Unreadable, |ast| Facts::Python(PythonModule::from(&ast)))
            })
        };
        self.files.insert(file.to_path_buf(), Arc::clone(&facts));
        facts
    }

    /// The reading of `file` made by `read`, kept in the gate's memo by the file's identity when there is one, so a module every file's names lead to is parsed once.
    fn kept_by_contents(&self, file: &Path, read: impl FnOnce() -> Facts) -> Arc<Facts> {
        match file_stamp::stamp_of(file) {
            Some(stamp) => self.search.keyed(|| SearchLookup::OriginFacts { file: file.to_path_buf(), stamp }).once(|| Arc::new(read())),
            None => Arc::new(read()),
        }
    }
}

/// Adds starting dirs after the derived ones (for the checks, for other locations the caller knows); a dir already there is not added twice.
impl Extend<PathBuf> for Origins<'_> {
    /// Appends each dir of `extra` to the end of the resolver's starting dirs, skipping one already among them.
    fn extend<I: IntoIterator<Item = PathBuf>>(&mut self, extra: I) {
        for dir in extra {
            self.search.add(dir);
        }
    }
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

    #[test]
    fn a_name_spelled_through_a_reexporting_root_resolves_to_its_defining_module() {
        let dir = tree(&[
            (
                "pkg/__init__.py",
                "from typing import TYPE_CHECKING\nif TYPE_CHECKING:\n    from pkg._shared.model import Op as Op\n",
            ),
            ("pkg/_shared/__init__.py", ""),
            ("pkg/_shared/model.hy", "(defeffect Op [name])\n"),
        ]);
        let empty = HashMap::new();
        let mut origins = Origins::new(dir.path(), &empty, &PathDependencyDirs::default());
        assert_eq!(origins.origin("pkg.Op").as_deref(), Some("pkg._shared.model.Op"));
        assert_eq!(origins.origin("pkg._shared.model.Op").as_deref(), Some("pkg._shared.model.Op"));
    }

    #[test]
    fn a_lazy_export_table_and_a_hy_import_are_followed() {
        let dir = tree(&[
            (
                "pkg/__init__.py",
                "from importlib import import_module\n_LAZY = {\"Op\": \"pkg._inner\"}\ndef __getattr__(name):\n    return getattr(import_module(_LAZY[name]), name)\n",
            ),
            ("pkg/_inner.hy", "(import pkg._model [Op])\n"),
            ("pkg/_model.py", "class Op:\n    pass\n"),
        ]);
        let empty = HashMap::new();
        let mut origins = Origins::new(dir.path(), &empty, &PathDependencyDirs::default());
        assert_eq!(origins.origin("pkg.Op").as_deref(), Some("pkg._model.Op"));
    }

    #[test]
    fn a_relative_reexport_climbs_from_the_package() {
        let dir = tree(&[("pkg/__init__.py", "from .sub.model import Op\n"), ("pkg/sub/model.py", "Op = object()\n")]);
        let empty = HashMap::new();
        let mut origins = Origins::new(dir.path(), &empty, &PathDependencyDirs::default());
        assert_eq!(origins.origin("pkg.Op").as_deref(), Some("pkg.sub.model.Op"));
    }

    #[test]
    fn a_path_dependency_outside_the_root_is_read() {
        let dir = tree(&[
            ("project/pyproject.toml", "[tool.uv.sources]\nlib = { path = \"../lib\", editable = true }\n"),
            ("lib/src/lib/__init__.py", "from lib._effects import Op as Op\n"),
            ("lib/src/lib/_effects.py", "class Op:\n    pass\n"),
        ]);
        let empty = HashMap::new();
        let mut origins = Origins::new(&dir.path().join("project"), &empty, &PathDependencyDirs::default());
        assert_eq!(origins.origin("lib.Op").as_deref(), Some("lib._effects.Op"));
    }

    #[test]
    fn a_moved_module_shim_is_followed_through_its_star_import() {
        let dir = tree(&[
            (
                "pkg/old.py",
                "import sys\nfrom typing import TYPE_CHECKING\nif TYPE_CHECKING:\n    from pkg._new import *\nsys.modules[__name__] = __import__('pkg._new')\n",
            ),
            ("pkg/_new.hy", "(defeffect Op [name])\n"),
        ]);
        let empty = HashMap::new();
        let mut origins = Origins::new(dir.path(), &empty, &PathDependencyDirs::default());
        assert_eq!(origins.origin("pkg.old.Op").as_deref(), Some("pkg._new.Op"));
    }

    #[test]
    fn a_package_under_a_nested_import_root_is_found_from_the_file_that_names_it() {
        let dir = tree(&[("tool/cli/app/__init__.py", ""), ("tool/cli/app/model.py", "class Op:\n    pass\n")]);
        let empty = HashMap::new();
        let mut origins = Origins::new(dir.path(), &empty, &PathDependencyDirs::default());
        assert_eq!(origins.origin("app.model.Op"), None);
        assert_eq!(origins.origin_from("app.model.Op", Some("tool/cli/app/user.hy")).as_deref(), Some("app.model.Op"));
    }

    #[test]
    fn a_name_that_cannot_be_traced_is_none_not_its_spelling() {
        let dir = tree(&[("pkg/__init__.py", "")]);
        let empty = HashMap::new();
        let mut origins = Origins::new(dir.path(), &empty, &PathDependencyDirs::default());
        assert_eq!(origins.origin("pkg.Missing"), None);
        assert_eq!(origins.origin("nowhere.Op"), None);
    }
}
