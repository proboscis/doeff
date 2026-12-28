//! Records which other non-main-guard definitions in a module mention each function's name.
//!
//! `module::module_graph` merges methods into their owner type, folds `MainGuard` into its target, and drops edge direction, so it cannot separate sibling
//! method calls or exclude `__main__` entries without breaking `k_mod*`. This module keeps the directed per-function reader list separate from both
//! `ModuleGraph` and `FunctionCohesion`.

use std::collections::{HashMap, HashSet};

use serde::Serialize;

use super::function::qualified;
use super::ir::{Content, EntityKind, ModuleIr};

/// One function of a module with the other definitions in the same module that mention its name.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FunctionReaders {
    pub name: String,
    pub line: usize,
    pub readers: Vec<String>,
}

/// Indexes non-main-guard definitions by each mentioned function name in qualified-name order.
fn mention_index<'a>(ir: &'a ModuleIr, fn_names: &HashSet<&str>, names: &[String]) -> HashMap<&'a str, Vec<usize>> {
    let mut by_name: HashMap<&'a str, Vec<usize>> = HashMap::with_capacity(fn_names.len());
    for (idx, def) in ir.defs.iter().enumerate() {
        let mut record = |name: &'a str| {
            if fn_names.contains(name) {
                let list = by_name.entry(name).or_default();
                if list.last() != Some(&idx) {
                    list.push(idx);
                }
            }
        };
        match &def.content {
            Content::MainGuard(_) => {}
            Content::Type(decl) => {
                for name in &decl.names {
                    record(name.as_str());
                }
            }
            Content::Function(_) | Content::Value(_) => {
                for name in def.names.iter().chain(&def.members) {
                    record(name.as_str());
                }
            }
        }
    }
    for indices in by_name.values_mut() {
        indices.sort_by(|&a, &b| names[a].cmp(&names[b]));
    }
    by_name
}

/// Lists each function of `ir` with the sorted names of the other non-main-guard definitions that mention it.
pub fn function_readers(ir: &ModuleIr) -> Vec<FunctionReaders> {
    let fn_names: HashSet<&str> =
        ir.defs.iter().filter(|def| def.content.kind() == EntityKind::Function).map(|def| def.name.as_str()).collect();
    if fn_names.is_empty() {
        return Vec::new();
    }
    let names: Vec<String> =
        ir.defs.iter().map(|def| if matches!(def.content, Content::MainGuard(_)) { String::new() } else { qualified(def) }).collect();
    let by_name = mention_index(ir, &fn_names, &names);
    ir.defs
        .iter()
        .enumerate()
        .filter(|(_, def)| def.content.kind() == EntityKind::Function)
        .map(|(idx, def)| {
            let mut readers = Vec::new();
            if let Some(indices) = by_name.get(def.name.as_str()) {
                for &other in indices {
                    if other == idx {
                        continue;
                    }
                    let reader = &names[other];
                    if readers.last() != Some(reader) {
                        readers.push(reader.clone());
                    }
                }
            }
            FunctionReaders { name: names[idx].clone(), line: def.line, readers }
        })
        .collect()
}
