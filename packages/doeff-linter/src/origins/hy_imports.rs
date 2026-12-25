//! What one Hy file says about a call head written in it: whether the file itself defines the name, else the modules its import forms name for it.

use doeff_indexer::hy_index::{self, HyFileIndex, Import};

use super::python_module::Hop;

/// Where a call head written in a Hy file leads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum FirstStep {
    /// The file itself defines the name.
    Here,
    /// The modules to look the (mangled) name up in, in order (empty when nothing in the file binds the head).
    Through(Vec<Hop>),
}

/// Where the call head `head` leads from the Hy file of `index`: its own top-level definition, else the one import that binds the head
/// (`(import m [f :as g])`, `(import m)`, `(import m :as n)`, `(import pkg [m])`), else each `(import m *)`. An import written inside a definition counts for the whole file.
pub(super) fn first_step(index: &HyFileIndex, head: &str) -> FirstStep {
    let parts: Vec<String> = head.split('.').map(hy_index::mangle).collect();
    let Some((name, path)) = parts.split_last() else { return FirstStep::Through(Vec::new()) };
    if !path.is_empty() {
        return FirstStep::Through(index.imports.iter().filter(|import| !import.is_require).find_map(|import| imported_module(import, path, name)).into_iter().collect());
    }
    if defines(index, name) {
        return FirstStep::Here;
    }
    FirstStep::Through(hy_import_hop(index, name).map_or_else(|| hy_star_hops(index, name), |hop| vec![hop]))
}

/// Whether the Hy file of `index` defines the mangled name `mangled` at its top level.
fn defines(index: &HyFileIndex, mangled: &str) -> bool {
    index.definitions.iter().any(|definition| definition.container.is_none() && definition.mangled == mangled)
}

/// The module `import` names, as a hop to the mangled name `name` in it (the dots of a relative import become its level).
fn hop_to(module: &str, name: String) -> Hop {
    let written = module.trim_start_matches('.');
    Hop { module: written.to_string(), level: (module.len() - written.len()) as u32, name }
}

/// The import of `index` that binds the mangled name `mangled` to a name of a module, or None.
fn hy_import_hop(index: &HyFileIndex, mangled: &str) -> Option<Hop> {
    let import = index.imports.iter().find(|import| {
        !import.is_require && import.name.is_some() && hy_index::mangle(import.alias.as_deref().or(import.name.as_deref()).unwrap_or_default()) == mangled
    })?;
    Some(hop_to(&import.module, hy_index::mangle(import.name.as_deref().unwrap_or_default())))
}

/// A hop to the mangled name `mangled` in the module of each `(import m *)` form of `index`, in order.
fn hy_star_hops(index: &HyFileIndex, mangled: &str) -> Vec<Hop> {
    index.imports.iter().filter(|import| !import.is_require && import.name.as_deref() == Some("*")).map(|import| hop_to(&import.module, mangled.to_string())).collect()
}

/// A hop to the mangled name `mangled` in the module that the mangled dotted path `path` (a call head without its last part) names when `import` binds its first part, or None.
fn imported_module(import: &Import, path: &[String], mangled: &str) -> Option<Hop> {
    let below = |module: &str, rest: &[String]| {
        let joiner = if module.is_empty() || module.ends_with('.') || rest.is_empty() { "" } else { "." };
        hop_to(&format!("{}{}{}", module, joiner, rest.join(".")), mangled.to_string())
    };
    match (import.name.as_deref(), import.alias.as_deref()) {
        (Some("*"), _) => None,
        (Some(name), alias) => (path[0] == hy_index::mangle(alias.unwrap_or(name))).then(|| {
            let mut rest = vec![hy_index::mangle(name)];
            rest.extend_from_slice(&path[1..]);
            below(&import.module, &rest)
        }),
        (None, Some(alias)) => (path[0] == hy_index::mangle(alias)).then(|| below(&import.module, &path[1..])),
        (None, None) => {
            let written: Vec<String> = import.module.split('.').map(hy_index::mangle).collect();
            (written.starts_with(path) || path.starts_with(&written)).then(|| below("", path))
        }
    }
}
