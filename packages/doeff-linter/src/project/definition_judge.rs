//! Judges how definitions are written (DOEFF110-112), their smells and stale branches, and which files those rules read.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use doeff_indexer::hy_index;
use doeff_indexer::hy_index::{DefinitionKind, HyFileIndex};

use crate::models::Severity;
use crate::position::LineIndex;
use super::{architecture, explain, facts, facts_cache, layers, macro_reach, settings, smells, stale_outcome_branches};
use super::draft::Draft;
use super::explain::Explain;
use super::facts::{ByteSpan, Language, read_facts};
use super::layer_files::{SourceFile, classify_layer_file, hy_rel_files, in_scope, infer_layer_site, language_of, matches_place};
use super::names::{hy_mangle, module_of};
use super::paths::glob_matches;
use super::reason_comment::{ReasonComment, is_not_a_reason, line_and_previous, parse_reason_comment};
use super::rule::ProjectRule;
use super::settings::ProjectSettings;
use super::sleep_walk::is_program_sleep_file;

/// Whether any of the definition-writing rules is enabled.
pub(super) fn wants_definitions(enabled: &BTreeSet<ProjectRule>) -> bool {
    if enabled.iter().any(|rule| rule.is_smell())
        || enabled.contains(&ProjectRule::DefkCalledBare)
        || enabled.contains(&ProjectRule::EffectsDisagreeWithInference)
        || enabled.contains(&ProjectRule::StaleOutcomeBranch)
    {
        return true;
    }
    [ProjectRule::DefnForbidden, ProjectRule::DeffNeedsReason, ProjectRule::DefinitionTagsRequired, ProjectRule::TestIsDeftest, ProjectRule::ClassWithBehaviour]
        .iter()
        .any(|rule| enabled.contains(rule))
}

/// Whether it is a Hy file in the test locations (the population of DOEFF118).
fn is_test_file(rel: &str, definitions: &settings::DefinitionSettings) -> bool {
    language_of(Path::new(rel)) == Some(Language::Hy) && definitions.test_paths.iter().any(|pattern| glob_matches(pattern, rel))
}

/// Whether DOEFF126 judges the file: the population of the definition rules and test locations, plus the places of `[tool.doeff-linter.bare_calls]` (where only DOEFF126 judges).
pub(super) fn is_bare_call_file(rel: &str, definitions: &settings::DefinitionSettings) -> bool {
    is_definition_file(rel, definitions)
        || is_test_file(rel, definitions)
        || definitions.bare_call_places.as_ref().is_some_and(|places| is_program_sleep_file(rel, places))
}

/// Whether the file is only in the places of `[tool.doeff-linter.bare_calls]` (DOEFF126 judges it; the other definition-style rules do not).
pub(super) fn is_bare_call_only_file(rel: &str, definitions: &settings::DefinitionSettings) -> bool {
    !is_definition_file(rel, definitions) && !is_test_file(rel, definitions) && is_bare_call_file(rel, definitions)
}

/// Whether it is a file in the population of the definition rules (under one of the locations — if the locations are empty, all — and a Hy file not matching an excluded location or separator).
pub(super) fn is_definition_file(rel: &str, definitions: &settings::DefinitionSettings) -> bool {
    language_of(Path::new(rel)) == Some(Language::Hy)
        && (definitions.paths.is_empty() || definitions.paths.iter().any(|place| matches_place(rel, place)))
        && !definitions.exclude.iter().any(|place| matches_place(rel, place))
        && !rel.split('/').any(|part| definitions.exclude_parts.contains(part))
}

/// The definition-writing rules (only those of ProjectRule::exemptible_by_layer) that the layer declaration's (the nearest architecture.hy above the file) `:exempt` removed by naming this file's module,
/// and, only when DOEFF110 is removed, the "names reachable from any
/// defmacro of the package" (macro_reach). Decided at the same one point as Python's per-statement rules (crate::population). If the declaration cannot be read, nothing is
/// removed — it does not silently go green (an unreadable declaration is named by DOEFF032 of the Python files of the same package).
struct LayerExemption {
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

/// The kinds of reason for allowing a plain function that architecture.hy declared (empty if none).
pub(super) fn plain_callable_reasons(settings: &ProjectSettings) -> &[architecture::ReasonKind] {
    settings.architecture.as_ref().map(|a| a.plain_callable_reasons.as_slice()).unwrap_or(&[])
}

/// Derives the repo root from the file's path and its path from the root (to see whether a base module is in the repo).
pub(super) fn repo_root_of(file: &SourceFile) -> Option<PathBuf> {
    let depth = file.rel.split('/').count();
    file.path.ancestors().nth(depth).map(Path::to_path_buf)
}

/// Allowed bases recognized by name, such as exceptions, Enum and Protocol (looked at by the end of the name, so children of exceptions defined inside the repo are included).
fn is_allowed_base_name(base: &str) -> bool {
    let last = base.rsplit('.').next().unwrap_or(base);
    ["Error", "Exception", "Warning", "Enum", "Flag", "Protocol", "NamedTuple", "TypedDict"].iter().any(|suffix| last.ends_with(suffix))
}

/// Whether a base is a class outside the repo (an outside library or a built-in). If the first segment of the bound module is in the repo root, it is inside the repo.
fn is_external_base(base: &str, bindings: &BTreeMap<String, String>, local: &BTreeSet<&str>, root: Option<&Path>) -> bool {
    let head = base.split('.').next().unwrap_or(base);
    if local.contains(base) {
        return false;
    }
    let module = match bindings.get(base).or_else(|| bindings.get(head)) {
        Some(module) => module.clone(),
        // A bare name with no binding is a built-in (Exception, object ...).
        None if !base.contains('.') => return true,
        None => base.to_string(),
    };
    let top = module.split('.').next().unwrap_or(&module);
    match root {
        Some(root) => !(root.join(top).is_dir() || root.join(format!("{}.hy", top)).is_file() || root.join(format!("{}.py", top)).is_file()),
        None => true,
    }
}

/// The verdict for one class under DOEFF119 (a closed set).
#[derive(Debug, Clone, PartialEq)]
pub(super) enum ClassJudgement {
    /// A class that inherits an exception, Enum, Protocol or a base from an outside library, or one with only fields and no method that has processing — emits nothing.
    Allowed,
    /// A classification decided deterministically (outside world / state / fields only).
    Found(explain::ClassShapeFacts, explain::ClassVerdict),
    /// There is a method with processing, but neither evidence nor rewriting is visible — ask Jev (DOEFF204) whether it is a value class or a gateway.
    AskJev,
}

/// DOEFF119: classify a defclass by the evidence in its contents — raw side effects (strong evidence, direct or via a call) in a method or a field's initial value mean outside world,
/// a method that rewrites a self field outside __init__ and the like means state, and if there is no method with processing it is fields only. It is not judged by name.
pub(super) fn judge_class(
    class: &facts::ClassFact,
    bindings: &BTreeMap<String, String>,
    local: &BTreeSet<&str>,
    root: Option<&Path>,
    hy: Option<&HyFileIndex>,
) -> ClassJudgement {
    let bases: Vec<String> = class.bases.iter().filter(|b| b.as_str() != "object").cloned().collect();
    if bases.iter().any(|b| is_allowed_base_name(b) || is_external_base(b, bindings, local, root)) {
        return ClassJudgement::Allowed;
    }
    let dataclass = class.decorators.iter().any(|d| d == "dataclass" || d.ends_with(".dataclass"));
    let shape = explain::ClassShapeFacts { bases, dataclass };
    // Evidence of raw side effects — the class definition itself (including the expressions of field initial values) and the definitions inside the class (methods, fields).
    let own = |d: &&doeff_indexer::hy_index::Definition| {
        (d.container.is_none() && hy_mangle(&d.name) == class.name.name && d.kind == DefinitionKind::Defclass)
            || d.container.as_deref().is_some_and(|c| hy_mangle(c) == class.name.name)
    };
    let mut evidence: Vec<String> = Vec::new();
    for definition in hy.map(|f| f.definitions.iter().filter(own).collect::<Vec<_>>()).unwrap_or_default() {
        let strong = definition
            .raw
            .direct
            .iter()
            .chain(definition.raw.via.iter().map(|v| &v.evidence))
            .filter(|e| e.strength == doeff_indexer::hy_index::RawStrength::Strong);
        for found in strong {
            let text = format!("{}: {}", definition.name, found.name);
            if !evidence.contains(&text) {
                evidence.push(text);
            }
        }
    }
    if !evidence.is_empty() {
        evidence.truncate(4);
        return ClassJudgement::Found(shape, explain::ClassVerdict::ExternalWorld { evidence });
    }
    let dunder = |name: &str| name.starts_with("__") && name.ends_with("__");
    // Placing fields at construction time (__init__, __post_init__, __new__) does not count as rewriting.
    let mutations: Vec<String> = class
        .methods
        .iter()
        .filter(|m| !matches!(m.name.as_str(), "__init__" | "__post_init__" | "__new__"))
        .flat_map(|m| m.mutates.iter().map(move |field| format!("{}: self.{}", m.name, field)))
        .collect();
    if !mutations.is_empty() {
        return ClassJudgement::Found(shape, explain::ClassVerdict::Stateful { mutations });
    }
    match class.methods.iter().any(|m| m.has_body && !dunder(&m.name)) {
        false => ClassJudgement::Found(shape, explain::ClassVerdict::DataOnly),
        true => ClassJudgement::AskJev,
    }
}

/// Collects, from the repo's Hy files, the failure-type declarations for DOEFF122 (only when the rule is enabled — otherwise empty). Reads only files
/// that contain the spelling `:failure` / `:absent`, and resolves the declared types to names including the module using the file's imports and module. Unreadable files are skipped.
pub(super) fn failure_types_for(root: &Path, enabled: &BTreeSet<ProjectRule>, reading: &layers::TagReading) -> smells::FailureTypes {
    let mut all = smells::FailureTypes::default();
    // Failure types are consulted by DOEFF122 and per-effect declarations by DOEFF175 — if both are disabled, declarations are not collected.
    if !enabled.contains(&ProjectRule::FailureRethrow) && !enabled.contains(&ProjectRule::StaleOutcomeBranch) {
        return all;
    }
    // A file's failure types are decided by the file's contents and the tag-reading setting — the fingerprint of the reading is included in the mark, remembered per file, and
    // only changed files are re-read (#1033). It is a union of sets, so the order of combining does not change the answer.
    let files = hy_rel_files(root);
    let found: Vec<smells::FailureTypes> =
        facts_cache::per_file_keyed(root, smells::FAILURE_TYPES_KIND, &smells::failure_types_key(reading), &files, |rel, path| smells::failure_types_of_file(rel, path, reading));
    for one in found {
        all.extend(one);
    }
    all
}

/// DOEFF175: judge stale branches on an effect whose declaration was switched (a branch that separates, as values, a type the effect declared as absent or failure, on a variable bound to its answer).
/// The target is all the Hy files of the definition-rule population (definition locations and test locations) — test callers also go stale when an effect is switched. The severity is error (critical).
pub(super) fn judge_stale_branches(
    file: &SourceFile,
    source: &str,
    definitions: &settings::DefinitionSettings,
    enabled: &BTreeSet<ProjectRule>,
    failure: &dyn smells::FailureLookup,
) -> Vec<Draft> {
    if !enabled.contains(&ProjectRule::StaleOutcomeBranch) || !(is_definition_file(&file.rel, definitions) || is_test_file(&file.rel, definitions)) {
        return Vec::new();
    }
    let lines = LineIndex::new(source);
    let module = module_of(&file.rel);
    let facts = read_facts(Language::Hy, source, &module, &definitions.tags);
    stale_outcome_branches::stale_branches_in(source, smells::Scope { module: &module, bindings: &facts.bindings }, failure)
        .into_iter()
        .map(|branch| Draft {
            rule: ProjectRule::StaleOutcomeBranch,
            layer: None,
            rel: file.rel.clone(),
            path: file.path.clone(),
            range: lines.range(branch.span.start, branch.span.end),
            message: format!(
                "{} {} — {} declared {} as {}. <- does not bind {} to {}, so this branch ({}) is never taken — use maybe / on-raise / :absent",
                file.rel,
                branch.definition,
                branch.effect,
                branch.ty,
                branch.declared_word(),
                branch.subject,
                branch.ty,
                branch.form.word()
            ),
            detail: Some(branch.detail()),
            base: Severity::Error,
            explain: Explain::StaleBranch { branch },
        })
        .collect()
}

/// DOEFF121-125: judge smells in business Hy files (the default severity is warning — raised from info because Absent / Raise entered the mainline (ADR-DOE-HY-007 R9).
/// It can be lowered to info with the settings' rules.<ID>.severity. A warning listed in the registry becomes info).
pub(super) fn judge_smells(
    file: &SourceFile,
    source: &str,
    settings: &ProjectSettings,
    definitions: &settings::DefinitionSettings,
    enabled: &BTreeSet<ProjectRule>,
    failure: &dyn smells::FailureLookup,
) -> Vec<Draft> {
    if !is_definition_file(&file.rel, definitions) || !enabled.iter().any(|rule| rule.is_smell()) {
        return Vec::new();
    }
    // DOEFF121 applies only to files of judgment layers (smells.shape_check_layers) — the layer is inferred from the path location or, for a layer-first dir, from the tag.
    let shape_checks = enabled.contains(&ProjectRule::ShapeCheckInJudgment)
        && match (&settings.smells, &settings.layers) {
            (Some(smell), Some(layers)) => classify_layer_file(&file.rel, layers)
                .or_else(|| infer_layer_site(&file.rel, source, layers))
                .is_some_and(|(site, _)| smell.shape_check_layers.contains(&site.layer)),
            _ => false,
        };
    let lines = LineIndex::new(source);
    let module = module_of(&file.rel);
    let facts = read_facts(Language::Hy, source, &module, &definitions.tags);
    smells::smells_in(source, smells::Scope { module: &module, bindings: &facts.bindings }, failure, shape_checks)
        .into_iter()
        .filter_map(|smell| {
            let rule = match smell.kind {
                smells::SmellKind::ShapeCheck { .. } => ProjectRule::ShapeCheckInJudgment,
                smells::SmellKind::FailureRethrow { .. } => ProjectRule::FailureRethrow,
                smells::SmellKind::BindThenReturn { .. } => ProjectRule::BindThenReturn,
                smells::SmellKind::FieldsJoined { .. } => ProjectRule::FieldsJoinedIntoText,
                smells::SmellKind::RebuiltAccumulator { .. } => ProjectRule::RebuiltAccumulator,
            };
            if !enabled.contains(&rule) {
                return None;
            }
            let message = match &smell.kind {
                smells::SmellKind::ShapeCheck { field, .. } => format!("{}: {} checks the shape of field \"{}\" with isinstance", file.rel, smell.definition, field),
                smells::SmellKind::FailureRethrow { failure_type, subject } => {
                    format!("{}: {} returns failure {} ({}) again", file.rel, smell.definition, failure_type, subject)
                }
                smells::SmellKind::BindThenReturn { name } => format!("{}: {} binds {} and returns it right away", file.rel, smell.definition, name),
                smells::SmellKind::FieldsJoined { value, fields } => {
                    format!("{}: {} joins into a string the fields of {}: {}", file.rel, smell.definition, value, fields.join("・"))
                }
                smells::SmellKind::RebuiltAccumulator { name } => format!("{}: {} rebuilds {} inside a loop", file.rel, smell.definition, name),
            };
            Some(Draft {
                rule,
                layer: None,
                rel: file.rel.clone(),
                path: file.path.clone(),
                range: lines.range(smell.span.start, smell.span.end),
                message,
                detail: Some(smell.detail()),
                base: Severity::Warning,
                explain: Explain::Smell { smell },
            })
        })
        .collect()
}

/// DOEFF110-112: judge how a file's definitions are written (the ban on defn, the reason comment of deff, required tags on definitions).
pub(super) fn judge_definitions(
    file: &SourceFile,
    source: &str,
    definitions: &settings::DefinitionSettings,
    enabled: &BTreeSet<ProjectRule>,
    reasons: &[architecture::ReasonKind],
    hy: Option<&HyFileIndex>,
) -> Vec<Draft> {
    let facts = read_facts(Language::Hy, source, &module_of(&file.rel), &definitions.tags);
    let lines = LineIndex::new(source);
    let reading = &definitions.tags;
    let module_keys: BTreeSet<String> = match (&facts.module_tags, reading.module_default) {
        (Some(tags), true) => tags.keys.clone(),
        _ => BTreeSet::new(),
    };
    let draft = |rule: ProjectRule, span: ByteSpan, message: String, detail: String, explain: Explain| Draft {
        rule,
        layer: None,
        rel: file.rel.clone(),
        path: file.path.clone(),
        range: lines.range(span.start, span.end),
        message,
        detail: Some(detail),
        base: Severity::Error,
        explain,
    };
    let mut drafts = Vec::new();
    let (in_scope, in_tests) = (is_definition_file(&file.rel, definitions), is_test_file(&file.rel, definitions));
    if in_scope && enabled.contains(&ProjectRule::ClassWithBehaviour) {
        let root = repo_root_of(file);
        let local: BTreeSet<&str> = facts.classes.iter().map(|c| c.name.name.as_str()).collect();
        for class in facts.classes.iter().filter(|c| !c.compile_time) {
            let (shape, verdict) = match judge_class(class, &facts.bindings, &local, root.as_deref(), hy) {
                ClassJudgement::Found(shape, verdict) => (shape, verdict),
                ClassJudgement::Allowed | ClassJudgement::AskJev => continue,
            };
            let name = class.name.name.clone();
            let (message, base) = match &verdict {
                explain::ClassVerdict::ExternalWorld { evidence } => {
                    (format!("{}: defclass {} touches the outside world ({}) — make it a foundation handler", file.rel, name, evidence.join("・")), Severity::Error)
                }
                explain::ClassVerdict::Stateful { mutations } => {
                    (format!("{}: defclass {} holds mutable state ({}) — put state in a handler's (session var …)", file.rel, name, mutations.join("・")), Severity::Warning)
                }
                explain::ClassVerdict::DataOnly => (format!("{}: defclass {} is fields only — it can be a defrecord", file.rel, name), Severity::Info),
            };
            let mut found = draft(ProjectRule::ClassWithBehaviour, class.name.span, message, name.clone(), Explain::ClassShape { name, shape, verdict });
            found.base = base;
            drafts.push(found);
        }
    }
    for definition in &facts.definitions {
        let name = definition.name.name.clone();
        let head = definition.head.as_str();
        if in_tests
            && enabled.contains(&ProjectRule::TestIsDeftest)
            && matches!(head, "defn" | "defn/a" | "deff" | "defk" | "fn")
            && name.starts_with("test_")
        {
            drafts.push(draft(
                ProjectRule::TestIsDeftest,
                definition.name.span,
                format!("{}: {} is a test written with {} — write it with deftest", file.rel, name, head),
                name.clone(),
                Explain::TestNotDeftest { name: name.clone(), head: head.to_string() },
            ));
        }
        if !in_scope || head == "fn" {
            continue;
        }
        let (line, previous) = line_and_previous(source, definition.start);
        let same_line = parse_reason_comment(&line, &definitions.deff_reason_marker);
        // The previous line is read only when it is a comment-only line (so the end-of-line comment of the previous definition is not mistaken).
        let comment = same_line.clone().or_else(|| {
            previous.trim_start().starts_with(';').then(|| parse_reason_comment(&previous, &definitions.deff_reason_marker)).flatten()
        });
        let declared_kind = same_line
            .as_ref()
            .and_then(|c| c.kind.clone())
            .and_then(|kind| reasons.iter().find(|r| r.name == kind).cloned());
        if enabled.contains(&ProjectRule::DefnForbidden) && matches!(head, "defn" | "defn/a") && !definition.compile_time {
            drafts.push(draft(
                ProjectRule::DefnForbidden,
                definition.name.span,
                format!("{}: {} is written with {} — write it with defk", file.rel, name, head),
                name.clone(),
                Explain::DefnForbidden { name: name.clone(), head: head.to_string(), declared_kind: declared_kind.clone() },
            ));
        }
        if enabled.contains(&ProjectRule::DeffNeedsReason) && head == "deff" {
            // What is judged deterministically is only "no comment, empty reason, same as above and its variants". Whether to accept the reason is decided by Jev (DOEFF203).
            let problem = match &comment {
                None => Some(explain::DeffReasonProblem::Missing),
                Some(ReasonComment { detail, .. }) if is_not_a_reason(detail) => Some(explain::DeffReasonProblem::NoDetail { detail: detail.clone() }),
                Some(_) => None,
            };
            if let Some(problem) = problem {
                let found = draft(
                    ProjectRule::DeffNeedsReason,
                    definition.name.span,
                    format!("{}: reason comment of deff {} — {}", file.rel, name, problem.short()),
                    name.clone(),
                    Explain::DeffWithoutReason {
                        name: name.clone(),
                        marker: definitions.deff_reason_marker.clone(),
                        problem,
                        kinds: reasons.to_vec(),
                    },
                );
                drafts.push(found);
            }
        }
        if enabled.contains(&ProjectRule::DefinitionTagsRequired) && reading.require_on.contains(head) {
            let own: BTreeSet<String> = definition.tags.as_ref().map(|t| t.keys.clone()).unwrap_or_default();
            let missing: Vec<String> = reading.required.iter().filter(|key| !own.contains(*key) && !module_keys.contains(*key)).cloned().collect();
            if !missing.is_empty() {
                drafts.push(draft(
                    ProjectRule::DefinitionTagsRequired,
                    definition.name.span,
                    format!("{}: {} ({}) lacks {} in :tags", file.rel, name, head, missing.join("・")),
                    name.clone(),
                    Explain::DefinitionTagsMissing {
                        name: name.clone(),
                        head: head.to_string(),
                        missing,
                        has_tags: definition.tags.is_some(),
                        module_default: reading.module_default,
                    },
                ));
            }
        }
    }
    drafts
}
