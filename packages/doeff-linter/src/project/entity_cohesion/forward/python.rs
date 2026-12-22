//! The Python reader of the definitions that only hand on an attribute of an imported module (the rules are in forward.rs).

use std::collections::BTreeMap;

use rustpython_ast::{Arguments, Constant, Expr, Mod, Stmt};
use rustpython_parser::{parse, Mode};

use super::{Forward, ImportBinding, ImportBindings};

/// The forwards of the top-level `def`s (not `async`, not decorated) and assignments of one name in the Python file `source`, by name (Err = it does not parse).
pub(super) fn forwards(rel: &str, source: &str) -> Result<BTreeMap<String, Forward>, String> {
    let parsed = parse(source, Mode::Module, rel).map_err(|error| format!("does not form a syntax tree: {}", error))?;
    let Mod::Module(module) = parsed else { return Err("not a module".to_string()) };
    let imports = bindings(&module.body);
    let mut found = BTreeMap::new();
    for stmt in &module.body {
        if let Some((name, forward)) = definition_forward(stmt, &imports) {
            found.insert(name, forward);
        }
    }
    Ok(found)
}

/// The names the `import a.b as x`, `import a` and `from a import b as c` statements among `body` bind.
fn bindings(body: &[Stmt]) -> ImportBindings {
    let mut imports = ImportBindings::new();
    for stmt in body {
        match stmt {
            Stmt::Import(import) => {
                for alias in &import.names {
                    let first = alias.name.split('.').next().unwrap_or_default().to_string();
                    match &alias.asname {
                        Some(bound) => imports.bind(bound.to_string(), ImportBinding::Modules(vec![alias.name.to_string()])),
                        None => imports.bind(first.clone(), ImportBinding::Modules(vec![first])),
                    }
                }
            }
            Stmt::ImportFrom(from) => {
                let relative = from.level.as_ref().is_some_and(|level| level.to_u32() > 0);
                let module = from.module.as_ref().map(|m| m.to_string()).unwrap_or_default();
                for alias in from.names.iter().filter(|a| a.name.as_str() != "*") {
                    let bound = alias.asname.as_ref().unwrap_or(&alias.name).to_string();
                    let binding = if relative || module.is_empty() { ImportBinding::Unforwardable } else { ImportBinding::Modules(vec![format!("{}.{}", module, alias.name), module.clone()]) };
                    imports.bind(bound, binding);
                }
            }
            _ => {}
        }
    }
    imports
}

/// The name a top-level statement defines and what it forwards to: a `def` without decorator whose body only forwards its parameters, or a name assigned
/// `alias.attr` as it is.
fn definition_forward(stmt: &Stmt, imports: &ImportBindings) -> Option<(String, Forward)> {
    match stmt {
        Stmt::FunctionDef(f) if f.decorator_list.is_empty() => Some((f.name.to_string(), function_forward(&f.args, &f.body, imports)?)),
        Stmt::Assign(assign) => match assign.targets.as_slice() {
            [Expr::Name(name)] => Some((name.id.to_string(), attribute(&assign.value, imports, &[])?)),
            _ => None,
        },
        Stmt::AnnAssign(assign) => match (assign.target.as_ref(), assign.value.as_deref()) {
            (Expr::Name(name), Some(value)) => Some((name.id.to_string(), attribute(value, imports, &[])?)),
            _ => None,
        },
        _ => None,
    }
}

/// The names of the parameters of a Python function (the `*args` and `**kwargs` among them).
fn param_names(args: &Arguments) -> Vec<String> {
    let mut names: Vec<String> = args.posonlyargs.iter().chain(&args.args).chain(&args.kwonlyargs).map(|a| a.def.arg.to_string()).collect();
    names.extend(args.vararg.iter().chain(args.kwarg.iter()).map(|a| a.arg.to_string()));
    names
}

/// The name a Python expression is, when it is only a name.
fn name_of(expr: &Expr) -> Option<&str> {
    match expr {
        Expr::Name(name) => Some(name.id.as_str()),
        _ => None,
    }
}

/// The attribute a Python `alias.attr` expression names (not when `alias` is one of `params`, which then is not the module).
fn attribute(expr: &Expr, imports: &ImportBindings, params: &[String]) -> Option<Forward> {
    let Expr::Attribute(attribute) = expr else { return None };
    let alias = name_of(&attribute.value)?;
    if params.iter().any(|p| p == alias) {
        return None;
    }
    imports.forward(alias, attribute.attr.as_str())
}

/// The name a call argument passes as it is: a name, or an unpacked name (`*args`).
fn passed(expr: &Expr) -> Option<&str> {
    match expr {
        Expr::Starred(starred) => name_of(&starred.value),
        other => name_of(other),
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

/// The attribute the Python function with these `args` and `body` forwards its parameters to, when its body is only `return alias.attr(…)` passing them as they are.
fn function_forward(args: &Arguments, body: &[Stmt], imports: &ImportBindings) -> Option<Forward> {
    let [Stmt::Return(returned)] = past_docstring(body) else { return None };
    let Some(Expr::Call(call)) = returned.value.as_deref() else { return None };
    let params = param_names(args);
    let forward = attribute(&call.func, imports, &params)?;
    let own = |expr: &Expr| passed(expr).is_some_and(|name| params.iter().any(|p| p == name));
    (call.args.iter().all(own) && call.keywords.iter().all(|keyword| own(&keyword.value))).then_some(forward)
}
