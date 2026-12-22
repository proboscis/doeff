//! The Hy reader of the definitions that only hand on an attribute of an imported module (the rules are in forward.rs).

use std::collections::BTreeMap;

use doeff_indexer::hy_index::reader::{Form, Node};

use super::super::hy_expr::{head, live, normal, text};
use super::super::ir::Param;
use super::{forward_of, Forward};

/// The names the `(import …)` forms of a Hy file bind, each with the dotted modules the name may be (a relative import has none).
pub(crate) struct HyImports(BTreeMap<String, Vec<String>>);

impl HyImports {
    /// Reads the names the `(import a.b :as x)`, `(import a [b c :as d])` and `(import a)` forms among `forms` bind.
    pub(crate) fn read(source: &str, forms: &[Form]) -> HyImports {
        let mut imports = HyImports(BTreeMap::new());
        for form in forms {
            if let Some(("import", items)) = head(source, form) {
                hy_import(source, &items[1..], &mut imports);
            }
        }
        imports
    }
}

/// Binds the names one `(import …)` form (its arguments `args`) gives in `imports`.
fn hy_import(source: &str, args: &[&Form], imports: &mut HyImports) {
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
                    imports.0.insert(normal(text(source, alias)), kept(vec![module]));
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
                        imports.0.insert(bound, kept(vec![format!("{}.{}", module, name), module.clone()]));
                    }
                }
            }
            _ => {
                let first = module.split('.').next().unwrap_or_default().to_string();
                if !first.is_empty() {
                    imports.0.insert(first.clone(), kept(vec![first]));
                }
            }
        }
    }
}

/// The attribute a Hy symbol `alias.attr` names (not when `alias` is a parameter, which then is not the module).
fn hy_attribute(symbol: &str, imports: &HyImports, params: &[Param]) -> Option<Forward> {
    let (alias, attr) = symbol.split_once('.')?;
    let alias = normal(alias);
    if params.iter().any(|p| p.name == alias) {
        return None;
    }
    forward_of(imports.0.get(&alias), &normal(attr))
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
pub(crate) fn hy_function(source: &str, body: &[&Form], params: &[Param], imports: &HyImports) -> Option<Forward> {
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
pub(crate) fn hy_value(source: &str, rest: &[&Form], imports: &HyImports) -> Option<Forward> {
    let [value] = rest else { return None };
    matches!(value.node, Node::Symbol).then(|| hy_attribute(text(source, value), imports, &[])).flatten()
}
