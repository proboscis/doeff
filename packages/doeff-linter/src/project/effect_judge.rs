//! Judges calls against the effects and defks they reach: bare calls (DOEFF126), effect mismatches, translation and domain layers.

use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use doeff_indexer::hy_index;
use doeff_indexer::hy_index::HyFileIndex;

use crate::models::Severity;
use crate::path_dep_flag::PathDependencyDirs;
use crate::position::LineIndex;
use crate::python_syntax::{Unreadable, text_in};
use crate::unread::Unread;
use super::{affected_tests, architecture, bare_calls, batch_memo, business_fakes, facts, facts_cache, handler_arguments, hy_files, named_modules, param_calls, repo_defks, settings, signatures, smells};
use super::defk_finder::{self};
use super::definition_judge::{is_bare_call_file, is_definition_file, wants_definitions};
use super::draft::Draft;
use super::explain::Explain;
use super::facts::{Language, read_facts};
use super::layer_files::{LayerFile, SiteIndex, SourceFile, hy_rel_files, language_of};
use super::layers::{LayerId, LayerSettings};
use super::names::hy_mangle;
use super::paths::relative_path;
use super::rule::ProjectRule;
use super::settings::ProjectSettings;

/// Collects the set of defks for DOEFF126 from the repo's Hy files (only when the rule is enabled — otherwise empty). Reads only files that contain the spelling `(defk`, and
/// makes the top-level defk names into names including the module. Unreadable files are skipped.
pub(super) fn defk_names_for<'a>(root: &'a Path, enabled: &BTreeSet<ProjectRule>) -> repo_defks::RepoDefks<'a> {
    let files = if enabled.contains(&ProjectRule::DefkCalledBare) { hy_rel_files(root) } else { Vec::new() };
    repo_defks::RepoDefks::listed(root, &files)
}

/// Collects, from the repo's Hy files, the record fields that DOEFF126 does not count as answers (fields whose declared type names Program or EffectBase) (only when the rule
/// is enabled — otherwise empty). Reads only files that contain the spelling `(defrecord`. Like the defk names, remembered per file, and only changed files are re-read.
/// The classes of the repo's Python files are also read, as types that cannot accept a Program (`bare_calls::py_value_classes_in`).
pub(super) fn program_fields_for(root: &Path, enabled: &BTreeSet<ProjectRule>) -> (bare_calls::ProgramFields, Unread) {
    if !enabled.contains(&ProjectRule::DefkCalledBare) {
        return Default::default();
    }
    let mut files = hy_rel_files(root);
    files.extend(handler_arguments::walk(root, &["py"]));
    program_fields_over(root, enabled, facts_cache::Reach::Whole, &files, batch_memo::Reads::Alone)
}

/// The Python files of the modules a written file names (`named_modules::of_file` over a probe of .py files) — the single-file run reads the Python classes from only these.
pub(super) fn named_python_files(root: &Path, rel: &str, source: &str, reads: batch_memo::Reads<'_>) -> Vec<(String, PathBuf)> {
    named_files_by_source_root(root, rel, source, |dir| {
        let probe = || Arc::new(hy_files::ModuleFiles::new(dir, &["py"], doeff_indexer::hy_index::SKIPPED_DIRS));
        reads.once(|| batch_memo::MemoKey::PyModuleFiles(dir.to_path_buf()), probe)
    })
}

/// The files of the modules a written file names, looked up from the repo root and — when the file sits under a nested source root (`agent-env/cli` for
/// `agent-env/cli/agora_cli/x.hy`) — also from that root, where its imports' spellings (`agora_cli.y`) start (`affected_tests::source_module`).
pub(super) fn named_files_by_source_root(
    root: &Path,
    rel: &str,
    source: &str,
    probe: impl Fn(&Path) -> Arc<hy_files::ModuleFiles>,
) -> Vec<(String, PathBuf)> {
    let (dir, own) = affected_tests::source_module(root, rel);
    let known = probe(root);
    let mut files = named_modules::files_of(&known, &named_modules::of_module(&known, &own, rel, source), None);
    if !dir.is_empty() && !dir.starts_with("..") {
        let nested = probe(&root.join(&dir));
        let found = named_modules::files_of(&nested, &named_modules::of_module(&nested, &own, rel, source), None);
        files.extend(found.into_iter().map(|(name, path)| (format!("{dir}/{name}"), path)));
        files.sort();
        files.dedup();
    }
    files
}

/// The body of `program_fields_for` — receives the files to collect and how to look up (the same as `repo_defks::defk_names_over`. A record's type is looked up by a name including the module).
/// The Python files that could not be read are returned beside it.
pub(super) fn program_fields_over(root: &Path, enabled: &BTreeSet<ProjectRule>, reach: facts_cache::Reach, files: &[(String, PathBuf)], reads: batch_memo::Reads<'_>) -> (bare_calls::ProgramFields, Unread) {
    let mut all = bare_calls::ProgramFields::default();
    let mut unread = Unread::new();
    if !enabled.contains(&ProjectRule::DefkCalledBare) {
        return (all, unread);
    }
    // A file that cannot be read is kept as (path from the root, reason), so a run that takes the answer from the cache tells it too.
    let found: Vec<Arc<Result<bare_calls::ProgramFields, (String, Unreadable)>>> = facts_cache::per_file_in_with(reads, reach, root, "program-fields", "", files, |rel, path| {
        if rel.ends_with(".py") {
            let classes = text_in(path).and_then(|source| bare_calls::py_value_classes_in(&source, &affected_tests::module_name(root, rel)));
            return Some(classes.map_err(|reason| (rel.to_string(), reason))).filter(|classes| !classes.as_ref().is_ok_and(|fields| fields.is_empty()));
        }
        let source = std::fs::read_to_string(path).ok()?;
        ["(defrecord", "(defwire", "(defenum"]
            .iter()
            .any(|head| source.contains(head))
            .then(|| bare_calls::program_fields_in(&source, &affected_tests::module_name(root, rel)))
            .filter(|f| !f.is_empty())
            .map(Ok)
    });
    for (rel, _) in files {
        all.insert_module(affected_tests::module_name(root, rel));
    }
    for fields in &found {
        match fields.as_ref() {
            Ok(fields) => all.extend(fields),
            Err((rel, reason)) => {
                unread.insert(root.join(rel), reason.clone());
            }
        }
    }
    (all, unread)
}

/// The table for DOEFF127, 130 and 174 (types, effects, defks and inference over all the repo's Hy files) — built once, only when any of the rules is enabled. A single-file run reads that file from
/// the stdin contents. How inference is read is in the one place `signatures::World`, the same as the defk headings (signatures of editor-json).
pub(super) fn effect_world_for(root: &Path, settings: &ProjectSettings, enabled: &BTreeSet<ProjectRule>, overlay: Option<(&str, &str)>) -> Option<signatures::World> {
    let definitions = settings.definitions.is_some() && enabled.contains(&ProjectRule::EffectsDisagreeWithInference);
    let translation = settings.translation.is_some() && settings.layers.is_some() && enabled.contains(&ProjectRule::TranslationEmitsIntent);
    let lower_layer = settings.translation.is_some() && settings.layers.is_some() && lower_layer_decl(settings).is_some() && enabled.contains(&ProjectRule::LowerLayerInDomain);
    // A single-file run (overlay = the pre-save contents) builds the table only from the files of the modules the written file names (`World::build_for_file`).
    (definitions || translation || lower_layer).then(|| match overlay {
        Some((rel, source)) => signatures::World::build_for_file(root, rel, source),
        None => signatures::World::build(root, None),
    })
}

/// DOEFF142: matches of defhandler parameters in one file -> drafts (critical — a boundary of responsibility).
pub(super) fn judge_handler_arguments(root: &Path, rel: &str, source: &str, decl: &architecture::HandlerArguments, classes: &dyn handler_arguments::ClassLookup) -> Vec<Draft> {
    let lines = LineIndex::new(source);
    handler_arguments::findings_in(source, decl, classes)
        .into_iter()
        .map(|found| {
            let type_part = if found.type_text.is_empty() { String::new() } else { format!(" {}", found.type_text) };
            Draft {
                rule: ProjectRule::HandlerArgumentHoldsState,
                layer: None,
                path: root.join(rel),
                rel: rel.to_string(),
                range: lines.range(found.span.start, found.span.end),
                message: format!("{}: {} takes parameter {} ({}{}) — hold the connection target and settings with Ask, a client with (session val …), and state with (session var …)", rel, found.handler, found.param, found.kind.word(), type_part),
                detail: Some(found.detail()),
                base: Severity::Error,
                explain: Explain::HandlerArgumentHoldsState { handler: found.handler.clone(), param: found.param.clone(), kind: found.kind.word(), type_text: found.type_text.clone() },
            }
        })
        .collect()
}

/// The population of DOEFF130 — Hy modules of the translation layer (the settings' handler_layers).
pub(super) fn is_translation_file(file: &LayerFile, translation: &settings::TranslationSettings) -> bool {
    file.file.language == Language::Hy && translation.handler_layers.contains(&file.site.layer)
}

/// DOEFF130: judge where a translation-layer handler emits a business intent (error — a violation of the responsibility boundary). A business intent = a fired call whose head is
/// a capitalized name (a type) of a module in the settings' intent_layers and belongs to the same service as the handler (public intents of other services are not counted). If the fired call's head is a repo defk, follow it down to max_depth levels —
/// names in the definition's own text alone would let an intent through via an imported function (the independent review of #942).
pub(super) fn judge_translation_intents(
    file: &LayerFile,
    source: &str,
    layers: &LayerSettings,
    translation: &settings::TranslationSettings,
    index: &SiteIndex<'_>,
    world: &signatures::World,
) -> Vec<Draft> {
    let intent_layer_of = |qualified: &str| -> Option<LayerId> {
        let (module, name) = qualified.rsplit_once('.')?;
        // Only type names (capitalized head) — the intent layer holds only types
        if !name.starts_with(|c: char| c.is_ascii_uppercase()) {
            return None;
        }
        let site = index.get(module).or_else(|| index.get(&format!("{}.__init__", module)))?;
        // Emitting another service's public intent is the translation's job (the same reading as DOEFF156's "public effects of other services").
        // Only intents of the same service as the handler are stopped. If either service cannot be decided (a layer-first location), it is counted as before.
        let other_service = matches!((&site.service, &file.site.service), (Some(intent), Some(handler)) if intent != handler);
        (translation.intent_layers.contains(&site.layer) && !other_service).then_some(site.layer)
    };
    let is_intent = |qualified: &str| intent_layer_of(qualified).is_some();
    let lines = LineIndex::new(source);
    let handler_layer = &layers.layers[file.site.layer.0].name;
    signatures::translation_intents(world, &file.file.rel, source, &is_intent, translation.max_depth)
        .into_iter()
        .map(|intent| {
            let intent_layer = intent_layer_of(&intent.qualified).map(|id| layers.layers[id.0].name.clone()).unwrap_or_default();
            let message = match intent.via() {
                Some(via) => format!(
                    "{}: handler {} (layer {}) goes through {} and emits, from layer {}, the business intent {} — a translation handler emits only doeff's generic effects",
                    file.file.rel, intent.handler, handler_layer, via, intent_layer, intent.effect()
                ),
                None => format!(
                    "{}: handler {} (layer {}) emits, from layer {}, the business intent {} — a translation handler emits only doeff's generic effects",
                    file.file.rel, intent.handler, handler_layer, intent_layer, intent.effect()
                ),
            };
            Draft {
                rule: ProjectRule::TranslationEmitsIntent,
                layer: Some(file.site.layer),
                rel: file.file.rel.clone(),
                path: file.file.path.clone(),
                range: lines.range(intent.start, intent.end),
                message,
                detail: Some(format!("{}::{}", hy_mangle(&intent.handler), intent.qualified)),
                base: Severity::Error,
                explain: Explain::TranslationIntent { intent, handler_layer: handler_layer.clone(), intent_layer },
            }
        })
        .collect()
}

/// The population of DOEFF174 — Hy modules of the business layers (the settings' domain_layers).
pub(super) fn is_domain_file(file: &LayerFile, translation: &settings::TranslationSettings) -> bool {
    file.file.language == Language::Hy && translation.domain_layers.contains(&file.site.layer)
}

/// The lower-layer declaration of DOEFF174 — :lower-layer-modules of :business-fakes in architecture.hy (not judged if empty).
pub(super) fn lower_layer_decl(settings: &ProjectSettings) -> Option<&architecture::BusinessFakes> {
    settings.architecture.as_ref()?.business_fakes.as_ref().filter(|decl| !decl.lower_layer_modules.is_empty())
}

/// The handler package of DOEFF174 — for one spelling of :lower-layer-modules, the module with the last separator removed (`doeff_records.effects` ->
/// `doeff_records`). If there is no separator, the spelling itself. So that handlers of other modules of the same package (signal source, record client) are also counted.
fn lower_layer_package(pattern: &str) -> &str {
    let module = pattern.trim_end_matches('*').trim_end_matches('.');
    module.rsplit_once('.').map(|(package, _)| package).unwrap_or(module)
}

/// DOEFF174: judge where a business-layer definition emits a lower-layer effect (including forms reached by following defks) and where it wraps a handler of a lower-layer package
/// (error — a violation of the responsibility boundary).
pub(super) fn judge_lower_layer_uses(
    file: &LayerFile,
    source: &str,
    layers: &LayerSettings,
    translation: &settings::TranslationSettings,
    decl: &architecture::BusinessFakes,
    world: &signatures::World,
) -> Vec<Draft> {
    let packages: Vec<&str> = decl.lower_layer_modules.iter().map(|p| lower_layer_package(p)).collect();
    let is_handler = |qualified: &str| {
        let module = business_fakes::module_of_effect(qualified);
        packages.iter().any(|package| module == *package || module.starts_with(&format!("{}.", package)))
    };
    // Effects = those of modules in :lower-layer-modules. Running a definition outside the repo in another module of the same package (a defk that wraps an effect, such as read-typed of doeff_records.typed)
    // is also counted — a definition outside the repo is not in the inference table and its effects cannot be followed, so the moment it is run it is regarded as a raw operation.
    let is_effect = |qualified: &str| {
        business_fakes::lower_layer_module(business_fakes::module_of_effect(qualified), decl)
            || (is_handler(qualified) && !world.definitions.contains_key(qualified))
    };
    let lines = LineIndex::new(source);
    let layer = layers.layers[file.site.layer.0].name.clone();
    signatures::lower_layer_uses(world, &file.file.rel, source, &is_effect, &is_handler, translation.max_depth)
        .into_iter()
        .map(|found| {
            let message = match (&found.kind, found.via()) {
                (signatures::LowerLayerKind::Handler, _) => format!(
                    "{}: definition {} (layer {}) wraps the lower-layer handler {} — wrapping a handler that answers the record service's raw operations is the job of the assembly layer; a business layer emits only domain effects",
                    file.file.rel, found.definition, layer, found.name()
                ),
                (_, Some(via)) => format!(
                    "{}: definition {} (layer {}) goes through {} and emits the lower-layer effect {} — raw operations of the record service are the handler's job; a business layer emits only domain effects",
                    file.file.rel, found.definition, layer, via, found.name()
                ),
                (_, None) => format!(
                    "{}: definition {} (layer {}) emits the lower-layer effect {} — raw operations of the record service are the handler's job; a business layer emits only domain effects",
                    file.file.rel, found.definition, layer, found.name()
                ),
            };
            Draft {
                rule: ProjectRule::LowerLayerInDomain,
                layer: Some(file.site.layer),
                rel: file.file.rel.clone(),
                path: file.file.path.clone(),
                range: lines.range(found.start, found.end),
                message,
                detail: Some(format!("{}::{}", hy_mangle(&found.definition), found.qualified)),
                base: Severity::Error,
                explain: Explain::LowerLayerUse { found, layer: layer.clone() },
            }
        })
        .collect()
}

/// DOEFF127: among the defks of business Hy files, for those that declare `:effects`, judge where the declaration and the inference disagree. Violation location = the head of the fired call that reaches an effect
/// not in the declaration / the name inside `:effects` of an effect that is not raised (shown at the violating place rather than as a count in the heading — #849).
pub(super) fn judge_effect_mismatches(
    file: &SourceFile,
    source: &str,
    definitions: &settings::DefinitionSettings,
    world: Option<&signatures::World>,
) -> Vec<Draft> {
    let Some(world) = world else { return Vec::new() };
    if !is_definition_file(&file.rel, definitions) || !source.contains(":effects") {
        return Vec::new();
    }
    let lines = LineIndex::new(source);
    signatures::effect_mismatches(world, &file.rel, source)
        .into_iter()
        .map(|mismatch| {
            let (start, end) = mismatch.span();
            let message = match &mismatch {
                signatures::EffectMismatch::Undeclared { definition, effect, via: Some(via), .. } => {
                    format!("{}: defk {} goes through {} and raises effect {}, which is not in :effects", file.rel, definition, via, effect)
                }
                signatures::EffectMismatch::Undeclared { definition, effect, via: None, .. } => {
                    format!("{}: defk {} fires effect {}, which is not in :effects", file.rel, definition, effect)
                }
                signatures::EffectMismatch::Unused { definition, effect, .. } => {
                    format!("{}: defk {} lists {} in :effects but does not raise it", file.rel, definition, effect)
                }
            };
            Draft {
                rule: ProjectRule::EffectsDisagreeWithInference,
                layer: None,
                rel: file.rel.clone(),
                path: file.path.clone(),
                range: lines.range(start, end),
                message,
                detail: Some(format!("{}::{}", hy_mangle(mismatch.definition()), mismatch.effect())),
                base: Severity::Warning,
                explain: Explain::EffectMismatch { mismatch },
            }
        })
        .collect()
}

/// If this is a file for which a single-file run judges DOEFF126 (a Hy file in the population of the definition rules), its name (relative to the root — if outside the root but under a settings include dir, a relative path containing `..`).
/// With the same condition as the definition-style rule branch of `Target::Single`, decides whether to start prefetching at the start of the run (the answer does not change if it does not match — it is read when looked up).
pub(super) fn bare_call_population_rel(root: &Path, settings: &ProjectSettings, enabled: &BTreeSet<ProjectRule>, path: &Path) -> Option<String> {
    let definitions = settings.definitions.as_ref()?;
    let rel = relative_path(root, path).or_else(|| hy_files::walked_rel(root, &settings.include, path))?;
    let in_population = language_of(path) == Some(Language::Hy) && is_bare_call_file(&rel, definitions);
    (wants_definitions(enabled) && in_population).then_some(rel)
}

/// DOEFF126: judge where a business Hy file (test locations too) calls a defk definition bare (error — because it is a silent mistake).
pub(super) fn judge_bare_calls(
    root: &Path,
    file: &SourceFile,
    source: &str,
    definitions: &settings::DefinitionSettings,
    enabled: &BTreeSet<ProjectRule>,
    finder: &defk_finder::DefkFinder<'_>,
    program_params: &dyn param_calls::ProgramParamsLookup,
    program_fields: &bare_calls::ProgramFields,
) -> Vec<Draft> {
    let in_population = is_bare_call_file(&file.rel, definitions);
    if !enabled.contains(&ProjectRule::DefkCalledBare) || !in_population {
        return Vec::new();
    }
    let lines = LineIndex::new(source);
    let module = affected_tests::module_name(root, &file.rel);
    let facts = crate::timing::timed("bare.read-facts", || read_facts(Language::Hy, source, &module, &definitions.tags));
    let scope = smells::Scope { module: &module, bindings: &facts.bindings };
    let called = crate::timing::timed("bare.called-defks", || finder.called_by(source, scope, &file.rel));
    // Bare calls placed in a record field whose declared type names Program or EffectBase are not counted.
    let mut drafts: Vec<Draft> = crate::timing::timed("bare.calls-with", || bare_calls::bare_calls_of(source, scope, &called, program_fields))
        .into_iter()
        .map(|call| Draft {
            rule: ProjectRule::DefkCalledBare,
            layer: None,
            rel: file.rel.clone(),
            path: file.path.clone(),
            range: lines.range(call.span.start, call.span.end),
            message: format!("{}: {} calls defk {} bare — a Program is returned, not the answer", file.rel, call.definition, call.callee),
            detail: Some(call.detail()),
            base: Severity::Error,
            explain: Explain::BareDefkCall { call },
        })
        .collect();
    // Forms that call bare a function received as an argument — only when the caller passes a defk or fnk as that argument.
    drafts.extend(crate::timing::timed("bare.param-calls", || param_calls::param_calls_in(source, scope, &called.names(scope), program_params)).into_iter().map(|call| Draft {
        rule: ProjectRule::DefkCalledBare,
        layer: None,
        rel: file.rel.clone(),
        path: file.path.clone(),
        range: lines.range(call.span.start, call.span.end),
        message: format!(
            "{}: {} calls argument {} bare — the caller ({}) passes {}, so a Program is returned, not the answer",
            file.rel, call.definition, call.param, call.caller, call.passed
        ),
        detail: Some(call.detail()),
        base: Severity::Error,
        explain: Explain::ParamCalledBare { call },
    }));
    drafts
}

/// The finder of the defks that call heads reach for DOEFF126 — the same `origins::Origins` (and `architecture.import_roots`, the commit hook's `--import-root`) the effect rules use, with the path dependencies in `named` taken from their named dirs.
pub(super) fn defk_finder<'a>(root: &'a Path, repo: repo_defks::RepoDefks<'a>, settings: &ProjectSettings, hy: &'a HashMap<String, HyFileIndex>, named: &PathDependencyDirs, reads: batch_memo::Reads<'a>) -> defk_finder::DefkFinder<'a> {
    let roots = settings.architecture.as_ref().map(|architecture| architecture.import_roots.clone()).unwrap_or_default();
    let starting = reads.once(
        || batch_memo::MemoKey::StartingDirs { root: root.to_path_buf(), named: named.clone(), added: roots.clone() },
        || crate::origins::StartingDirs::of(root, named, &roots),
    );
    defk_finder::DefkFinder::new(repo, crate::origins::Origins::starting_from(starting, hy, reads), reads)
}

/// Material for the second form of DOEFF126 — among all calls in the repo, those that pass a defk or fnk as an argument (only when the rule is enabled).
pub(super) fn program_params_for(
    root: &Path,
    enabled: &BTreeSet<ProjectRule>,
    defks: &bare_calls::DefkNames,
) -> param_calls::ProgramParams {
    let mut params = param_calls::ProgramParams::default();
    if !enabled.contains(&ProjectRule::DefkCalledBare) || defks.is_empty() {
        return params;
    }
    // A file's result is decided by the file's contents and the names of defks across the whole repo (defks). The fingerprint of defks is included in the mark and remembered per file,
    // and while defks does not change, only changed files are re-analyzed (if defks changes, everything is rebuilt, #1026).
    let files = hy_rel_files(root);
    let found: Vec<param_calls::ProgramParams> =
        facts_cache::per_file_keyed(root, "program-params", &defks.digest(), &files, |rel, path| {
            let source = std::fs::read_to_string(path).ok()?;
            let module = affected_tests::module_name(root, rel);
            let bindings = facts::hy_bindings(&source, &module);
            let mut one = param_calls::ProgramParams::default();
            one.collect(&source, rel, smells::Scope { module: &module, bindings: &bindings }, defks);
            (!one.is_empty()).then_some(one)
        });
    for one in found {
        params.merge(one);
    }
    params
}
