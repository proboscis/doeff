//! The Hy reader of the definitions that only hand on an attribute of an imported module (the rules are in forward.rs).

use std::collections::BTreeMap;

use doeff_indexer::hy_index::reader::{Form, Node, Prefix, Reader};

use super::super::hy::{body_start, param_list, FUNCTION_HEADS};
use super::super::hy_expr::{head, live, normal, text};
use super::super::ir::Param;
use super::{Forward, ImportBinding, ImportBindings};

/// The forwards of the top-level `defn`-like forms and `val` forms of the Hy file `source`, by the name each form has in the measures (Err = it cannot be read).
pub(super) fn forwards(source: &str) -> Result<BTreeMap<String, Forward>, String> {
    let mut reader = Reader::new(source, 0, source.len());
    let forms = reader.read_all();
    if let Some(issue) = reader.issues.first() {
        return Err(format!("{} places the Hy reader cannot read (first = {:?})", reader.issues.len(), issue));
    }
    let imports = bindings(source, &forms);
    let mut found = BTreeMap::new();
    for form in &forms {
        if let Some((name, forward)) = definition_forward(source, form, &imports) {
            found.insert(name, forward);
        }
    }
    Ok(found)
}

/// The names the `(import a.b :as x)`, `(import a [b c :as d])` and `(import a)` forms among `forms` bind.
fn bindings(source: &str, forms: &[Form]) -> ImportBindings {
    let mut imports = ImportBindings::new();
    for form in forms {
        if let Some(("import", items)) = head(source, form) {
            bind_import(source, &items[1..], &mut imports);
        }
    }
    imports
}

/// Binds the names one `(import …)` form (its arguments `args`) gives.
fn bind_import(source: &str, args: &[&Form], imports: &mut ImportBindings) {
    let mut i = 0;
    while i < args.len() {
        let form = args[i];
        i += 1;
        if !matches!(form.node, Node::Symbol) {
            continue;
        }
        let module = normal(text(source, form));
        let kept = |modules: Vec<String>| if module.starts_with('.') { ImportBinding::Unforwardable } else { ImportBinding::Modules(modules) };
        match args.get(i) {
            Some(next) if matches!(next.node, Node::Keyword) && text(source, next) == ":as" => {
                if let Some(alias) = args.get(i + 1).filter(|f| matches!(f.node, Node::Symbol)) {
                    imports.bind(normal(text(source, alias)), kept(vec![module.clone()]));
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
                        imports.bind(bound, kept(vec![format!("{}.{}", module, name), module.clone()]));
                    }
                }
            }
            _ => {
                let first = module.split('.').next().unwrap_or_default().to_string();
                if !first.is_empty() {
                    imports.bind(first.clone(), kept(vec![first]));
                }
            }
        }
    }
}

/// The name a top-level form defines and what it forwards to: a `defn`-like form without decorator whose body only forwards its parameters, or a `val`
/// bound to `alias.attr` as it is.
fn definition_forward(source: &str, form: &Form, imports: &ImportBindings) -> Option<(String, Forward)> {
    let (head_name, items) = head(source, form)?;
    let name = match &items.get(1)?.node {
        Node::Symbol => text(source, items[1]),
        Node::Annotated { target: Some(target), .. } if matches!(target.node, Node::Symbol) => text(source, target),
        _ => return None,
    };
    let rest = &items[2..];
    let forward = if FUNCTION_HEADS.contains(&head_name) {
        let params = rest.first().and_then(|f| f.bracket_items()).map(|items| param_list(source, items)).unwrap_or_default();
        function_forward(source, &rest[body_start(rest)..], &params, imports)?
    } else if head_name == "val" {
        value_forward(source, rest, imports)?
    } else {
        return None;
    };
    Some((normal(name), forward))
}

/// The attribute a Hy symbol `alias.attr` names (not when `alias` is a parameter, which then is not the module).
fn attribute(symbol: &str, imports: &ImportBindings, params: &[Param]) -> Option<Forward> {
    let (alias, attr) = symbol.split_once('.')?;
    let alias = normal(alias);
    if params.iter().any(|p| p.name == alias) {
        return None;
    }
    imports.forward(&alias, &normal(attr))
}

/// The symbol a call argument passes as it is: a name, or an unpacked name (`#* args`, `#** options`).
fn passed(form: &Form) -> Option<&Form> {
    match &form.node {
        Node::Symbol => Some(form),
        Node::Prefixed { prefix: Prefix::Unpack | Prefix::UnpackMapping, inner: Some(inner) } if matches!(inner.node, Node::Symbol) => Some(inner),
        _ => None,
    }
}

/// The attribute the Hy function whose body forms are `body` forwards its parameters `params` to, when that is all its body does.
fn function_forward(source: &str, body: &[&Form], params: &[Param], imports: &ImportBindings) -> Option<Forward> {
    let [form] = body else { return None };
    let (callee, items) = head(source, form)?;
    let forward = attribute(callee, imports, params)?;
    let mut args = items[1..].iter();
    while let Some(arg) = args.next() {
        let value = if matches!(arg.node, Node::Keyword) { args.next()? } else { arg };
        let name = normal(text(source, passed(value)?));
        if !params.iter().any(|p| p.name == name) {
            return None;
        }
    }
    Some(forward)
}

/// The attribute a Hy `val` binds as it is: the forms after its name are the one symbol `alias.attr`.
fn value_forward(source: &str, rest: &[&Form], imports: &ImportBindings) -> Option<Forward> {
    let [value] = rest else { return None };
    matches!(value.node, Node::Symbol).then(|| attribute(text(source, value), imports, &[])).flatten()
}
