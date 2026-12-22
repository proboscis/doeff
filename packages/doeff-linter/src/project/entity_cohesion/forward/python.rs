//! The Python reader of the definitions that only hand on an attribute of an imported module (the rules are in forward.rs).

use std::collections::BTreeMap;

use rustpython_ast::{Arguments, Constant, Expr, Stmt};

use super::{forward_of, Forward};

/// The names the import statements directly under a Python module bind, each with the dotted modules the name may be (a relative import has none).
pub(crate) struct PyImports(BTreeMap<String, Vec<String>>);

impl PyImports {
    /// Reads the names the `import a.b as x`, `import a` and `from a import b as c` statements among `body` bind.
    pub(crate) fn read(body: &[Stmt]) -> PyImports {
        let mut imports = PyImports(BTreeMap::new());
        for stmt in body {
            match stmt {
                Stmt::Import(import) => {
                    for alias in &import.names {
                        let first = alias.name.split('.').next().unwrap_or_default().to_string();
                        match &alias.asname {
                            Some(bound) => imports.0.insert(bound.to_string(), vec![alias.name.to_string()]),
                            None => imports.0.insert(first.clone(), vec![first]),
                        };
                    }
                }
                Stmt::ImportFrom(from) => {
                    let relative = from.level.as_ref().is_some_and(|level| level.to_u32() > 0);
                    let module = from.module.as_ref().map(|m| m.to_string()).unwrap_or_default();
                    for alias in from.names.iter().filter(|a| a.name.as_str() != "*") {
                        let bound = alias.asname.as_ref().unwrap_or(&alias.name).to_string();
                        let modules = if relative || module.is_empty() { Vec::new() } else { vec![format!("{}.{}", module, alias.name), module.clone()] };
                        imports.0.insert(bound, modules);
                    }
                }
                _ => {}
            }
        }
        imports
    }
}

/// The names of the parameters of a Python function (the `*args` and `**kwargs` among them).
fn py_param_names(args: &Arguments) -> Vec<String> {
    let mut names: Vec<String> = args.posonlyargs.iter().chain(&args.args).chain(&args.kwonlyargs).map(|a| a.def.arg.to_string()).collect();
    names.extend(args.vararg.iter().chain(args.kwarg.iter()).map(|a| a.arg.to_string()));
    names
}

/// The name a Python expression is, when it is only a name.
fn py_name(expr: &Expr) -> Option<&str> {
    match expr {
        Expr::Name(name) => Some(name.id.as_str()),
        _ => None,
    }
}

/// The attribute a Python `alias.attr` expression names (not when `alias` is one of `params`, which then is not the module).
pub(crate) fn py_attribute(expr: &Expr, imports: &PyImports, params: &[String]) -> Option<Forward> {
    let Expr::Attribute(attribute) = expr else { return None };
    let alias = py_name(&attribute.value)?;
    if params.iter().any(|p| p == alias) {
        return None;
    }
    forward_of(imports.0.get(alias), attribute.attr.as_str())
}

/// The name a call argument passes as it is: a name, or an unpacked name (`*args`).
fn py_passed(expr: &Expr) -> Option<&str> {
    match expr {
        Expr::Starred(starred) => py_name(&starred.value),
        other => py_name(other),
    }
}

/// The statements of a function body past its docstring (a docstring that is the whole body is a statement).
fn past_docstring(body: &[Stmt]) -> &[Stmt] {
    let is_docstring = |stmt: &Stmt| matches!(stmt, Stmt::Expr(e) if matches!(e.value.as_ref(), Expr::Constant(c) if matches!(c.value, Constant::Str(_))));
    match body {
        [first, rest @ ..] if is_docstring(first) && !rest.is_empty() => rest,
        _ => body,
    }
}

/// The attribute the Python function with these `args` and `body` (and no decorator) forwards its parameters to, when its body is only `return alias.attr(…)` passing them as they are.
pub(crate) fn py_function(args: &Arguments, body: &[Stmt], imports: &PyImports) -> Option<Forward> {
    let [Stmt::Return(returned)] = past_docstring(body) else { return None };
    let Some(Expr::Call(call)) = returned.value.as_deref() else { return None };
    let params = py_param_names(args);
    let forward = py_attribute(&call.func, imports, &params)?;
    let own = |expr: &Expr| py_passed(expr).is_some_and(|name| params.iter().any(|p| p == name));
    (call.args.iter().all(own) && call.keywords.iter().all(|keyword| own(&keyword.value))).then_some(forward)
}
