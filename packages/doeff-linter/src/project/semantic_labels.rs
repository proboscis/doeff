//! The labels people gave to the hits of the semantic rules.

use std::collections::BTreeMap;
use std::path::Path;

use super::registry;
use super::settings::ProjectSettings;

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
