//! The definitions that only hand on an attribute of a module of another language are not counted as islands of `module-islands` (the same as the
//! modules of a types-only layer, src/cohesion/types_only.rs): a Hy or Python function whose whole body is one call `alias.attr(…)` passing its own parameters
//! as they are, and a value bound to `alias.attr` as it is, where `alias` is an import of a module no .py or .hy of the repo holds (a PyO3 bridge, a native
//! extension). When a body moves into such a module, the calls that joined the entities of the old body go with it and each entry left in the file stands alone;
//! the module they moved to is measured by its own language's reading, and counting its entries here again would measure one body twice.
//!
//! What stays: `after.module.k_mod_star`, `before.k_mod_star` and `island_shift` carry every island, the forwarding ones too — only the count a `module-islands`
//! finding reads (and the base's it is compared with) leaves out an island whose every definition is such a forward. A forward to a module of the repo (a .py or
//! .hy, which the reading of this gate counts), a function with anything of its own in its body (a literal, a branch, a field read, a second call), and an island
//! that holds any other definition are counted as before, so a facade that hides a decision in the repo's own code is still seen.
//!
//! A module is "of the repo" when a .py or .hy of the base's tree or of the change, taken without its extension (and `__init__`), ends with the dotted name
//! of the import (`controllers.agent_task.core.cli_host_rules` → `…/controllers/agent_task/core/cli_host_rules.hy`): the end of the path and not its start, so a
//! package under any source root is found. A tree that cannot be listed counts every module as the repo's (more findings, never fewer), as does a relative
//! import.

use std::cell::OnceCell;
use std::collections::{BTreeSet, HashSet};

use doeff_linter::project::entity_cohesion::ModuleIr;

use super::Change;
use crate::git::BaseTree;

/// The .py and .hy modules of the repo as the change leaves it, listed on the first question (a change that forwards nothing never lists the tree).
pub(super) struct RepoModules<'a> {
    tree: &'a BaseTree,
    /// The paths the change holds after it (a path it removes is still taken as there: more findings, never fewer).
    changed: Vec<String>,
    names: OnceCell<Option<HashSet<String>>>,
}

impl<'a> RepoModules<'a> {
    pub(super) fn new(tree: &'a BaseTree, changes: &[Change]) -> RepoModules<'a> {
        RepoModules { tree, changed: changes.iter().filter(|c| c.now.text().is_some()).map(|c| c.rel.clone()).collect(), names: OnceCell::new() }
    }

    fn names(&self) -> &Option<HashSet<String>> {
        self.names.get_or_init(|| match self.tree.paths() {
            Ok(paths) => Some(paths.iter().chain(&self.changed).flat_map(|path| module_names(path)).collect()),
            Err(reason) => {
                eprintln!("doeff-design-gate cohesion: the modules of the repo are unknown, no forward is left out of the islands — {}", reason);
                None
            }
        })
    }

    /// Whether the module named `dotted` is one the repo holds as a .py or .hy (a tree that cannot be listed holds every module).
    fn holds(&self, dotted: &str) -> bool {
        self.names().as_ref().map_or(true, |names| names.contains(dotted))
    }

    /// The names of the definitions of `ir` that only forward to a module the repo does not hold as a .py or .hy.
    pub(super) fn left_out(&self, ir: &ModuleIr) -> BTreeSet<String> {
        ir.defs
            .iter()
            .filter(|def| def.owner.is_none())
            .filter_map(|def| def.forwards.as_ref().map(|forward| (def, forward)))
            .filter(|(_, forward)| !forward.modules.iter().any(|module| self.holds(module)))
            .map(|(def, _)| def.name.clone())
            .collect()
    }
}

/// The dotted names a .py or .hy path may be imported by: each tail of its directories and its stem (`a/b/c.py` → `a.b.c`, `b.c`, `c`; `a/b/__init__.py` →
/// `a.b`, `b`). Another file gives none.
fn module_names(path: &str) -> Vec<String> {
    let Some(stem) = path.strip_suffix(".py").or_else(|| path.strip_suffix(".hy")) else { return Vec::new() };
    let stem = stem.strip_suffix("/__init__").unwrap_or(stem);
    let parts: Vec<&str> = stem.split('/').filter(|p| !p.is_empty()).collect();
    (0..parts.len()).map(|from| parts[from..].join(".")).collect()
}

/// The number of islands behind k_mod* that a `module-islands` finding counts: those with a definition that is not left out. With nothing left out it is
/// `m.module.k_mod_star` itself.
pub(super) fn counted_islands(k_mod_star: usize, islands: &[Vec<String>], left_out: &BTreeSet<String>) -> usize {
    if left_out.is_empty() {
        return k_mod_star;
    }
    islands.iter().filter(|island| !island.iter().all(|name| left_out.contains(name))).count()
}
