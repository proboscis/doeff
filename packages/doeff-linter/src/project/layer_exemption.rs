//! The rules a layer of architecture.hy exempts its modules from.

use std::collections::BTreeSet;
use std::path::Path;
use std::sync::Arc;

use super::draft::Draft;
use super::macro_reach;
use super::rule::ProjectRule;

/// The definition-writing rules (only those of ProjectRule::exemptible_by_layer) that the layer declaration's (the nearest architecture.hy above the file) `:exempt` removed by naming this file's module,
/// and, only when DOEFF110 is removed, the "names reachable from any
/// defmacro of the package" (macro_reach). Decided at the same one point as Python's per-statement rules (crate::population). If the declaration cannot be read, nothing is
/// removed — it does not silently go green (an unreadable declaration is named by DOEFF032 of the Python files of the same package).
pub(super) struct LayerExemption {
    rules: BTreeSet<ProjectRule>,
    reached: Option<Arc<BTreeSet<String>>>,
}

pub(super) fn layer_exemption(path: &Path) -> LayerExemption {
    match crate::population::population_of(path) {
        Ok(crate::population::FilePopulation::Exempt { rules, declaration, .. }) => {
            let rules: BTreeSet<ProjectRule> =
                rules.iter().filter_map(|id| ProjectRule::parse(id)).filter(|rule| rule.exemptible_by_layer()).collect();
            let reached = rules
                .contains(&ProjectRule::DefnForbidden)
                .then(|| declaration.parent().map(macro_reach::reached_in_package))
                .flatten();
            LayerExemption { rules, reached }
        }
        Ok(crate::population::FilePopulation::Plain) | Err(_) => LayerExemption { rules: BTreeSet::new(), reached: None },
    }
}

/// Drops the hits of removed rules. For DOEFF110, drops only the defn reachable from any defmacro of the package, and keeps a defn that is not reachable (a definition at
/// execution time — the watch of decision 2 of #2877) with the reason added.
pub(super) fn without_exempted(found: Vec<Draft>, exemption: &LayerExemption) -> Vec<Draft> {
    found
        .into_iter()
        .filter_map(|draft| {
            if !exemption.rules.contains(&draft.rule) {
                return Some(draft);
            }
            let reached = draft.rule != ProjectRule::DefnForbidden
                || matches!((&exemption.reached, &draft.detail), (Some(reached), Some(name)) if reached.contains(name));
            (!reached).then(|| Draft {
                message: format!(
                    "{} — a module the layer declaration excluded from DOEFF110, but no defmacro of the package reaches it (a definition at execution time)",
                    draft.message
                ),
                ..draft
            })
        })
        .collect()
}
