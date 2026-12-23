//! The reading of one Python module: the names it defines, the names it re-exports and the steps those re-exports lead to.

use std::collections::{HashMap, HashSet};
use std::path::Path;

use rustpython_ast::{Constant, Expr, Mod, Stmt};

use crate::utils::each_statement;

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

/// Binds `name` to `binding`, leaving it `Binding::Ambiguous` when the name was already bound to something else.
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

/// The text of `expr` when it is a string literal, else None.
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

/// The non-empty parts of the dotted module name `dotted`, in order.
pub(crate) fn dotted_parts(dotted: &str) -> impl Iterator<Item = String> + '_ {
    dotted.split('.').filter(|part| !part.is_empty()).map(str::to_string)
}

/// The facts of name definitions and re-exports of one Python module.
pub(super) struct PythonModule {
    /// Names defined directly under the module (class, function, assignment target names).
    pub(super) defined: HashSet<String>,
    pub(super) bindings: HashMap<String, Binding>,
    pub(super) lazy: HashMap<String, String>,
    /// The target of `from <module> import *` (the shape a moved module's shell shows to the type checker) — searched in order when the name is not found elsewhere.
    pub(super) stars: Vec<Hop>,
}

impl From<&Mod> for PythonModule {
    /// The facts of the parsed module `ast` (empty facts when it is not a module).
    fn from(ast: &Mod) -> Self {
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

/// Converts a relative import (level steps) to an absolute module, from the module `module` that the file `written_in` holds (for a package's `__init__`, the package itself).
pub(super) fn absolute(module: &str, written_in: &Path, hop: &Hop) -> Option<String> {
    if hop.level == 0 {
        return Some(hop.module.clone());
    }
    let mut base: Vec<String> = dotted_parts(module).collect();
    if written_in.file_stem().is_none_or(|stem| stem != "__init__") {
        base.pop()?;
    }
    for _ in 1..hop.level {
        base.pop()?;
    }
    base.extend(dotted_parts(&hop.module));
    Some(base.join("."))
}
