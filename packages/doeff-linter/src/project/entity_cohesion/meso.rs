//! The meso measures — what one file's reading cannot see: a type whose inherent `impl` is spread over several files, a child that takes its parent's names
//! with `use super::*;`, and how deep each module boundary is.
//!
//! A module's boundary is what it exposes to its parent (every definition seen outside the module — `pub`, `pub(crate)`, `pub(super)`, `pub(in …)`); behind
//! it are the code lines of the module and of every module under it. The effective depth is those lines per exposed definition, so moving code into child
//! modules behind a narrow surface (`scan` → `scan/chars`, `scan/markup`) deepens `scan`, and cutting one type over a parent and a child through many
//! `pub(super)` methods leaves the child shallow. The measures read the modules of one crate (or one directory) and judge nothing.

use std::collections::{BTreeMap, BTreeSet};

use serde::Serialize;

use super::ir::{EntityKind, ModuleIr};

/// A type with inherent `impl` blocks in two or more files.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SplitImpl {
    pub type_name: String,
    /// The file defining the type (None = not among the modules read).
    pub defined_in: Option<String>,
    pub files: Vec<String>,
}

/// One module boundary: what the module exposes to its parent and the code behind it.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ModuleBoundaryDepth {
    pub path: String,
    pub exposed_items: usize,
    /// The code lines of the module and of the modules under it.
    pub subtree_impl_lines: usize,
    /// subtree_impl_lines / max(exposed_items, 1).
    pub effective_depth: f64,
}

/// The meso measures of the modules of one crate.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct MesoCohesion {
    pub split_impl_types: Vec<SplitImpl>,
    pub use_super_glob_files: Vec<String>,
    pub boundaries: Vec<ModuleBoundaryDepth>,
}

/// Measures the modules of one crate (their `rel` paths are read as the module tree: `a/x.rs` and `a/x/mod.rs` are `x`, and `a/x/**` is under it).
pub fn measure_meso(modules: &[ModuleIr]) -> MesoCohesion {
    let stems: Vec<(&str, String)> = modules.iter().map(|m| (m.rel.as_str(), stem(&m.rel))).collect();
    let boundaries = modules
        .iter()
        .zip(&stems)
        .map(|(module, (path, own))| {
            let exposed_items = module.defs.iter().filter(|d| d.visibility.exposed()).count();
            let subtree_impl_lines = modules.iter().filter(|m| holds((path, own), &m.rel)).map(|m| m.meso.impl_lines).sum();
            let effective_depth = subtree_impl_lines as f64 / exposed_items.max(1) as f64;
            ModuleBoundaryDepth { path: path.to_string(), exposed_items, subtree_impl_lines, effective_depth }
        })
        .collect();
    MesoCohesion {
        split_impl_types: split_impls(modules, &stems),
        use_super_glob_files: modules.iter().filter(|m| m.meso.use_super_globs > 0).map(|m| m.rel.clone()).collect(),
        boundaries,
    }
}

/// The types whose inherent impls are in two or more files, an impl read as of the type defined in its own file, else in the nearest module above it, else
/// the only file defining it (so two modules' own `Config` are not one split type).
fn split_impls(modules: &[ModuleIr], stems: &[(&str, String)]) -> Vec<SplitImpl> {
    let mut groups: BTreeMap<(String, Option<String>), BTreeSet<String>> = BTreeMap::new();
    for module in modules {
        for name in &module.meso.inherent_impls {
            let definers = defining(modules, stems, name);
            let own = definers.iter().find(|(rel, _)| *rel == module.rel);
            let nearest = || definers.iter().filter(|(rel, stem)| *rel != module.rel && under(&module.rel, stem)).max_by_key(|(_, stem)| stem.len());
            let only = || (definers.len() == 1).then(|| &definers[0]);
            let defined_in = own.or_else(nearest).or_else(only).map(|(rel, _)| rel.to_string());
            groups.entry((name.clone(), defined_in)).or_default().insert(module.rel.clone());
        }
    }
    groups
        .into_iter()
        .filter(|(_, files)| files.len() >= 2)
        .map(|((type_name, defined_in), files)| SplitImpl { type_name, defined_in, files: files.into_iter().collect() })
        .collect()
}

/// The files (and their stems) defining a type of the name at their top level.
fn defining<'a>(modules: &'a [ModuleIr], stems: &'a [(&'a str, String)], name: &str) -> Vec<(&'a str, &'a str)> {
    modules
        .iter()
        .zip(stems)
        .filter(|(m, _)| m.defs.iter().any(|d| d.content.kind() == EntityKind::Type && d.owner.is_none() && d.name == name))
        .map(|(_, (rel, own))| (*rel, own.as_str()))
        .collect()
}

/// The directory a module's children are in (`a/x.rs` → `a/x`; `a/x/mod.rs`, `a/lib.rs`, `a/__init__.py` → `a/x`, `a`).
fn stem(rel: &str) -> String {
    let (dir, file) = rel.rsplit_once('/').unwrap_or(("", rel));
    let name = file.rsplit_once('.').map_or(file, |(name, _)| name);
    match name {
        "mod" | "lib" | "main" | "__init__" => dir.to_string(),
        _ if dir.is_empty() => name.to_string(),
        _ => format!("{}/{}", dir, name),
    }
}

/// Whether the file `rel` is the module `path` or a module under it: what `subtree_impl_lines` reads.
pub fn in_subtree(path: &str, rel: &str) -> bool {
    holds((path, &stem(path)), rel)
}

/// `in_subtree` of the module `path` whose children are under `own`.
fn holds((path, own): (&str, &str), rel: &str) -> bool {
    rel == path || under(rel, own)
}

/// Whether the file `rel` is under the directory `stem` (every file is under the root's empty stem).
fn under(rel: &str, stem: &str) -> bool {
    stem.is_empty() || rel.strip_prefix(stem).is_some_and(|rest| rest.starts_with('/'))
}
