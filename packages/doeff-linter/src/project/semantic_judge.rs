//! The semantic rules (DOEFF201 to 205), asked of Jev for the definitions of the layers.

use std::collections::{BTreeSet, HashMap};
use std::path::Path;

use doeff_indexer::hy_index::{self, DefinitionKind, HyFileIndex};

use crate::position::{LineIndex, Position, Range};
use super::architecture;
use super::definition_judge::{ClassJudgement, is_not_a_reason, judge_class, line_and_previous, repo_root_of};
use super::draft::Draft;
use super::explain::{Explain, Placement};
use super::facts::{Language, read_facts};
use super::layer_files::LayerFile;
use super::layers::{self, LayerId, LayerSettings};
use super::names::{hy_mangle, module_of};
use super::reason_comment::{ReasonComment, parse_reason_comment};
use super::rule::ProjectRule;
use super::semantic;
use super::source_files::SourceFile;

/// The kind of definition to which a semantic question is applied (types, functions and handlers — value bindings, tests and macros are not asked).
fn semantic_kind(kind: DefinitionKind) -> bool {
    matches!(
        kind,
        DefinitionKind::Defn
            | DefinitionKind::DefnAsync
            | DefinitionKind::Defk
            | DefinitionKind::Deff
            | DefinitionKind::Defp
            | DefinitionKind::Defpp
            | DefinitionKind::Defhandler
            | DefinitionKind::Defeffect
            | DefinitionKind::Defclass
            | DefinitionKind::Defrecord
            | DefinitionKind::Defenum
    )
}

/// A list for making the spelling of a calibration example's kind 'static (the same kinds as semantic_kind).
const SEMANTIC_KIND_NAMES: &[&str] = &["defn", "defn/a", "defk", "deff", "defp", "defpp", "defhandler", "defeffect", "defclass", "defrecord", "defenum"];

/// Input of DOEFF203 and 204 — business Hy files; architecture.hy's acceptable reasons and unacceptable types (name, description, how to fix); the comment marker;
/// how to read the definition rules' tags (for reading the class shape); and the hy-index files (for choosing the classes to ask about with the same evidence as DOEFF119).
pub(super) struct PlainCallableInput<'a> {
    pub(super) files: Vec<(SourceFile, Option<String>)>,
    pub(super) accepted: Vec<architecture::ReasonKind>,
    pub(super) rejected: Vec<architecture::ReasonKind>,
    pub(super) marker: String,
    pub(super) tags: Option<layers::TagReading>,
    pub(super) indexes: &'a HashMap<String, HyFileIndex>,
}

/// Correspondence between rules and questions.
fn semantic_rule(question: semantic::SemanticQuestion) -> ProjectRule {
    match question {
        semantic::SemanticQuestion::BusinessDecision => ProjectRule::SemanticBusinessDecision,
        semantic::SemanticQuestion::TransportKnowledge => ProjectRule::SemanticTransportKnowledge,
        semantic::SemanticQuestion::PlainCallable => ProjectRule::SemanticPlainCallable,
        semantic::SemanticQuestion::ClassRole => ProjectRule::SemanticClassRole,
        semantic::SemanticQuestion::MixedConcerns => ProjectRule::SemanticMixedConcerns,
    }
}

/// One definition that has a Jev answer — material for comparison with human judgment (including definitions that did not reach the threshold and so were not violations).
pub(super) struct SemanticProbe {
    pub(super) rule: ProjectRule,
    /// The layer used to look up the key's law (only for the rules that ask about layers, DOEFF201 and 202).
    pub(super) layer: Option<LayerId>,
    pub(super) rel: String,
    /// Key detail (the mangled definition name).
    pub(super) detail: String,
    pub(super) probability: f64,
    /// Whether it is a violation at the current threshold.
    pub(super) flagged: bool,
}

/// DOEFF201 and 202: turns the top-level definitions of the configured layers' Hy into Jev questions, and reads the cache (default) or fires (--semantic). A definition with no answer counts as unjudged.
pub(super) fn judge_semantic(
    root: &Path,
    settings: &semantic::SemanticSettings,
    layers: &LayerSettings,
    enabled: &BTreeSet<ProjectRule>,
    files: &[(LayerFile, Option<String>)],
    mode: &semantic::SemanticMode,
    plain: &PlainCallableInput<'_>,
) -> (Vec<Draft>, semantic::SemanticSummary, Vec<String>, Vec<SemanticProbe>) {
    let target = semantic::target_for_repo(settings.proxy.as_ref());
    let model = target.model.clone();
    let wire = format!("{:?}({})", target.wire, target.source).to_lowercase();
    let mut errors = Vec::new();
    let gateway: Option<semantic::HttpGateway> = match mode {
        semantic::SemanticMode::CacheOnly => None,
        // A question only if remembered is fired only at the proxy (for a non-proxy destination only the cache is used — the real Jev is not called). Without a token, silently only the cache.
        semantic::SemanticMode::Peek => match (target.proxy, settings.proxy.as_ref()) {
            (true, Some(proxy)) => semantic::HttpGateway::new(target, proxy.peek_timeout).ok(),
            _ => None,
        },
        _ => match semantic::HttpGateway::new(target, settings.timeout) {
            Ok(gateway) => Some(gateway),
            Err(reason) => {
                errors.push(format!("semantic rules: {}", reason));
                None
            }
        },
    };
    let mut items = Vec::new();
    // The per-file Hy index is shared by the question sections below (layer questions, DOEFF203, DOEFF205) — re-indexing the same file per section cost, in a single-file run,
    // about 0.02 seconds each, 3 times, for a 34KB file. Every section reads the same file with the same contents (stdin contents for a single-file run,
    // disk for a whole run), so the answer does not change.
    let mut indexed: HashMap<String, HyFileIndex> = HashMap::new();
    let mut roles_of: HashMap<String, Vec<String>> = HashMap::new();
    for (file, source) in files {
        if file.file.language != Language::Hy {
            continue;
        }
        let questions: Vec<semantic::SemanticQuestion> = semantic::SemanticQuestion::ALL
            .into_iter()
            .filter(|q| enabled.contains(&semantic_rule(*q)) && settings.questions.get(q).is_some_and(|s| s.layers.contains(&file.site.layer)))
            .collect();
        if questions.is_empty() {
            continue;
        }
        let text = match source {
            Some(text) => text.clone(),
            None => match std::fs::read_to_string(&file.file.path) {
                Ok(text) => text,
                Err(error) => {
                    errors.push(format!("{}: could not read: {}", file.file.rel, error));
                    continue;
                }
            },
        };
        let facts = crate::timing::timed("semantic.read-facts", || read_facts(Language::Hy, &text, &file.module, &layers.tags));
        let mut roles: Vec<String> = Vec::new();
        for tags in facts.tag_sets() {
            if let Some(role) = tags.role.clone().filter(|r| !r.is_empty() && !roles.contains(r)) {
                roles.push(role);
            }
        }
        roles_of.insert(file.file.rel.clone(), roles);
        let index = &*indexed.entry(file.file.rel.clone()).or_insert_with(|| crate::timing::timed("semantic.index", || hy_index::index_source(root, &file.file.path, &text)));
        let spec = &layers.layers[file.site.layer.0];
        for definition in index.definitions.iter().filter(|d| d.container.is_none() && semantic_kind(d.kind)) {
            let start = crate::position::offset_of(&text, definition.full_range.start);
            let end = crate::position::offset_of(&text, definition.full_range.end);
            let body = text.get(start..end).unwrap_or("");
            for question in &questions {
                items.push(semantic::item(
                    settings,
                    &model,
                    *question,
                    &file.file.rel,
                    &file.file.path,
                    &definition.name,
                    definition.kind.as_str(),
                    definition.range,
                    body,
                    file.site.layer,
                    &spec.name,
                    &spec.description,
                ));
            }
        }
    }
    // DOEFF203: for each deff that declared a kind, have Jev choose a reason from the list of kinds + none.
    let pairs = |reasons: &[architecture::ReasonKind]| reasons.iter().map(|r| (r.name.clone(), r.description.clone())).collect::<Vec<_>>();
    let (accepted, rejected) = (pairs(&plain.accepted), pairs(&plain.rejected));
    if settings.plain_callable.is_some() && enabled.contains(&ProjectRule::SemanticPlainCallable) && !plain.accepted.is_empty() {
        for (file, source) in &plain.files {
            let text = match source {
                Some(text) => text.clone(),
                None => match std::fs::read_to_string(&file.path) {
                    Ok(text) => text,
                    Err(error) => {
                        errors.push(format!("{}: could not read: {}", file.rel, error));
                        continue;
                    }
                },
            };
            let index = &*indexed.entry(file.rel.clone()).or_insert_with(|| crate::timing::timed("semantic.index", || hy_index::index_source(root, &file.path, &text)));
            for definition in index.definitions.iter().filter(|d| d.container.is_none() && d.kind == DefinitionKind::Deff) {
                let start = crate::position::offset_of(&text, definition.full_range.start);
                let (line, previous) = line_and_previous(&text, start);
                let comment = parse_reason_comment(&line, &plain.marker).or_else(|| {
                    previous.trim_start().starts_with(';').then(|| parse_reason_comment(&previous, &plain.marker)).flatten()
                });
                // Ask only about a deff that has a reason comment that is neither empty nor "same as above" (anything else is emitted deterministically by DOEFF111).
                let Some(ReasonComment { kind: stated_kind, detail }) = comment else { continue };
                if is_not_a_reason(&detail) {
                    continue;
                }
                let end = crate::position::offset_of(&text, definition.full_range.end);
                items.push(semantic::plain_callable_item(
                    settings,
                    &model,
                    &accepted,
                    &rejected,
                    &file.rel,
                    &file.path,
                    &definition.name,
                    definition.kind.as_str(),
                    definition.range,
                    text.get(start..end).unwrap_or(""),
                    stated_kind.as_deref(),
                    &detail,
                ));
            }
        }
    }
    // DOEFF204: only classes for which DOEFF119 emits nothing and that have a method with processing, have Jev choose from value / external-world / stateful / other.
    if settings.class_role.is_some() && enabled.contains(&ProjectRule::SemanticClassRole) {
        if let Some(reading) = &plain.tags {
            for (file, source) in &plain.files {
                let text = match source {
                    Some(text) => text.clone(),
                    None => match std::fs::read_to_string(&file.path) {
                        Ok(text) => text,
                        Err(error) => {
                            errors.push(format!("{}: could not read: {}", file.rel, error));
                            continue;
                        }
                    },
                };
                let facts = crate::timing::timed("semantic.read-facts", || read_facts(Language::Hy, &text, &module_of(&file.rel), reading));
                if facts.classes.is_empty() {
                    continue;
                }
                let class_root = repo_root_of(file);
                let local: BTreeSet<&str> = facts.classes.iter().map(|c| c.name.name.as_str()).collect();
                let lines = LineIndex::new(&text);
                for class in facts.classes.iter().filter(|c| !c.compile_time) {
                    if judge_class(class, &facts.bindings, &local, class_root.as_deref(), plain.indexes.get(&file.rel)) != ClassJudgement::AskJev {
                        continue;
                    }
                    items.push(semantic::class_item(
                        settings,
                        &model,
                        &file.rel,
                        &file.path,
                        &class.name.name,
                        lines.range(class.name.span.start, class.name.span.end),
                        text.get(class.span.start..class.span.end).unwrap_or(""),
                        &class.fields,
                    ));
                }
            }
        }
    }
    // DOEFF205: ask whether a definition whose role is judgment / program (the definition's :tags or the module-head tags) mixes shape checking and judgment.
    // The population is the definitions files minus paths matching the layer declaration's exclude (`tests`, `conftest.py`, etc.) — excluded the same way as DOEFF201 and 202 (collected from the layer
    // files). Otherwise even the definitions in test locations would be asked of Jev and mix into the hits for business judgment.
    if let (Some(mixed), Some(reading)) = (&settings.mixed_concerns, &plain.tags) {
        if enabled.contains(&ProjectRule::SemanticMixedConcerns) {
            let spec = &layers.layers[mixed.layer.0];
            for (file, source) in plain.files.iter().filter(|(file, _)| !file.rel.split('/').any(|part| layers.exclude.contains(part))) {
                let text = match source {
                    Some(text) => text.clone(),
                    None => match std::fs::read_to_string(&file.path) {
                        Ok(text) => text,
                        Err(error) => {
                            errors.push(format!("{}: could not read: {}", file.rel, error));
                            continue;
                        }
                    },
                };
                let module_role = crate::timing::timed("semantic.read-facts", || read_facts(Language::Hy, &text, &module_of(&file.rel), reading)).module_tags.and_then(|t| t.role);
                let index = &*indexed.entry(file.rel.clone()).or_insert_with(|| crate::timing::timed("semantic.index", || hy_index::index_source(root, &file.path, &text)));
                for definition in index.definitions.iter().filter(|d| d.container.is_none() && is_judgment_kind(d.kind)) {
                    let role = definition.tags.as_ref().and_then(|t| t.get("role").cloned()).or_else(|| module_role.clone());
                    if !role.is_some_and(|r| mixed.roles.contains(&r)) {
                        continue;
                    }
                    let start = crate::position::offset_of(&text, definition.full_range.start);
                    let end = crate::position::offset_of(&text, definition.full_range.end);
                    items.push(semantic::mixed_item(
                        settings,
                        &model,
                        &file.rel,
                        &file.path,
                        &definition.name,
                        definition.kind.as_str(),
                        definition.range,
                        text.get(start..end).unwrap_or(""),
                        mixed.layer,
                        &spec.name,
                        &spec.description,
                    ));
                }
            }
        }
    }
    // Build the calibration watch's examples (the bundled positive and counter examples) with the description of the first layer to which that question applies.
    let calibration: Vec<(semantic::SemanticItem, bool)> = semantic::calibration_examples()
        .into_iter()
        .filter_map(|example| {
            let rule = ProjectRule::parse(&example.rule)?;
            // Calibration covers only the questions of enabled rules (a run with only DOEFF203 does not fire the DOEFF201 and 202 examples).
            if !enabled.contains(&rule) {
                return None;
            }
            let range = Range { start: Position { line: 0, character: 0 }, end: Position { line: 0, character: 0 } };
            let question = match rule {
                ProjectRule::SemanticBusinessDecision => semantic::SemanticQuestion::BusinessDecision,
                ProjectRule::SemanticTransportKnowledge => semantic::SemanticQuestion::TransportKnowledge,
                ProjectRule::SemanticMixedConcerns => {
                    let mixed = settings.mixed_concerns.as_ref()?;
                    let spec = &layers.layers[mixed.layer.0];
                    let kind: &'static str = SEMANTIC_KIND_NAMES.iter().find(|k| **k == example.kind).copied().unwrap_or("defk");
                    let item = semantic::mixed_item(
                        settings,
                        &model,
                        &example.path,
                        Path::new(&example.path),
                        &example.name,
                        kind,
                        range,
                        &example.source,
                        mixed.layer,
                        &spec.name,
                        &spec.description,
                    );
                    return Some((item, example.expect));
                }
                ProjectRule::SemanticClassRole => {
                    settings.class_role?;
                    let item = semantic::class_item(settings, &model, &example.path, Path::new(&example.path), &example.name, range, &example.source, &example.fields);
                    return Some((item, example.expect));
                }
                _ => return None,
            };
            let layer = *settings.questions.get(&question)?.layers.iter().next()?;
            let spec = &layers.layers[layer.0];
            let kind: &'static str = SEMANTIC_KIND_NAMES.iter().find(|k| **k == example.kind).copied().unwrap_or("defn");
            let item = semantic::item(settings, &model, question, &example.path, Path::new(&example.path), &example.name, kind, range, &example.source, layer, &spec.name, &spec.description);
            Some((item, example.expect))
        })
        .collect();
    let outcome = crate::timing::timed("semantic.evaluate", || semantic::evaluate(root, settings, items, mode, gateway.as_ref().map(|g| g as &dyn semantic::Gateway), &calibration));
    errors.extend(outcome.errors);
    let mut summary = outcome.summary;
    summary.model = model;
    summary.wire = wire;
    let draft_of = |item: &semantic::SemanticItem, answer: &semantic::Answer| -> Option<Draft> {
            let probability = answer.probability;
            if item.question == semantic::SemanticQuestion::MixedConcerns {
                let chosen = answer.choice.clone().unwrap_or_else(|| "neither".to_string());
                let base = settings.mixed_concerns_severity(&chosen, probability)?;
                let layer = settings.mixed_concerns.as_ref().map(|m| layers.layers[m.layer.0].name.clone()).unwrap_or_default();
                return Some(Draft {
                    rule: ProjectRule::SemanticMixedConcerns,
                    layer: None,
                    rel: item.rel.clone(),
                    path: item.path.clone(),
                    range: item.range,
                    message: format!("{}: {} is judged by Jev to mix shape checking and judgment (p={:.2})", item.rel, item.name, probability),
                    detail: Some(hy_mangle(&item.name)),
                    base,
                    explain: Explain::MixedConcerns { name: item.name.clone(), kind: item.kind, probability, layer },
                });
            }
            if item.question == semantic::SemanticQuestion::ClassRole {
                let chosen = answer.choice.clone().unwrap_or_else(|| "other".to_string());
                let base = settings.class_role_severity(&chosen, probability)?;
                let fields: Vec<String> = item
                    .state
                    .pointer("/definition/fields")
                    .and_then(|v| v.as_array())
                    .map(|a| a.iter().filter_map(|f| f.as_str().map(str::to_string)).collect())
                    .unwrap_or_default();
                return Some(Draft {
                    rule: ProjectRule::SemanticClassRole,
                    layer: None,
                    rel: item.rel.clone(),
                    path: item.path.clone(),
                    range: item.range,
                    message: format!("{}: defclass {} is judged by Jev to be {} (p={:.2})", item.rel, item.name, chosen, probability),
                    detail: Some(hy_mangle(&item.name)),
                    base,
                    explain: Explain::ClassRoleDoubt { name: item.name.clone(), chosen, probability, fields },
                });
            }
            if item.question == semantic::SemanticQuestion::PlainCallable {
                let chosen = answer.choice.clone().unwrap_or_else(|| "none".to_string());
                let accepted_kind = plain.accepted.iter().find(|r| r.name == chosen);
                let rejected_kind = plain.rejected.iter().find(|r| r.name == chosen);
                let probabilities = answer.probabilities.clone().unwrap_or_default();
                let rejected_total: f64 = probabilities
                    .iter()
                    .filter(|(name, _)| !plain.accepted.iter().any(|r| &r.name == *name))
                    .map(|(_, p)| *p)
                    .sum();
                let base = settings.plain_callable_severity(accepted_kind.is_some(), probability, rejected_total)?;
                let stated = item.state.pointer("/stated_reason/text").and_then(|v| v.as_str()).unwrap_or("").to_string();
                let verdict = if accepted_kind.is_some() { "close to an accepted reason but doubtful" } else { "not accepted" };
                return Some(Draft {
                    rule: ProjectRule::SemanticPlainCallable,
                    layer: None,
                    rel: item.rel.clone(),
                    path: item.path.clone(),
                    range: item.range,
                    message: format!("{}: the reason of deff {} is {} (Jev's choice = {} p={:.2})", item.rel, item.name, verdict, chosen, probability),
                    detail: Some(hy_mangle(&item.name)),
                    base,
                    explain: Explain::PlainCallableDoubt {
                        definition: item.name.clone(),
                        kind: item.kind,
                        stated,
                        chosen_accepted: accepted_kind.is_some(),
                        chosen_description: accepted_kind.or(rejected_kind).map(|r| r.description.clone()),
                        fix: rejected_kind.and_then(|r| r.fix.clone()),
                        chosen,
                        chosen_probability: probability,
                        rejected_total,
                    },
                });
            }
            let base = settings.severity(item.question, probability)?;
            let spec = &layers.layers[item.layer.0];
            let placement = Placement { layer: item.layer, dir: String::new(), service: None, roles: Vec::new(), by_tags: false };
            let file_layer = files.iter().find(|(f, _)| f.file.rel == item.rel).map(|(f, _)| f.site.clone());
            let placement = match file_layer {
                Some(site) => Placement {
                    layer: site.layer,
                    dir: site.dir,
                    service: site.service,
                    roles: roles_of.get(&item.rel).cloned().unwrap_or_default(),
                    by_tags: site.by_tags,
                },
                None => placement,
            };
            Some(Draft {
                rule: semantic_rule(item.question),
                layer: Some(item.layer),
                rel: item.rel.clone(),
                path: item.path.clone(),
                range: item.range,
                message: format!(
                    "{}: {} ({}) — Jev's judgment p={:.2}: {}",
                    item.rel,
                    item.name,
                    spec.name,
                    probability,
                    item.question.meaning()
                ),
                detail: Some(hy_mangle(&item.name)),
                base,
                explain: Explain::Semantic { placement, definition: item.name.clone(), kind: item.kind, question: item.question, probability },
            })
    };
    let mut drafts = Vec::new();
    let mut probes = Vec::new();
    for (item, answer) in &outcome.answered {
        let draft = draft_of(item, answer);
        let layered = matches!(item.question, semantic::SemanticQuestion::BusinessDecision | semantic::SemanticQuestion::TransportKnowledge);
        probes.push(SemanticProbe {
            rule: semantic_rule(item.question),
            layer: layered.then_some(item.layer),
            rel: item.rel.clone(),
            detail: hy_mangle(&item.name),
            // A choosing question uses the probability of the target word (the same reading as the calibration watch — not the probability of the chosen word)
            probability: semantic::target_probability(item.question, answer),
            flagged: draft.is_some(),
        });
        drafts.extend(draft);
    }
    (drafts, summary, errors, probes)
}

/// The kinds of definitions to which the DOEFF121 question applies (functions and handlers).
fn is_judgment_kind(kind: DefinitionKind) -> bool {
    matches!(kind, DefinitionKind::Defk | DefinitionKind::Deff | DefinitionKind::Defn | DefinitionKind::DefnAsync | DefinitionKind::Defp | DefinitionKind::Defpp)
}
