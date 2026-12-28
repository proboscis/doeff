//! Records which other non-main-guard definitions in a module mention each function's name.
//!
//! `module::module_graph` merges methods into their owner type, folds `MainGuard` into its target, and drops edge direction, so it cannot separate sibling
//! method calls or exclude `__main__` entries without breaking `k_mod*`. This module keeps the directed per-function reader list separate from both
//! `ModuleGraph` and `FunctionCohesion`.

use std::collections::{BTreeMap, BTreeSet};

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

/// Indexes every non-main-guard definition by the unqualified names it mentions.
fn mention_index(ir: &ModuleIr) -> BTreeMap<&str, Vec<(usize, String)>> {
    let mut by_name: BTreeMap<&str, Vec<(usize, String)>> = BTreeMap::new();
    for (idx, def) in ir.defs.iter().enumerate() {
        let reader = qualified(def);
        match &def.content {
            Content::MainGuard(_) => {}
            Content::Type(decl) => {
                for name in &decl.names {
                    by_name.entry(name.as_str()).or_default().push((idx, reader.clone()));
                }
            }
            Content::Function(_) | Content::Value(_) => {
                for name in def.names.iter().chain(&def.members) {
                    by_name.entry(name.as_str()).or_default().push((idx, reader.clone()));
                }
            }
        }
    }
    by_name
}

/// Lists each function of `ir` with the sorted names of the other non-main-guard definitions that mention it.
pub fn function_readers(ir: &ModuleIr) -> Vec<FunctionReaders> {
    let by_name = mention_index(ir);
    ir.defs
        .iter()
        .enumerate()
        .filter(|(_, def)| def.content.kind() == EntityKind::Function)
        .map(|(idx, def)| {
            let readers: Vec<String> = by_name
                .get(def.name.as_str())
                .into_iter()
                .flatten()
                .filter(|(other, _)| *other != idx)
                .map(|(_, reader)| reader.clone())
                .collect::<BTreeSet<_>>()
                .into_iter()
                .collect();
            FunctionReaders { name: qualified(def), line: def.line, readers }
        })
        .collect()
}
