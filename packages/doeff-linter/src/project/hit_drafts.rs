//! Turns the hits of the retired-word, typed-value, record-stub, design-evidence, type-substitute and ledger rules into drafts.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use doeff_indexer::hy_index::RawCatalog;

use crate::models::Severity;
use crate::position::LineIndex;
use super::{architecture, design_evidence, ledger_guard, record_stubs, retired, type_substitutes, typed_values};
use super::draft::Draft;
use super::explain::Explain;
use super::rule::ProjectRule;

/// The groups for the enabled rules (if DOEFF150 is disabled, the word groups are empty; if DOEFF151 is disabled, the call groups are empty).
pub(super) fn retired_groups<'a>(architecture: &'a architecture::Architecture, enabled: &BTreeSet<ProjectRule>) -> (&'a [architecture::RetiredWords], &'a [architecture::RetiredCalls]) {
    let words: &[architecture::RetiredWords] = if enabled.contains(&ProjectRule::RetiredWord) { &architecture.retired_words } else { &[] };
    let calls: &[architecture::RetiredCalls] = if enabled.contains(&ProjectRule::RetiredCall) { &architecture.retired_calls } else { &[] };
    (words, calls)
}

/// Judges DOEFF150 and 151 in a whole run (if focus is given, reads only the files under it). The calls inside boundary parts are classified by the catalog (the same catalog of raw side effects
/// as DOEFF106) and checked against the part's :touches.
pub(super) fn judge_retired_files(
    root: &Path,
    architecture: &architecture::Architecture,
    enabled: &BTreeSet<ProjectRule>,
    catalog: &RawCatalog,
    focus: Option<&[PathBuf]>,
) -> (Vec<Draft>, Vec<String>) {
    let (words, calls) = retired_groups(architecture, enabled);
    if words.is_empty() && calls.is_empty() {
        return (Vec::new(), Vec::new());
    }
    let parts = retired::PartCalls::new(calls, &architecture.boundary_touches(), catalog);
    let (found, errors) = retired::find(root, words, calls, &parts, focus);
    let drafts = found.into_iter().flat_map(|file| retired_drafts(&file.path, &file.source, file.words, file.calls)).collect();
    (drafts, errors)
}

/// Turns the hits of DOEFF144 into draft violations (for one file — the key detail is `<kind>:<name>`).
pub(super) fn typed_value_drafts(rel: &str, path: &Path, source: &str, hits: Vec<typed_values::TypedHit>) -> Vec<Draft> {
    let lines = LineIndex::new(source);
    hits.into_iter()
        .map(|hit| Draft {
            rule: ProjectRule::UntypedStructuredValue,
            layer: None,
            path: path.to_path_buf(),
            range: lines.range(hit.start, hit.end),
            message: format!("{} — {} {} has type {} (express it with a type that has field names and types)", rel, hit.what.label(), hit.name, hit.problem),
            detail: Some(hit.detail()),
            base: Severity::Error,
            explain: Explain::UntypedStructuredValue { what: hit.what.label().to_string(), name: hit.name, problem: hit.problem },
            rel: rel.to_string(),
        })
        .collect()
}

/// Turns the mismatches of DOEFF145 into draft violations (for one .pyi — the key detail is the class name).
pub(super) fn record_stub_drafts(rel: &str, path: &Path, source: &str, mismatches: Vec<record_stubs::Mismatch>) -> Vec<Draft> {
    let lines = LineIndex::new(source);
    mismatches
        .into_iter()
        .map(|m| Draft {
            rule: ProjectRule::RecordStubNotKwOnly,
            layer: None,
            path: path.to_path_buf(),
            range: lines.range(m.start, m.end),
            message: format!(
                "{} — class {} has a .hy of the same name with {} (at runtime fields are accepted only by name), but the type declaration's @dataclass lacks kw_only=True",
                rel, m.name, m.form
            ),
            detail: Some(m.name.clone()),
            base: Severity::Error,
            explain: Explain::RecordStubNotKwOnly { class: m.name, form: m.form.to_string() },
            rel: rel.to_string(),
        })
        .collect()
}

/// Turns the hits of DOEFF212 into draft violations (for one .hy — the key detail is the type name).
pub(super) fn design_evidence_drafts(rel: &str, path: &Path, source: &str, hits: Vec<design_evidence::Hit>) -> Vec<Draft> {
    let lines = LineIndex::new(source);
    let evidence_rel = design_evidence::evidence_rel(rel);
    hits.into_iter()
        .map(|hit| {
            let reason = hit.problem.describe(&hit.name, &evidence_rel);
            Draft {
                rule: ProjectRule::DesignEvidence,
                layer: None,
                path: path.to_path_buf(),
                range: lines.range(hit.start, hit.end),
                message: format!("{} — {}", rel, reason),
                detail: Some(hit.problem.key_detail(&hit.name)),
                base: Severity::Error,
                explain: Explain::DesignEvidence { subject: format!("defrecord {}", hit.name), reason },
                rel: rel.to_string(),
            }
        })
        .collect()
}

/// Turns the excess of DOEFF213 into draft violations (one per value of a kind above its ledger count — the key detail is `<kind>:<owner>:<n>`, n counting from 1 per owner and kind).
pub(super) fn type_substitute_drafts(rel: &str, path: &Path, source: &str, excess: Vec<type_substitutes::Excess>) -> Vec<Draft> {
    let lines = LineIndex::new(source);
    let mut seen: BTreeMap<String, usize> = BTreeMap::new();
    excess
        .into_iter()
        .flat_map(|e| {
            let total = e.hits.len();
            let allowed = e.allowed;
            e.hits.into_iter().map(move |hit| (hit, total, allowed))
        })
        .map(|(hit, total, allowed)| {
            let base = format!("{}{}:{}", if hit.boundary { "boundary." } else { "" }, hit.kind.word(), hit.owner);
            let n = seen.entry(base.clone()).and_modify(|n| *n += 1).or_insert(1);
            let boundary = if hit.boundary { " (in a definition that spells or reads an outside shape)" } else { "" };
            let reason = format!(
                "{} {} holds a {}{} — the file has {} of this kind and the ledger allows {}; carry the fact in a type",
                rel,
                hit.owner,
                hit.kind.word(),
                boundary,
                total,
                allowed
            );
            Draft {
                rule: ProjectRule::TypeSubstitute,
                layer: None,
                path: path.to_path_buf(),
                range: lines.range(hit.start, hit.end),
                message: reason.clone(),
                detail: Some(format!("{}:{}", base, n)),
                base: Severity::Error,
                explain: Explain::DesignEvidence { subject: format!("{} in {}", hit.kind.word(), hit.owner), reason },
                rel: rel.to_string(),
            }
        })
        .collect()
}

/// Turns the hits of DOEFF214 into draft violations (at the first line of the ledger, approvals file, or architecture.hy).
pub(super) fn ledger_guard_drafts(root: &Path, hits: Vec<ledger_guard::GuardHit>) -> Vec<Draft> {
    hits.into_iter()
        .map(|hit| {
            let path = root.join(&hit.rel);
            let source = std::fs::read_to_string(&path).unwrap_or_default();
            let lines = LineIndex::new(&source);
            let first_line_end = source.find('\n').unwrap_or(source.len());
            Draft {
                rule: ProjectRule::LedgerGrew,
                layer: None,
                range: lines.range(0, first_line_end),
                path,
                message: hit.reason.clone(),
                detail: Some(hit.detail.clone()),
                base: Severity::Error,
                explain: Explain::DesignEvidence { subject: hit.detail, reason: hit.reason },
                rel: hit.rel,
            }
        })
        .collect()
}

/// Turns hits into draft violations (for one file).
pub(super) fn retired_drafts(path: &Path, source: &str, words: Vec<retired::WordHit>, calls: Vec<retired::CallHit>) -> Vec<Draft> {
    let lines = LineIndex::new(source);
    let mut out: Vec<Draft> = words
        .into_iter()
        .map(|hit| {
            let what = match (&hit.place, &hit.name) {
                (architecture::WordPlace::Paths, _) => format!("retired spelling {} in a file name", hit.spelling),
                (_, Some(name)) => format!("definition name {} uses the retired spelling {}", name, hit.spelling),
                (_, None) => format!("retired spelling {}", hit.spelling),
            };
            Draft {
                rule: ProjectRule::RetiredWord,
                layer: None,
                path: path.to_path_buf(),
                range: lines.range(hit.start, hit.end),
                message: format!("{} — {} (group {}, instead: {})", hit.rel, what, hit.group, hit.instead),
                detail: Some(hit.detail),
                base: Severity::Error,
                explain: Explain::RetiredWord { group: hit.group, spelling: hit.spelling, instead: hit.instead, name: hit.name, place: hit.place },
                rel: hit.rel,
            }
        })
        .collect();
    out.extend(calls.into_iter().map(|hit| Draft {
        rule: ProjectRule::RetiredCall,
        layer: None,
        path: path.to_path_buf(),
        range: lines.range(hit.start, hit.end),
        message: format!("{} — retired call ({} …) (group {}, instead: {})", hit.rel, hit.call, hit.group, hit.instead),
        detail: Some(hit.call.clone()),
        base: Severity::Error,
        explain: Explain::RetiredCall { group: hit.group, call: hit.call, instead: hit.instead },
        rel: hit.rel,
    }));
    out
}
