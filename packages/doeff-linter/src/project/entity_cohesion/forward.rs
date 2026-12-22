//! The definitions that only hand on an attribute of an imported module (`ir::Forward`): what the Python and Hy readers mark so that the gate can leave them
//! out of the islands it counts as new when the module they name is not one of the repo's (src/cohesion/foreign_forwarders.rs of doeff-design-gate).
//!
//! The reader decides only the spelling, from the import lines of the file: a function whose whole body is one call `alias.attr(…)` that passes its own
//! parameters as they are (a name, a keyword given a name, an unpacked name — no literal, no field read, no other call, no branch), and a value bound to `alias.attr`
//! as it is. A name of a parameter that is also the alias, a decorator, a relative import, and a module that is imported under two names of which one is
//! rebound are all left out: they are read as definitions with a body of their own.

use std::collections::BTreeMap;

use doeff_indexer::hy_index::reader::{Form, Node};
use rustpython_ast::{Arguments, Expr, Stmt};

use super::hy_expr::{head, live, normal, text};
use super::ir::{Forward, Param};

/// The names a file's import lines bind, each with the dotted modules the name may be (`from a import b` is the module `a.b` or a name of the module `a`; a
/// relative import has none — it is a module of the repo).
pub(super) type Imports = BTreeMap<String, Vec<String>>;

fn forward_of(imports: &Imports, alias: &str, attr: &str) -> Option<Forward> {
    let modules = imports.get(alias).filter(|modules| !modules.is_empty())?;
    (!attr.is_empty() && !attr.contains('.')).then(|| Forward { modules: modules.clone(), attr: attr.to_string() })
}

// ---- Hy ----

/// The names the `(import …)` forms of a Hy file bind (`(import a.b :as x)`, `(import a [b c :as d])`, `(import a)`).
pub(super) fn hy_imports(source: &str, forms: &[Form]) -> Imports {
    let mut out = Imports::new();
    for form in forms {
        if let Some(("import", items)) = head(source, form) {
            hy_import(source, &items[1..], &mut out);
        }
    }
    out
}

fn hy_import(source: &str, args: &[&Form], out: &mut Imports) {
    let mut i = 0;
    while i < args.len() {
        let form = args[i];
        i += 1;
        if !matches!(form.node, Node::Symbol) {
            continue;
        }
        let module = normal(text(source, form));
        let relative = module.starts_with('.');
        let kept = |modules: Vec<String>| if relative { Vec::new() } else { modules };
        match args.get(i) {
            Some(next) if matches!(next.node, Node::Keyword) && text(source, next) == ":as" => {
                if let Some(alias) = args.get(i + 1).filter(|f| matches!(f.node, Node::Symbol)) {
                    out.insert(normal(text(source, alias)), kept(vec![module]));
                }
                i += 2;
            }
            Some(next) if next.bracket_items().is_some() => {
                i += 1;
                let names = live(next.bracket_items().unwrap_or(&[]));
                let mut j = 0;
                while j < names.len() {
                    let name = normal(text(source, names[j]));
                    j += 1;
                    let mut bound = name.clone();
                    if names.get(j).is_some_and(|f| text(source, f) == ":as") {
                        if let Some(alias) = names.get(j + 1) {
                            bound = normal(text(source, alias));
                        }
                        j += 2;
                    }
                    if name != "*" {
                        out.insert(bound, kept(vec![format!("{}.{}", module, name), module.clone()]));
                    }
                }
            }
            _ => {
                let first = module.split('.').next().unwrap_or_default().to_string();
                if !first.is_empty() {
                    out.insert(first.clone(), kept(vec![first]));
                }
            }
        }
    }
}

/// The attribute a Hy symbol `alias.attr` names (not when `alias` is a parameter, which then is not the module).
fn hy_attribute(symbol: &str, imports: &Imports, params: &[Param]) -> Option<Forward> {
    let (alias, attr) = symbol.split_once('.')?;
    let alias = normal(alias);
    if params.iter().any(|p| p.name == alias) {
        return None;
    }
    forward_of(imports, &alias, &normal(attr))
}

/// The symbol a call argument passes as it is: a name, or an unpacked name (`#* args`, `#** options`).
fn hy_passed<'a>(source: &str, form: &'a Form) -> Option<&'a Form> {
    match &form.node {
        Node::Symbol => Some(form),
        Node::Prefixed { inner: Some(inner), .. } if text(source, form).starts_with("#*") && matches!(inner.node, Node::Symbol) => Some(inner),
        _ => None,
    }
}

/// The attribute the Hy function whose body forms are `body` forwards its parameters `params` to, when that is all its body does.
pub(super) fn hy_function(source: &str, body: &[&Form], params: &[Param], imports: &Imports) -> Option<Forward> {
    let [form] = body else { return None };
    let (callee, items) = head(source, form)?;
    let forward = hy_attribute(callee, imports, params)?;
    let mut args = items[1..].iter();
    while let Some(arg) = args.next() {
        let value = if matches!(arg.node, Node::Keyword) { args.next()? } else { arg };
        let passed = normal(text(source, hy_passed(source, value)?));
        if !params.iter().any(|p| p.name == passed) {
            return None;
        }
    }
    Some(forward)
}

/// The attribute a Hy `val` binds as it is: the forms after its name are the one symbol `alias.attr`.
pub(super) fn hy_value(source: &str, rest: &[&Form], imports: &Imports) -> Option<Forward> {
    let [value] = rest else { return None };
    matches!(value.node, Node::Symbol).then(|| hy_attribute(text(source, value), imports, &[])).flatten()
}

// ---- Python ----

/// The names the import statements directly under a Python module bind.
pub(super) fn py_imports(body: &[Stmt]) -> Imports {
    let mut out = Imports::new();
    for stmt in body {
        match stmt {
            Stmt::Import(import) => {
                for alias in &import.names {
                    match &alias.asname {
                        Some(bound) => out.insert(bound.to_string(), vec![alias.name.to_string()]),
                        None => {
                            let first = alias.name.split('.').next().unwrap_or_default().to_string();
                            out.insert(first.clone(), vec![first])
                        }
                    };
                }
            }
            Stmt::ImportFrom(from) => {
                let relative = from.level.as_ref().is_some_and(|level| level.to_u32() > 0);
                let module = from.module.as_ref().map(|m| m.to_string()).unwrap_or_default();
                for alias in from.names.iter().filter(|a| a.name.as_str() != "*") {
                    let bound = alias.asname.as_ref().unwrap_or(&alias.name).to_string();
                    let modules = if relative || module.is_empty() { Vec::new() } else { vec![format!("{}.{}", module, alias.name), module.clone()] };
                    out.insert(bound, modules);
                }
            }
            _ => {}
        }
    }
    out
}

fn py_param_names(args: &Arguments) -> Vec<String> {
    let mut names: Vec<String> = args.posonlyargs.iter().chain(&args.args).chain(&args.kwonlyargs).map(|a| a.def.arg.to_string()).collect();
    names.extend(args.vararg.iter().chain(args.kwarg.iter()).map(|a| a.arg.to_string()));
    names
}

fn py_name(expr: &Expr) -> Option<&str> {
    match expr {
        Expr::Name(name) => Some(name.id.as_str()),
        _ => None,
    }
}

/// The attribute a Python `alias.attr` expression names.
pub(super) fn py_attribute(expr: &Expr, imports: &Imports, params: &[String]) -> Option<Forward> {
    let Expr::Attribute(attribute) = expr else { return None };
    let alias = py_name(&attribute.value)?;
    if params.iter().any(|p| p == alias) {
        return None;
    }
    forward_of(imports, alias, attribute.attr.as_str())
}

/// The name a call argument passes as it is: a name, or an unpacked name (`*args`).
fn py_passed(expr: &Expr) -> Option<&str> {
    match expr {
        Expr::Starred(starred) => py_name(&starred.value),
        other => py_name(other),
    }
}

/// The attribute the Python function with these `args`, `decorators` and `body` forwards its parameters to, when its body (past a docstring) is only
/// `return alias.attr(…)` passing them as they are.
pub(super) fn py_function(args: &Arguments, decorators: &[Expr], body: &[Stmt], imports: &Imports) -> Option<Forward> {
    if !decorators.is_empty() {
        return None;
    }
    let is_docstring = |stmt: &Stmt| matches!(stmt, Stmt::Expr(e) if matches!(e.value.as_ref(), Expr::Constant(c) if matches!(c.value, rustpython_ast::Constant::Str(_))));
    let statements = match body {
        [first, rest @ ..] if is_docstring(first) && !rest.is_empty() => rest,
        _ => body,
    };
    let [Stmt::Return(returned)] = statements else { return None };
    let Some(Expr::Call(call)) = returned.value.as_deref() else { return None };
    let params = py_param_names(args);
    let forward = py_attribute(&call.func, imports, &params)?;
    let own = |expr: &Expr| py_passed(expr).is_some_and(|name| params.iter().any(|p| p == name));
    (call.args.iter().all(own) && call.keywords.iter().all(|keyword| own(&keyword.value))).then_some(forward)
}
