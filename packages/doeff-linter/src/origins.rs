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

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use doeff_indexer::hy_index::reader::{Form, Node};
use doeff_indexer::hy_index::{self, HyFileIndex};
use rustpython_ast::{Constant, Expr, Mod, Stmt};
use rustpython_parser::{parse, Mode};

use crate::path_dep_flag::PathDependencyDirs;
use crate::project::batch_memo::Reads;
use crate::project::{file_stamp, shared_forms, smells};
use crate::search_roots::{DirList, SearchLookup, SearchRoots};
use crate::utils::each_statement;

/// The upper limit on the steps of tracing a re-export.
pub(crate) const MAX_REEXPORT_DEPTH: usize = 8;

/// The shapes of files that a Python module is looked up as (`a/b.py` or `a/b/__init__.py`).
pub(crate) const PYTHON_FILES: &[ModuleFile] = &[ModuleFile::Module("py"), ModuleFile::Package("py")];

/// The shapes of files that a Python and Hy module is looked up as (Hy first — the `.pyi` next to a Hy module is a copy of the types, not the definition).
const SOURCE_FILES: &[ModuleFile] =
    &[ModuleFile::Module("hy"), ModuleFile::Module("py"), ModuleFile::Package("py"), ModuleFile::Package("hy")];

/// One file shape of a module (with an extension).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ModuleFile {
    /// `a/b.<ext>`
    Module(&'static str),
    /// `a/b/__init__.<ext>` (a module with no name is the starting point's `__init__.<ext>`)
    Package(&'static str),
}

/// Name bindings in a file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Binding {
    /// `import a.b` (the bound name is `a` — dotted is `a`), `import a.b as c` (dotted is `a.b`).
    Module { dotted: String },
    /// The name of `from <module> import <name>` (level = the number of dots of a relative import).
    Member { module: String, level: u32, name: String },
    /// The same name was bound to different things (an escape route of a try import, and so on) — not decided either way.
    Ambiguous,
}

/// One step beyond a re-export (`from <module> import <name>` — level is the number of dots of a relative import, 0 is absolute).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Hop {
    pub(crate) module: String,
    pub(crate) level: u32,
    pub(crate) name: String,
}

/// The import bindings of a Python module (all import statements directly under the module and nested inside functions, classes, if, and so on).
pub(crate) fn python_bindings(body: &[Stmt]) -> HashMap<String, Binding> {
    let mut bindings = HashMap::new();
    each_statement(body, &mut |stmt| match stmt {
        Stmt::Import(import) => {
            for alias in &import.names {
                let (bound, dotted) = match &alias.asname {
                    Some(asname) => (asname.to_string(), alias.name.to_string()),
                    None => {
                        let head = alias.name.split('.').next().unwrap_or_default().to_string();
                        (head.clone(), head)
                    }
                };
                bind(&mut bindings, bound, Binding::Module { dotted });
            }
        }
        Stmt::ImportFrom(from) => {
            let level = from.level.as_ref().map_or(0, |level| level.to_u32());
            let module = from.module.as_ref().map(|module| module.to_string()).unwrap_or_default();
            for alias in &from.names {
                if alias.name.as_str() == "*" {
                    continue;
                }
                let bound = alias.asname.as_ref().unwrap_or(&alias.name).to_string();
                bind(&mut bindings, bound, Binding::Member { module: module.clone(), level, name: alias.name.to_string() });
            }
        }
        _ => {}
    });
    bindings
}

fn bind(bindings: &mut HashMap<String, Binding>, name: String, binding: Binding) {
    match bindings.get(&name) {
        Some(existing) if *existing != binding => {
            bindings.insert(name, Binding::Ambiguous);
        }
        Some(_) => {}
        None => {
            bindings.insert(name, binding);
        }
    }
}

/// The table of names loaded lazily by `__getattr__` (name -> module) — only when `def __getattr__` exists directly under the module, among the dict literals directly under it,
/// reads those whose keys and values are all strings (`_LAZY_EXPORTS = {"LeaseOp": "pkg._shared.model", …}`).
pub(crate) fn lazy_exports(body: &[Stmt]) -> HashMap<String, String> {
    let has_getattr = body.iter().any(|stmt| matches!(stmt, Stmt::FunctionDef(def) if def.name.as_str() == "__getattr__"));
    let mut out = HashMap::new();
    if !has_getattr {
        return out;
    }
    for stmt in body {
        let value = match stmt {
            Stmt::Assign(assign) => assign.value.as_ref(),
            Stmt::AnnAssign(assign) => match &assign.value {
                Some(value) => value.as_ref(),
                None => continue,
            },
            _ => continue,
        };
        let Expr::Dict(dict) = value else { continue };
        let pairs: Option<Vec<(String, String)>> =
            dict.keys.iter().zip(&dict.values).map(|(key, value)| Some((string(key.as_ref()?)?, string(value)?))).collect();
        out.extend(pairs.into_iter().flatten());
    }
    out
}

fn string(expr: &Expr) -> Option<String> {
    match expr {
        Expr::Constant(constant) => match &constant.value {
            Constant::Str(text) => Some(text.clone()),
            _ => None,
        },
        _ => None,
    }
}

/// One step beyond the re-export of the name `name` — `from x import name` (including an aliased binding) or a row of the lazily loaded name table. Does not trace a binding of the module itself or
/// a binding that cannot be decided.
pub(crate) fn reexport_hop(bindings: &HashMap<String, Binding>, lazy: &HashMap<String, String>, name: &str) -> Option<Hop> {
    match bindings.get(name) {
        Some(Binding::Member { module, level, name }) => Some(Hop { module: module.clone(), level: *level, name: name.clone() }),
        Some(Binding::Module { .. } | Binding::Ambiguous) => None,
        None => lazy.get(name).map(|module| Hop { module: module.clone(), level: 0, name: name.to_string() }),
    }
}

pub(crate) fn dotted_parts(dotted: &str) -> impl Iterator<Item = String> + '_ {
    dotted.split('.').filter(|part| !part.is_empty()).map(str::to_string)
}

/// Looks up a module's path from the starting dir (tries in the order of `files`).
pub(crate) fn lookup(root: &Path, parts: &[String], files: &[ModuleFile]) -> Option<PathBuf> {
    let base = parts.iter().fold(root.to_path_buf(), |path, part| path.join(part));
    files.iter().find_map(|file| {
        let path = match file {
            ModuleFile::Module(_) if parts.is_empty() => return None,
            ModuleFile::Module(ext) => base.with_extension(ext),
            ModuleFile::Package(ext) => base.join(format!("__init__.{}", ext)),
        };
        path.is_file().then_some(path)
    })
}

/// Among the dirs above the file being read, those that do not have `__init__.py` (dirs that become import starting points — a package dir is not a starting point), and its `src`
/// (nearest first). Up to `bound` (the repo root), or if absent, up to a dir that has `.git`.
pub(crate) fn import_roots_within(from: &Path, bound: Option<&Path>) -> Vec<PathBuf> {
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
            Some(root) => current == root,
            None => current.join(".git").exists(),
        };
        if at_root {
            break;
        }
        dir = current.parent();
    }
    roots
}

/// The facts of name definitions and re-exports of one Python module.
struct PythonModule {
    /// Names defined directly under the module (class, function, assignment target names).
    defined: HashSet<String>,
    bindings: HashMap<String, Binding>,
    lazy: HashMap<String, String>,
    /// The target of `from <module> import *` (the shape a moved module's shell shows to the type checker) — searched in order when the name is not found elsewhere.
    stars: Vec<Hop>,
}

impl PythonModule {
    fn of(ast: &Mod) -> Self {
        let Mod::Module(module) = ast else {
            return Self { defined: HashSet::new(), bindings: HashMap::new(), lazy: HashMap::new(), stars: Vec::new() };
        };
        let mut defined = HashSet::new();
        for stmt in &module.body {
            match stmt {
                Stmt::ClassDef(def) => {
                    defined.insert(def.name.to_string());
                }
                Stmt::FunctionDef(def) => {
                    defined.insert(def.name.to_string());
                }
                Stmt::AsyncFunctionDef(def) => {
                    defined.insert(def.name.to_string());
                }
                Stmt::Assign(assign) => defined.extend(assign.targets.iter().filter_map(name_of)),
                Stmt::AnnAssign(assign) => defined.extend(name_of(&assign.target)),
                _ => {}
            }
        }
        let mut stars = Vec::new();
        each_statement(&module.body, &mut |stmt| {
            if let Stmt::ImportFrom(from) = stmt {
                if from.names.iter().any(|alias| alias.name.as_str() == "*") {
                    let level = from.level.as_ref().map_or(0, |level| level.to_u32());
                    let module = from.module.as_ref().map(|module| module.to_string()).unwrap_or_default();
                    stars.push(Hop { module, level, name: "*".to_string() });
                }
            }
        });
        Self { defined, bindings: python_bindings(&module.body), lazy: lazy_exports(&module.body), stars }
    }
}

fn name_of(expr: &Expr) -> Option<String> {
    match expr {
        Expr::Name(name) => Some(name.id.to_string()),
        _ => None,
    }
}

/// Every symbol (mangled) written inside an `(import …)` of `source`, at any depth: a superset of the names the file binds by importing.
fn spelled_in_imports(source: &str) -> HashSet<String> {
    let (forms, _) = shared_forms::read(source);
    let mut names = HashSet::new();
    let mut pending: Vec<(&Form, bool)> = forms.iter().map(|form| (form, false)).collect();
    while let Some((form, in_import)) = pending.pop() {
        let text = &source[form.span.start..form.span.end];
        if in_import && matches!(form.node, Node::Symbol) {
            names.insert(hy_index::mangle(text));
        }
        let Node::Seq { items, .. } = &form.node else {
            pending.extend(smells::children(form).into_iter().map(|child| (child, in_import)));
            continue;
        };
        let import = items.first().is_some_and(|head| matches!(head.node, Node::Symbol) && &source[head.span.start..head.span.end] == "import");
        pending.extend(items.iter().map(|item| (item, in_import || import)));
    }
    names
}

/// The reading of one module file.
enum Facts {
    Python(PythonModule),
    Hy(Arc<HyFileIndex>),
    Unreadable,
}

/// Where a project's modules are looked up from, derived from the project's own files: it is the same for every file of the project, so a gate derives it once.
#[derive(Debug, Clone)]
pub(crate) struct StartingDirs {
    project_root: PathBuf,
    /// The project root, its `src`, the path dependencies and `.venv`, then the dirs the settings add.
    dirs: DirList,
    /// The dirs of `dependency_roots`, then the dirs the settings add.
    pub(crate) outside: DirList,
}

impl StartingDirs {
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

/// Resolves a name of an effect and the like (full name `<module>.<name>`) to the canonical name of its definition. Resolved once per name and per file within one judgment.
pub(crate) struct Origins<'a> {
    search: SearchRoots<'a>,
    /// The index of the project's Hy files (path from root -> index) — used without re-reading.
    project_hy: &'a HashMap<String, HyFileIndex>,
    /// The modules of the project's Hy files (index name — `-` in a dir becomes `_`) -> path from root.
    project_modules: HashMap<String, String>,
    files: HashMap<PathBuf, Arc<Facts>>,
    /// Hy file -> the names its import forms spell.
    imported: HashMap<PathBuf, Arc<HashSet<String>>>,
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
            imported: HashMap::new(),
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

    /// The same as `origin_from` for a caller that asks only about definitions outside the project: also None when the name's module is a Hy file of the project none of whose imports spells the
    /// name, since such a name ends in that file (or nowhere). Most calls are of such names, and their answer needs only the file's import forms, not the index of its definitions.
    pub(crate) fn origin_beyond_project(&mut self, name: &str, written_in: &str) -> Option<String> {
        let (module, short) = name.rsplit_once('.')?;
        let file = self.module_file(module, Some(&self.search.project_root.join(written_in)))?;
        let in_project = file.starts_with(&self.search.project_root) && file.extension().is_some_and(|ext| ext == "hy");
        if in_project && !self.imported_names(&file).contains(&hy_index::mangle(short)) {
            return None;
        }
        self.origin_from(name, Some(written_in))
    }

    /// The names (mangled) that the import forms of the Hy file `file` spell.
    fn imported_names(&mut self, file: &Path) -> Arc<HashSet<String>> {
        if let Some(hit) = self.imported.get(file) {
            return Arc::clone(hit);
        }
        let read = || Arc::new(std::fs::read_to_string(file).map(|source| spelled_in_imports(&source)).unwrap_or_default());
        let names = match file_stamp::stamp_of(file) {
            Some(stamp) => self.search.keyed(|| SearchLookup::ImportedNames { file: file.to_path_buf(), stamp }).once(read),
            None => read(),
        };
        self.imported.insert(file.to_path_buf(), Arc::clone(&names));
        names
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

    /// The import starting dirs above `written_in` (`import_roots_within`, up to the project root for a file inside it), the same for every file of its dir.
    fn near_roots(&self, written_in: &Path) -> DirList {
        let bound = written_in.starts_with(&self.search.project_root).then_some(self.search.project_root.as_path());
        self.search.keyed(|| SearchLookup::NearRoots { dir: written_in.parent().map(Path::to_path_buf) }).once(|| import_roots_within(written_in, bound).into())
    }

    fn walk(&mut self, module: &str, name: &str, depth: usize, from: Option<&Path>) -> Option<String> {
        if depth > MAX_REEXPORT_DEPTH {
            return None;
        }
        let file = self.module_file(module, from)?;
        let facts = self.facts(&file);
        let package = file.file_stem().is_some_and(|stem| stem == "__init__");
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
                            let target = absolute(module, package, star)?;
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
        let target = absolute(module, package, &next)?;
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
                    .map_or(Facts::Unreadable, |ast| Facts::Python(PythonModule::of(&ast)))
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

/// Converts a relative import (level steps) to an absolute module, from the module that wrote it (for a package's `__init__`, the package itself).
fn absolute(module: &str, package: bool, hop: &Hop) -> Option<String> {
    if hop.level == 0 {
        return Some(hop.module.clone());
    }
    let mut base: Vec<&str> = module.split('.').filter(|p| !p.is_empty()).collect();
    if !package {
        base.pop()?;
    }
    for _ in 1..hop.level {
        base.pop()?;
    }
    base.extend(hop.module.split('.').filter(|p| !p.is_empty()));
    Some(base.join("."))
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

/// The dirs of `.venv`'s site-packages, and the dirs listed by the `.pth` files there (lines starting with `import` and comments are not read).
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

    #[test]
    fn a_name_is_asked_beyond_the_project_only_when_the_module_imports_it() {
        let dir = tree(&[
            ("app/pyproject.toml", "[tool.uv.sources]\nlib = { path = \"../lib\" }\n"),
            ("app/pkg/entry.hy", "(import lib.wire [dump-json :as dump])\n(defn own [] 1)\n(defn late [] (import lib.wire [read-json]) (read-json))\n"),
            ("lib/lib/wire.hy", "(defk dump-json [v] v)\n(defk read-json [v] v)\n"),
        ]);
        let empty = HashMap::new();
        let mut origins = Origins::new(&dir.path().join("app"), &empty, &PathDependencyDirs::default());
        for (name, beyond) in [("pkg.entry.dump", Some("lib.wire.dump_json")), ("pkg.entry.read_json", Some("lib.wire.read_json")), ("lib.wire.dump_json", Some("lib.wire.dump_json")), ("pkg.entry.own", None)] {
            assert_eq!(origins.origin_beyond_project(name, "pkg/caller.hy").as_deref(), beyond, "{name}");
        }
        assert_eq!(origins.origin_from("pkg.entry.own", Some("pkg/caller.hy")).as_deref(), Some("pkg.entry.own"));
    }
}
