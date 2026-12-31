//! Turns drafts into findings: laws, registry keys, stale registry rows and labels decide the severity.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use crate::models::Severity;
use super::{law, registry, semantic};
use super::draft::{Draft, zero_range};
use super::explain::{Explain, Narrator};
use super::law::LawSpec;
use super::names::hy_mangle;
use super::registry::Registry;
use super::report::{Finding, FindingOrigin, Standing};
use super::rule::ProjectRule;
use super::semantic_judge::SemanticProbe;
use super::settings::ProjectSettings;

/// One DOEFF126 hit paired with what it calls bare (returned by `bare_call_hits`, so a reader compares hits without parsing the key).
#[derive(Debug, Clone)]
pub(crate) struct BareCallHit {
    pub(crate) finding: Finding,
    pub(crate) callee: BareCallee,
}

/// What a DOEFF126 hit calls bare: the closed set of its two forms (read from `Explain::BareDefkCall` and `Explain::ParamCalledBare` by `finish`).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum BareCallee {
    /// A defk called bare in `definition` (mangled) whose name including the module is `qualified` (the spelling `DefkNames` holds).
    Defk { definition: String, qualified: String },
    /// An argument `param` (mangled) of `definition` called bare, whose caller passes a defk or fnk.
    Argument { definition: String, param: String },
}

impl TryFrom<&Explain> for BareCallee {
    /// The material is not a DOEFF126 hit (nothing more to say).
    type Error = ();

    /// What the explanation material of a DOEFF126 hit calls bare (Err for the material of any other rule).
    fn try_from(explain: &Explain) -> Result<BareCallee, ()> {
        if let Explain::BareDefkCall { call } = explain {
            return Ok(BareCallee::Defk { definition: call.definition.clone(), qualified: call.qualified.clone() });
        }
        if let Explain::ParamCalledBare { call } = explain {
            return Ok(BareCallee::Argument { definition: call.definition.clone(), param: hy_mangle(&call.param) });
        }
        Err(())
    }
}

/// The violation key `<path from the repo root>::<law name or rule ID>[::<detail>]` (the spelling that the registry and the false-positive list match against — built in this one place).
fn finding_key(law: Option<&LawSpec>, rule: ProjectRule, rel: &str, detail: Option<&str>) -> String {
    let segment = law.map(|l| l.name.as_str()).unwrap_or_else(|| rule.id());
    match detail {
        Some(detail) => format!("{}::{}::{}", rel, segment, detail),
        None => format!("{}::{}", rel, segment),
    }
}

/// Among the rules named by the key's separator (the second of `<path>::<law name or rule ID>[::<detail>]`), those judged in this run (enabled, not a semantic rule, and
/// not being reconciled). Keys whose rule cannot be looked up from the separator (keys of other checks sharing the registry dir) and keys of rules that were not judged are empty.
fn judged_rules_of(key: &str, settings: &ProjectSettings, enabled: &BTreeSet<ProjectRule>) -> Vec<ProjectRule> {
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

/// DOEFF166: among registry keys, those for rules judged in this run that match none of the drafts' keys become drafts (in key order; key detail = the registry key).
pub(super) fn stale_registry_drafts(root: &Path, settings: &ProjectSettings, enabled: &BTreeSet<ProjectRule>, registry: &Registry, drafts: &[Draft]) -> Vec<Draft> {
    let found: BTreeSet<String> = drafts
        .iter()
        .map(|draft| finding_key(settings.law_for(draft.rule, draft.layer), draft.rule, &draft.rel, draft.detail.as_deref()))
        .collect();
    registry
        .keys
        .iter()
        .filter(|key| !found.contains(*key))
        .filter_map(|key| {
            let rules = judged_rules_of(key, settings, enabled);
            if rules.is_empty() {
                return None;
            }
            let source = registry.origins.get(key).cloned().unwrap_or_else(|| "registry".to_string());
            let ids: Vec<String> = rules.iter().map(|rule| rule.id().to_string()).collect();
            Some(Draft {
                rule: ProjectRule::RegistryEntryStale,
                layer: None,
                path: root.join(&source),
                rel: source.clone(),
                range: zero_range(),
                message: format!("registry {} key {} no longer matches ({} was applied to the whole repo) — delete the line", source, key, ids.join("・")),
                detail: Some(key.clone()),
                base: Severity::Error,
                explain: Explain::RegistryEntryStale { key: key.clone(), source, rules: ids },
            })
        })
        .collect()
}

/// The list of human verdicts (false positives and true positives of semantic rules — key -> reason).
#[derive(Debug, Default, Clone)]
pub(super) struct JudgedLabels {
    pub(super) false_positives: BTreeMap<String, String>,
    pub(super) true_positives: BTreeMap<String, String>,
}

/// Reads the settings' list of false positives and list of true positives of semantic rules. A key listed in both is accumulated as a conflict reason and read as neither.
pub(super) fn judged_labels(root: &Path, settings: &ProjectSettings, errors: &mut Vec<String>) -> JudgedLabels {
    let Some(semantic) = &settings.semantic else { return JudgedLabels::default() };
    let negatives = registry::JudgedKeys::load(root, &semantic.false_positives, registry::Absent::Unreadable);
    let positives = registry::JudgedKeys::load(root, &semantic.true_positives, registry::Absent::Unreadable);
    errors.extend(negatives.problems);
    errors.extend(positives.problems);
    let mut labels = JudgedLabels { false_positives: negatives.reasons, true_positives: positives.reasons };
    let both: Vec<String> = labels.false_positives.keys().filter(|k| labels.true_positives.contains_key(*k)).cloned().collect();
    for key in both {
        errors.push(format!("conflict in verdict lists: {} is in both the false-positive list and the true-positive list — read as neither", key));
        labels.false_positives.remove(&key);
        labels.true_positives.remove(&key);
    }
    labels
}

/// Matches human verdicts against Jev's answers (in key order). A definition that is listed but has no answer (unjudged, or no longer present) is counted only in listed.
pub(super) fn labeled_summary(settings: &ProjectSettings, labels: &JudgedLabels, probes: &[SemanticProbe]) -> semantic::LabeledSummary {
    let mut summary = semantic::LabeledSummary::default();
    summary.positives.listed = labels.true_positives.len();
    summary.negatives.listed = labels.false_positives.len();
    for probe in probes {
        let key = finding_key(settings.law_for(probe.rule, probe.layer), probe.rule, &probe.rel, Some(&probe.detail));
        let expect = match (labels.true_positives.contains_key(&key), labels.false_positives.contains_key(&key)) {
            (true, _) => true,
            (false, true) => false,
            (false, false) => continue,
        };
        let count = if expect { &mut summary.positives } else { &mut summary.negatives };
        count.judged += 1;
        count.flagged += usize::from(probe.flagged);
        summary.items.push(semantic::LabeledAnswer { key, rule: probe.rule.id().to_string(), expect, probability: probe.probability, flagged: probe.flagged });
    }
    summary.items.sort_by(|a, b| a.key.cmp(&b.key));
    summary
}

/// The violations of the drafts (law, key, registry and reconciling applied, in path and position order) with the count a semantic rule's false-positive list removed and the DOEFF126 hits paired with what each calls bare.
pub(super) fn finish(drafts: Vec<Draft>, settings: &ProjectSettings, registry: &Registry, false_positives: &BTreeMap<String, String>) -> (Vec<Finding>, usize, Vec<BareCallHit>) {
    let narrator = Narrator { layers: settings.layers.as_ref(), raw: settings.raw.as_ref() };
    let mut dropped = 0;
    let mut paired: Vec<(Finding, Option<BareCallee>)> = drafts
        .into_iter()
        .filter_map(|draft| {
            let law = settings.law_for(draft.rule, draft.layer);
            let key = finding_key(law, draft.rule, &draft.rel, draft.detail.as_deref());
            if draft.rule.is_semantic() && false_positives.contains_key(&key) {
                dropped += 1;
                return None;
            }
            // DOEFF206 is not lowered by the registry (even if listed, the hit stays untouched).
            let registered = registry.keys.contains(&key) && draft.rule.lowered_by_registry();
            let base = settings.severity.get(&draft.rule).copied().unwrap_or(draft.base);
            let reconciling = settings.registry.reconciling.contains(&draft.rule);
            let severity = if reconciling {
                Severity::Info
            } else {
                match (registered, base) {
                    (true, Severity::Error) => settings.registered_severity.get(&draft.rule).copied().unwrap_or(Severity::Warning),
                    // A warning listed in the registry (such as an old form during migration) is lowered to info.
                    (true, Severity::Warning) => Severity::Info,
                    (_, base) => base,
                }
            };
            let probability = match &draft.explain {
                Explain::Semantic { probability, .. } => Some(*probability),
                Explain::PlainCallableDoubt { chosen_probability, .. } => Some(*chosen_probability),
                Explain::ClassRoleDoubt { probability, .. } => Some(*probability),
                Explain::MixedConcerns { probability, .. } => Some(*probability),
                _ => None,
            };
            let callee = BareCallee::try_from(&draft.explain).ok();
            let finding = Finding {
                origin: if probability.is_some() { FindingOrigin::Jev } else { FindingOrigin::Linter },
                probability,
                rule: draft.rule,
                law: law.map(|l| l.name.clone()),
                adr: law.and_then(|l| l.adr.clone()),
                severity,
                path: draft.path,
                rel: draft.rel,
                range: draft.range,
                message: draft.message,
                hint: narrator.hint(&draft.explain).unwrap_or_else(|| draft.rule.hint().to_string()),
                key,
                base_severity: base,
                standing: Standing::of(registered, reconciling),
                registered,
                explanation: narrator.explain(&draft.explain, law),
            };
            Some((finding, callee))
        })
        .collect();
    paired.sort_by(|(a, _), (b, _)| (&a.rel, a.range.start, a.rule).cmp(&(&b.rel, b.range.start, b.rule)));
    let hits = paired.iter().filter_map(|(finding, callee)| callee.clone().map(|callee| BareCallHit { finding: finding.clone(), callee })).collect();
    (paired.into_iter().map(|(finding, _)| finding).collect(), dropped, hits)
}
