//! The rules that the keys of the registry name.

use std::collections::BTreeSet;

use super::law;
use super::registry::Registry;
use super::rule::ProjectRule;
use super::settings::ProjectSettings;

/// Among the rules named by the key's separator (the second of `<path>::<law name or rule ID>[::<detail>]`), those judged in this run (enabled, not a semantic rule, and
/// not being reconciled). Keys whose rule cannot be looked up from the separator (keys of other checks sharing the registry dir) and keys of rules that were not judged are empty.
pub(super) fn judged_rules_of(key: &str, settings: &ProjectSettings, enabled: &BTreeSet<ProjectRule>) -> Vec<ProjectRule> {
    named_rules_of(key, settings).into_iter().filter(|rule| enabled.contains(rule)).collect()
}

/// The rules named by any registry key (those DOEFF166 can judge) — the list that a whole run with 166 enabled applies in the same run even if absent from enable.
pub(super) fn rules_named_by_registry(registry: &Registry, settings: &ProjectSettings) -> BTreeSet<ProjectRule> {
    registry.keys.iter().flat_map(|key| named_rules_of(key, settings)).collect()
}

/// Among the rules named by a key's separator, those DOEFF166 can judge (not semantic rules, not being reconciled — semantic rules ask Jev, so they are not
/// applied automatically). Keys whose rule cannot be looked up from the separator are empty.
fn named_rules_of(key: &str, settings: &ProjectSettings) -> Vec<ProjectRule> {
    let Some(segment) = key.split("::").nth(1) else { return Vec::new() };
    let named: Vec<ProjectRule> = match ProjectRule::parse(segment) {
        Some(rule) => vec![rule],
        None => settings
            .laws
            .iter()
            .filter(|law| law.name == segment)
            .flat_map(|law| law.rules.iter())
            .filter_map(|rule| match rule {
                law::ProjectRuleOrExternal::Project(rule) => Some(*rule),
                law::ProjectRuleOrExternal::External(_) => None,
            })
            .collect(),
    };
    named.into_iter().filter(|rule| !rule.is_semantic() && !settings.registry.reconciling.contains(rule)).collect()
}
