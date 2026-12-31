//! Layer rules (DOEFF101-108) — rules judged from the repo's module list and the settings. They read both Hy and Python files.
//!
//! The substance of the rules comes from the settings (`[tool.doeff-linter.layers]` and others, `settings.rs`); layer names, roles and environment words are
//! not written into Rust. Hy facts are taken from doeff-indexer's hy-index analysis (called as a function) and the reader.
//!
//! Flow: collect the population files -> read facts per file (`facts.rs`) -> make draft violations per rule ->
//! apply laws and registry keys to decide severity (`finish`).

pub mod affected_tests;
pub mod architecture;
pub mod declaration_items;
pub mod blob_chunks;
pub mod blob_spell;
pub mod batch_memo;
pub mod file_stamp;
pub mod shared_forms;
pub mod bulk_read;
pub mod dir_stamp;
pub mod explain;
pub mod facts_cache;
pub mod fsmonitor;
pub mod git_index;
pub mod facts;
pub mod deferred;
pub mod hy_files;
pub mod macro_reach;
mod module_index;
mod named_walk;
pub mod module_probe;
pub mod named_modules;
pub mod named_population;
pub mod names;
pub mod param_calls;
pub mod spell_index;
pub mod spelled_callers;
pub mod spelled_failures;
pub mod spelling;
pub mod registry;
pub mod notice;
pub mod notice_findings;
pub mod rule;
pub mod bare_calls;
mod called_defks;
mod defk_finder;
pub mod repo_defks;
mod hy_imported_names;
pub mod path_dependencies;
pub mod defn_to_defk;
pub mod semantic;
pub mod smells;
pub mod unreadable;
pub mod settings;
pub mod layers;
pub mod declared_layers;
pub mod law;
pub mod raw_settings;
pub mod signatures;
pub mod file_view;
pub mod call_view;
pub mod body_view;
pub mod world_catalog;
pub mod test_forms;
pub mod single_point_vocabulary;
pub mod spelling_scope;
pub mod bound_names;
pub mod confined_spellings;
pub mod counted_spellings;
pub mod effect_census;
pub mod field_holders;
pub mod env_branch;
pub mod match_field_names;
pub mod stale_outcome_branches;
pub mod retired;
pub mod blind;
pub mod allowed_heads;
pub mod call_sites;
pub mod broad_catches;
pub mod top_level;
pub mod handler_arguments;
pub mod typed_values;
pub mod record_stubs;
pub mod design_evidence;
pub mod srp_metrics;
pub mod entity_cohesion;
pub mod field_cohesion;
pub mod type_substitutes;
pub mod ledger_guard;
pub mod business_fakes;
pub mod clause_ops;
pub mod intent_coverage;
pub mod python_env;
pub mod paths;
pub mod report;
pub mod spans;
pub mod contract_breach;
pub mod assembly_shape;
pub mod invariants;
pub mod system_access;
pub mod record_waits;
pub(crate) mod rust_items;
pub mod timed_refetch;
#[cfg(test)]
pub(crate) mod perf_counters;
pub mod program_sleep;
pub mod test_sleep;
pub mod system_decls;
pub mod clause_coverage;
pub mod python_reach;
mod definition_graph;
mod definition_judge;
mod draft;
mod effect_judge;
mod environment_names;
mod finishing;
mod hit_drafts;
mod hy_index_read;
mod json_value_places;
mod layer_files;
mod layer_judge;
mod place_judge;
mod reason_comment;
mod semantic_judge;
mod service_checks;
mod sleep_walk;
mod test_reach;

use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};

use definition_judge::{failure_types_for, is_bare_call_file, is_bare_call_only_file, is_definition_file, judge_definitions, judge_smells, judge_stale_branches, layer_exemption, plain_callable_reasons, wants_definitions, without_exempted};
use doeff_indexer::hy_index::{self, HyFileIndex, RawCatalog, RawSettings};
use draft::Draft;
use effect_judge::{bare_call_population_rel, defk_finder, defk_names_for, effect_world_for, is_domain_file, is_translation_file, judge_bare_calls, judge_effect_mismatches, judge_handler_arguments, judge_lower_layer_uses, judge_translation_intents, lower_layer_decl, named_files_by_source_root, named_python_files, program_fields_for, program_fields_over, program_params_for};
use environment_names::{collect_environment_files, is_environment_file, judge_environment_names};
use explain::Explain;
use facts::Language;
use finishing::{finish, judged_labels, labeled_summary, rules_named_by_registry, stale_registry_drafts};
use hit_drafts::{design_evidence_drafts, judge_retired_files, ledger_guard_drafts, record_stub_drafts, retired_drafts, retired_groups, type_substitute_drafts, typed_value_drafts};
use hy_index_read::whole_hy_index;
use json_value_places::{collect_json_value_files, is_json_value_file, judge_json_value};
use layer_files::{LayerFile, SiteIndex, SourceFile, classify_layer_file, collect_layer_files, collect_world_handler_place_files, in_scope, infer_layer_site, language_of, named_site_index};
use layer_judge::{LayerJudgement, judge_layer_file, judge_unplaced_world};
use names::module_of;
use place_judge::{PlaceScope, collect_architecture_files, is_architecture_file, judge_places, judge_unused_dependencies, judge_world_handler_places};
use rayon::prelude::*;
use reason_comment::DEFAULT_REASON_MARKER;
use registry::Registry;
use rule::ProjectRule;
use semantic_judge::{PlainCallableInput, SemanticProbe, judge_semantic};
use service_checks::{judge_assembly_shape, judge_business_fakes, judge_record_waits, judge_service_invariants, judge_service_systems, judge_system_access, judge_timed_refetch, judge_untested_services};
use settings::ProjectSettings;
use sleep_walk::{SleepWalk, is_program_sleep_file, is_test_sleep_file, judge_program_sleep, judge_test_sleep};
use test_reach::{judge_contract_tests, judge_test_kinds};

use crate::models::Severity;
use crate::path_dep_flag::PathDependencyDirs;
use crate::position::{Position, Range};
use crate::python_syntax::text_in;
use crate::unread::Unread;

// The definition of the path helpers is in paths.rs. The names read by outside crates (tests) are kept, and modules inside project read paths directly (#2119).
pub use paths::{declared_rel, glob_matches, relative_path};
// The definition of the diagnostic types is in report.rs, and the kinds of DOEFF137 hits are in contract_breach.rs. The names read by outside crates (main.rs, tests) are kept, and modules
// inside project and editor.rs read the defining modules directly (re-reading through mod.rs makes a dependency cycle — #2121).
pub use contract_breach::ContractTestBreach;
pub use report::{Finding, FindingOrigin, ModuleSummary, ProjectReport, Standing};
pub(crate) use finishing::{BareCallHit, BareCallee};

/// What to judge — the whole repo, or one file with its pre-save contents.
pub enum Target<'a> {
    /// The whole repo. focus is the path named on the command line (None = everything) — for rules that can be judged from one file (DOEFF150, 151), if something is named,
    /// only the files under it are read and the whole repo is not read (preventing a recurrence of DOEFF133, where a rule that reads everything blocked a commit).
    /// Other rules read everything as before, and the output is narrowed by the named path.
    Whole { focus: Option<&'a [PathBuf]> },
    Single { path: PathBuf, source: &'a str },
}

impl Target<'_> {
    /// Whether this run judges the rule — a whole run judges all enabled rules (except DOEFF166 when a path is named —
    /// its hits may lie outside the named path), and a single-file run judges only those the rule declares judgeable from one file (`ProjectRule::judged_on_one_file`).
    /// A rule that is not judged is not run even if enabled, and is not listed in the report's `judged` (the editor keeps that rule's violations as the whole run's result).
    pub fn judges(&self, rule: ProjectRule) -> bool {
        match self {
            Target::Whole { focus: None } => true,
            Target::Whole { focus: Some(_) } => rule != ProjectRule::RegistryEntryStale,
            Target::Single { .. } => rule.judged_on_one_file(),
        }
    }
}

/// Runs the layer rules. root is the normalized repo root, enabled is the enabled rules.
pub fn run(root: &Path, settings: &ProjectSettings, enabled: &BTreeSet<ProjectRule>, target: Target) -> (ProjectReport, Unread) {
    run_with(root, settings, enabled, target, &semantic::SemanticMode::CacheOnly)
}

/// The report of a run of the layer rules with the files that could not be read beside it (how to treat the semantic rules can be chosen — the default `run` only reads the cache).
pub fn run_with(root: &Path, settings: &ProjectSettings, enabled: &BTreeSet<ProjectRule>, target: Target, semantic_mode: &semantic::SemanticMode) -> (ProjectReport, Unread) {
    let (report, _, unread) =
        run_pairing(root, settings, enabled, target, semantic_mode, &PathDependencyDirs::default(), spelled_callers::CallerSource::Repo, batch_memo::Reads::Alone);
    (report, unread)
}

/// The report of a one-file run of DOEFF126 alone on `source` as the file `path`, with each of its hits paired with what it calls bare. The Python files it could not read on the way
/// come beside them (apart from the report's errors: a gate refuses to judge on those, and does not on these).
pub(crate) fn bare_call_hits(
    root: &Path,
    settings: &ProjectSettings,
    named: &PathDependencyDirs,
    callers: spelled_callers::BaseCallers<'_>,
    reads: batch_memo::Reads<'_>,
    path: PathBuf,
    source: &str,
) -> (ProjectReport, Vec<BareCallHit>, Unread) {
    let enabled = BTreeSet::from([ProjectRule::DefkCalledBare]);
    run_pairing(root, settings, &enabled, Target::Single { path, source }, &semantic::SemanticMode::CacheOnly, named, spelled_callers::CallerSource::Base(callers), reads)
}

/// The report of a run of the layer rules with its DOEFF126 hits paired with what each calls bare (the one body behind `run_with` and `bare_call_hits`). The Python files that
/// names led to but that could not be read come beside it.
fn run_pairing(
    root: &Path,
    settings: &ProjectSettings,
    enabled: &BTreeSet<ProjectRule>,
    target: Target,
    semantic_mode: &semantic::SemanticMode,
    named: &PathDependencyDirs,
    callers: spelled_callers::CallerSource<'_>,
    reads: batch_memo::Reads<'_>,
) -> (ProjectReport, Vec<BareCallHit>, Unread) {
    crate::timing::mark("run-with-start");
    let semantic_files: Vec<(LayerFile, Option<String>)>;
    let plain_files: Vec<(SourceFile, Option<String>)>;
    // hy-index files (with evidence of raw side effects) — DOEFF119, and DOEFF204, which asks only about classes DOEFF119 emits nothing for, read the same thing.
    let mut indexes: HashMap<String, HyFileIndex> = HashMap::new();
    let mut report = ProjectReport::default();
    let mut unread = Unread::new();
    // In a single-file run, if the written file has a definition that calls its own argument bare, start in another thread, from the beginning, the repo read that collects the callers' facts
    // (overlapped with the wait on disk for the registry, the effect world, and the table of the named module on a cold worktree).
    let program_params = match &target {
        Target::Single { path, source } if enabled.contains(&ProjectRule::DefkCalledBare) && target.judges(ProjectRule::DefkCalledBare) => {
            match bare_call_population_rel(root, settings, enabled, path) {
                Some(rel) => spelled_callers::SpelledCallers::started(root, enabled, &rel, source, callers, reads),
                None => spelled_callers::SpelledCallers::new(root, enabled, callers, reads),
            }
        }
        _ => spelled_callers::SpelledCallers::new(root, enabled, callers, reads),
    };
    crate::timing::mark("before-registry");
    let mut registry = crate::timing::timed("registry", || {
        let load = || Registry::load(root, &settings.registry.dirs, &settings.registry.files);
        reads.once(|| batch_memo::MemoKey::Registry { root: root.to_path_buf(), dirs: settings.registry.dirs.clone(), files: settings.registry.files.clone() }, load)
    });
    if !settings.registry.config_files.is_empty() {
        let base = settings.config_dir.clone().unwrap_or_else(|| root.to_path_buf());
        let extra = Registry::load(&base, &[], &settings.registry.config_files);
        registry.keys.extend(extra.keys);
        registry.origins.extend(extra.origins);
        registry.problems.extend(extra.problems);
    }
    report.errors.extend(registry.problems.iter().cloned());
    report.notes.extend(registry.notes.iter().cloned());
    // The rules this run judges (`Target::judges`). A rule that is not judged is not run even if enabled — the unmatched rows of the registry (DOEFF166) are judged only
    // when applied to the whole repo (in a named-files-only or single-file run, its hits may lie outside the range), and a single-file run runs only the rules that declare
    // they are judged from one file.
    let judged_rules: BTreeSet<ProjectRule> = enabled.iter().copied().filter(|rule| target.judges(*rule)).collect();
    // In a whole run that judges DOEFF166, the rules that the registry keys name are applied in the same run even if not in enable (lent) — the hits are used only
    // for the judgment of 166 and removed before reporting. If only a partial list containing 166 was passed to enable, the named rules did not run and 166 silently found 0
    // (the miss of #1992).
    let lent: BTreeSet<ProjectRule> = if judged_rules.contains(&ProjectRule::RegistryEntryStale) {
        rules_named_by_registry(&registry, settings).difference(&judged_rules).copied().collect()
    } else {
        BTreeSet::new()
    };
    let widened: BTreeSet<ProjectRule> = judged_rules.union(&lent).copied().collect();
    let enabled = &widened;
    crate::timing::mark("before-raw-settings");
    let raw = crate::timing::timed("raw-settings", || raw_settings(root, settings, &mut report.errors));
    let mut semantic_probes: Vec<SemanticProbe> = Vec::new();
    let wants_raw = enabled.contains(&ProjectRule::RawSideEffectDirect)
        || enabled.contains(&ProjectRule::RawSideEffectVia)
        || enabled.contains(&ProjectRule::WorldHandlerNamedOutsideList)
        || enabled.contains(&ProjectRule::WorldHandlerMisplaced);
    let mut drafts = Vec::new();

    crate::timing::mark("before-target-match");
    match &target {
        Target::Whole { focus } => {
            let focus = *focus;
            crate::timing::mark("whole-start");
            if let Some(architecture) = &settings.architecture {
                let (found, errors) = crate::timing::timed("retired", || judge_retired_files(root, architecture, enabled, &raw.catalog, focus));
                drafts.extend(found);
                report.errors.extend(errors);
                // DOEFF141 reads only the files of the declared definitions' modules and of the modules reached (small regardless of what is named — it does not read the whole repo).
                if enabled.contains(&ProjectRule::BlindDefinitionReads) && !architecture.blind_definitions.is_empty() {
                    let architecture_rel = declared_rel(root, &architecture.path);
                    let (found, errors) =
                        crate::timing::timed("blind", || blind::find(root, &architecture.blind_definitions, &raw, &architecture_rel));
                    drafts.extend(found.into_iter().map(|found| Draft {
                        rule: ProjectRule::BlindDefinitionReads,
                        layer: None,
                        path: root.join(&found.rel),
                        message: format!(
                            "{} — {}",
                            found.rel,
                            match &found.problem {
                                blind::BlindProblem::ReadsWord { reached, word } => {
                                    format!("The definition {1} reached from {0} reads the word {2}, which is outside the decided material", found.declared, reached, word)
                                }
                                blind::BlindProblem::Imports { module } => format!("The module of {} imports {}", found.declared, module),
                                blind::BlindProblem::Missing { reason } => format!("The declared definition {} is missing — {}", found.declared, reason),
                            }
                        ),
                        detail: Some(found.detail),
                        base: Severity::Error,
                        explain: Explain::BlindDefinition { declared: found.declared, why: found.why, problem: found.problem },
                        range: found.range,
                        rel: found.rel,
                    }));
                    report.errors.extend(errors);
                }
                // DOEFF147 reads only the file of the declared definition's module (small regardless of what is named — it does not read the whole repo).
                if enabled.contains(&ProjectRule::DefinitionCallsUnlistedHead) && !architecture.allowed_heads.is_empty() {
                    let architecture_rel = declared_rel(root, &architecture.path);
                    let (found, errors) =
                        crate::timing::timed("allowed-heads", || allowed_heads::find(root, &architecture.allowed_heads, &architecture_rel));
                    drafts.extend(found.into_iter().map(|found| Draft {
                        rule: ProjectRule::DefinitionCallsUnlistedHead,
                        layer: None,
                        path: root.join(&found.rel),
                        message: format!(
                            "{} — {}",
                            found.rel,
                            match &found.problem {
                                allowed_heads::HeadProblem::Unlisted { head } => {
                                    format!("{} calls ({} …), which is outside the list of heads it may call", found.declared, head)
                                }
                                allowed_heads::HeadProblem::Missing { reason } => format!("The declared definition {} is missing — {}", found.declared, reason),
                            }
                        ),
                        detail: Some(found.detail),
                        base: Severity::Error,
                        explain: Explain::AllowedHeads { declared: found.declared, why: found.why, problem: found.problem },
                        range: found.range,
                        rel: found.rel,
                    }));
                    report.errors.extend(errors);
                }
                // DOEFF148 walks only the head dirs of the groups' :files globs (it does not read the whole repo).
                if enabled.contains(&ProjectRule::SpellingOutsideItsFiles) && !architecture.confined_spellings.is_empty() {
                    let (found, errors) = crate::timing::timed("confined-spellings", || {
                        confined_spellings::find(root, &architecture.confined_spellings, |file| declared_rel(root, file), focus)
                    });
                    drafts.extend(found.into_iter().map(|found| {
                        let (message, detail) = match &found.problem {
                            confined_spellings::ConfinedProblem::Outside { count } => (
                                match &found.first {
                                    Some(first) => format!("{} — spelling group {} appears in {} occurrence(s) outside the files allowed to write it (first match {})", found.rel, found.group, count, first),
                                    None => format!("{} — spelling group {} appears in {} occurrence(s) outside the files allowed to write it", found.rel, found.group, count),
                                },
                                found.group.clone(),
                            ),
                            confined_spellings::ConfinedProblem::Missing => (
                                format!("{} — no file matches :files of spelling group {}", found.rel, found.group),
                                format!("{}:missing", found.group),
                            ),
                        };
                        Draft {
                            rule: ProjectRule::SpellingOutsideItsFiles,
                            layer: None,
                            path: root.join(&found.rel),
                            message,
                            detail: Some(detail),
                            base: Severity::Error,
                            explain: Explain::ConfinedSpelling { group: found.group, why: found.why, problem: found.problem, bound: found.bound },
                            range: found.range,
                            rel: found.rel,
                        }
                    }));
                    report.errors.extend(errors);
                }
                // DOEFF161 also walks only the head dirs of the declaration's :files globs (it does not read the whole repo).
                if enabled.contains(&ProjectRule::SpellingCountDiffers) && !architecture.counted_spellings.is_empty() {
                    let (found, errors) = crate::timing::timed("counted-spellings", || {
                        counted_spellings::find(root, &architecture.counted_spellings, |file| declared_rel(root, file))
                    });
                    drafts.extend(found.into_iter().map(|found| {
                        let message = match &found.problem {
                            counted_spellings::CountProblem::Mismatch { found: count, wanted, within: Some(name) } => format!(
                                "{} — counted spelling {} appears {} occurrence(s) inside definition {} ({} expected)",
                                found.rel,
                                found.group,
                                name,
                                count,
                                wanted.spelling()
                            ),
                            counted_spellings::CountProblem::Mismatch { found: count, wanted, within: None } => {
                                format!("{} — counted spelling {} appears {} occurrence(s) ({} expected)", found.rel, found.group, count, wanted.spelling())
                            }
                            counted_spellings::CountProblem::Missing { reason } => {
                                format!("{} — counted spelling {} has nothing to count — {}", found.rel, found.group, reason)
                            }
                        };
                        Draft {
                            rule: ProjectRule::SpellingCountDiffers,
                            layer: None,
                            path: root.join(&found.rel),
                            message,
                            detail: Some(found.detail),
                            base: Severity::Error,
                            explain: Explain::CountedSpelling { group: found.group, why: found.why, problem: found.problem },
                            range: found.range,
                            rel: found.rel,
                        }
                    }));
                    report.errors.extend(errors);
                }
                // DOEFF162 reads only the files of the declaration's :files (it does not read the whole repo).
                if enabled.contains(&ProjectRule::EffectOutsideCensus) && !architecture.effect_census.is_empty() {
                    let architecture_rel = declared_rel(root, &architecture.path);
                    let (found, errors) =
                        crate::timing::timed("effect-census", || effect_census::find(root, &architecture.effect_census, &architecture_rel));
                    drafts.extend(found.into_iter().map(|found| {
                        let what = match &found.problem {
                            effect_census::CensusProblem::Unlisted { effect } => format!("effect {} is declared outside list {}", effect, found.group),
                            effect_census::CensusProblem::Twice { effect } => format!("effect {} is declared twice (list {})", effect, found.group),
                            effect_census::CensusProblem::Undeclared { effect } => format!("effect {} of list {} has no declaration", effect, found.group),
                            effect_census::CensusProblem::NoFiles => format!("no file matches :files of list {}", found.group),
                        };
                        Draft {
                            rule: ProjectRule::EffectOutsideCensus,
                            layer: None,
                            path: root.join(&found.rel),
                            message: format!("{} — {}", found.rel, what),
                            detail: Some(found.detail),
                            base: Severity::Error,
                            explain: Explain::EffectCensus { group: found.group, why: found.why, problem: found.problem },
                            range: found.range,
                            rel: found.rel,
                        }
                    }));
                    report.errors.extend(errors);
                }
                // DOEFF149 also reads only the files of the declaration's :files (it does not read the whole repo).
                if enabled.contains(&ProjectRule::FieldHoldersDiffer) && !architecture.field_holders.is_empty() {
                    let architecture_rel = declared_rel(root, &architecture.path);
                    let (found, unread_files) =
                        crate::timing::timed("field-holders", || field_holders::find(root, &architecture.field_holders, &architecture_rel));
                    drafts.extend(found.into_iter().map(|found| {
                        let what = match &found.problem {
                            field_holders::HolderProblem::Unlisted { class } => {
                                format!("class {} has fields of {} (outside holder list {})", class, found.type_name, found.group)
                            }
                            field_holders::HolderProblem::Absent { class } => {
                                format!("class {} of holder list {} does not have fields of {}", found.group, class, found.type_name)
                            }
                            field_holders::HolderProblem::NoClass { class } => format!("class {} named by holder list {} is missing", class, found.group),
                            field_holders::HolderProblem::NoFiles => format!("no Python file matches :files of holder list {}", found.group),
                        };
                        Draft {
                            rule: ProjectRule::FieldHoldersDiffer,
                            layer: None,
                            path: root.join(&found.rel),
                            message: format!("{} — {}", found.rel, what),
                            detail: Some(found.detail),
                            base: Severity::Error,
                            explain: Explain::FieldHolders { group: found.group, type_name: found.type_name, why: found.why, problem: found.problem },
                            range: found.range,
                            rel: found.rel,
                        }
                    }));
                    unread.extend(unread_files);
                }
                // DOEFF159 walks only the head dirs of the :files globs taken literally (small regardless of what is named — it does not walk the whole repo).
                if enabled.contains(&ProjectRule::CallOutsideDeclaredSites) && !architecture.call_sites.is_empty() {
                    let architecture_rel = declared_rel(root, &architecture.path);
                    let found = crate::timing::timed("call-sites", || call_sites::find(root, &architecture.call_sites, &architecture_rel));
                    drafts.extend(found.into_iter().map(|found| Draft {
                        rule: ProjectRule::CallOutsideDeclaredSites,
                        layer: None,
                        path: root.join(&found.rel),
                        message: format!("{} — {}", found.rel, call_sites::describe(&found.head, &found.problem)),
                        detail: Some(found.detail),
                        base: Severity::Error,
                        explain: Explain::CallSites { head: found.head, why: found.why, problem: found.problem },
                        range: found.range,
                        rel: found.rel,
                    }));
                }
                // DOEFF160 also walks only the head dirs of the :files globs (it does not walk the whole repo).
                if enabled.contains(&ProjectRule::BroadCatchOutsideCarrier) && !architecture.broad_catches.is_empty() {
                    let architecture_rel = declared_rel(root, &architecture.path);
                    let (found, unread_files) =
                        crate::timing::timed("broad-catches", || broad_catches::find(root, &architecture.broad_catches, &architecture_rel));
                    drafts.extend(found.into_iter().map(|found| Draft {
                        rule: ProjectRule::BroadCatchOutsideCarrier,
                        layer: None,
                        path: root.join(&found.rel),
                        message: format!("{} — {}", found.rel, broad_catches::describe(&found.group, &found.problem)),
                        detail: Some(found.detail),
                        base: Severity::Error,
                        explain: Explain::BroadCatches { group: found.group, why: found.why, problem: found.problem },
                        range: found.range,
                        rel: found.rel,
                    }));
                    unread.extend(unread_files);
                }
                // DOEFF144 and 145 are also judged from one file each (if something is named, only files under it are read — the index of the whole repo is not built).
                if let Some(selection) = architecture.typed_values.as_ref().filter(|_| enabled.contains(&ProjectRule::UntypedStructuredValue)) {
                    let (found, errors) = crate::timing::timed("typed-values", || typed_values::find(root, selection, focus));
                    drafts.extend(found.into_iter().flat_map(|file| typed_value_drafts(&file.rel, &file.path, &file.source, file.hits)));
                    report.errors.extend(errors);
                }
                if let Some(selection) = architecture.record_stubs.as_ref().filter(|_| enabled.contains(&ProjectRule::RecordStubNotKwOnly)) {
                    let (found, errors) = crate::timing::timed("record-stubs", || record_stubs::find(root, selection, focus));
                    drafts.extend(found.into_iter().flat_map(|file| record_stub_drafts(&file.rel, &file.path, &file.source, file.mismatches)));
                    report.errors.extend(errors);
                }
                if let Some(decl) = architecture.design_evidence.as_ref().filter(|_| enabled.contains(&ProjectRule::DesignEvidence)) {
                    let (found, errors) = crate::timing::timed("design-evidence", || design_evidence::find(root, decl, focus));
                    drafts.extend(found.into_iter().flat_map(|file| design_evidence_drafts(&file.rel, &file.path, &file.source, file.hits)));
                    report.errors.extend(errors);
                }
                if let Some(decl) = architecture.design_evidence.as_ref().filter(|_| enabled.contains(&ProjectRule::TypeSubstitute)) {
                    let (found, errors) = crate::timing::timed("type-substitutes", || type_substitutes::find(root, decl, focus));
                    drafts.extend(found.into_iter().flat_map(|file| type_substitute_drafts(&file.rel, &file.path, &file.source, file.excess)));
                    report.errors.extend(errors);
                }
                if let Some(decl) = architecture.design_evidence.as_ref().filter(|_| enabled.contains(&ProjectRule::LedgerGrew)) {
                    let architecture_rel = declared_rel(root, &architecture.path);
                    match crate::timing::timed("ledger-guard", || ledger_guard::judge(root, &architecture_rel, decl)) {
                        Ok(hits) => drafts.extend(ledger_guard_drafts(root, hits)),
                        Err(reason) => report.errors.push(reason),
                    }
                }
            }
            crate::timing::mark("before-collect");
            let layer_files = crate::timing::timed("collect-layer-files", || settings.layers.as_ref().map(|layers| collect_layer_files(root, layers, file_local_scope(focus, enabled))).unwrap_or_default());
            let world_place_files: Vec<(String, SourceFile)> = match (&settings.architecture, &settings.layers) {
                (Some(architecture), Some(layers))
                    if enabled.contains(&ProjectRule::WorldHandlerMisplaced) && !architecture.world_handler_places.is_empty() =>
                {
                    crate::timing::timed("collect-world-place-files", || collect_world_handler_place_files(root, architecture, layers))
                }
                _ => Vec::new(),
            };
            // The semantic rules' questions are built only from the named files (focus): a question is built from one definition's own file, and the hits outside
            // the named paths are dropped before reporting anyway. Building them for every layer file kept a second Hy index of those files and a question JSON per
            // definition (about 31,000 definitions in agora-controllers) next to the whole-repo index, and a five-file run went past 4 GiB.
            semantic_files = layer_files.iter().filter(|f| in_scope(&f.file.path, focus)).map(|f| (f.clone(), None)).collect();
            let wants_plain = settings.semantic.as_ref().is_some_and(|s| s.plain_callable.is_some() || s.class_role.is_some() || s.mixed_concerns.is_some());
            plain_files = crate::timing::timed("collect-plain-files", || match (&settings.definitions, wants_plain) {
                (Some(definitions), true) => hy_files::walked(root, &[], focus)
                    .into_iter()
                    .filter_map(|(rel, path)| is_definition_file(&rel, definitions).then_some((SourceFile { rel, path, language: Language::Hy }, None)))
                    .collect(),
                _ => Vec::new(),
            });
            // In a named run, when every enabled rule is decided by one file, read only the named files (file_local_scope).
            let scope = file_local_scope(focus, enabled);
            let env_files: Vec<SourceFile> = crate::timing::timed("collect-env-files", || settings
                .environment
                .as_ref()
                .map(|env| collect_environment_files(root, env, scope))
                .unwrap_or_default());
            crate::timing::mark("before-hy-index");
            indexes = crate::timing::timed("hy-index", || whole_hy_index(root, settings, enabled, &raw, &layer_files, &world_place_files, &env_files, wants_raw, scope));
            let hy = &indexes;
            let effect_world = crate::timing::timed("effect-world", || effect_world_for(root, settings, enabled, None));
            crate::timing::mark("before-layers");
            if let Some(layers) = &settings.layers {
                // A run that read only the named layer files looks up their import targets one by one (the same answers as the table of every layer file).
                let index = match scope {
                    Some(_) => named_site_index(root, layers, None),
                    None => SiteIndex::whole(layer_files.iter().map(|f| (f.module.clone(), f.site.clone()))),
                };
                let judged: Vec<(&LayerFile, LayerJudgement)> = crate::timing::timed("layer-judge", || layer_files
                    .par_iter()
                    .filter(|file| in_scope(&file.file.path, scope))
                    .map(|file| {
                        let judged = match text_in(&file.file.path) {
                            Ok(source) => judge_layer_file(file, &source, layers, settings, enabled, &index, hy.get(&file.file.rel)),
                            Err(reason) => LayerJudgement { unread: Some(reason), ..LayerJudgement::default() },
                        };
                        (file, judged)
                    })
                    .collect());
                let mut crossings: BTreeSet<(String, String)> = BTreeSet::new();
                for (file, judged) in judged {
                    drafts.extend(judged.drafts);
                    report.modules.extend(judged.summary);
                    report.errors.extend(judged.errors);
                    unread.extend(judged.unread.map(|reason| (file.file.path.clone(), reason)));
                    crossings.extend(judged.crossings);
                }
                if let (Some(translation), Some(world)) = (&settings.translation, &effect_world) {
                    if let Some(decl) = lower_layer_decl(settings).filter(|_| enabled.contains(&ProjectRule::LowerLayerInDomain)) {
                        let judged: Vec<Result<Vec<Draft>, String>> = layer_files
                            .par_iter()
                            .filter(|file| is_domain_file(file, translation))
                            .map(|file| {
                                std::fs::read_to_string(&file.file.path)
                                    .map(|source| judge_lower_layer_uses(file, &source, layers, translation, decl, world))
                                    .map_err(|error| format!("{}: cannot read: {}", file.file.rel, error))
                            })
                            .collect();
                        for result in judged {
                            match result {
                                Ok(found) => drafts.extend(found),
                                Err(error) => report.errors.push(error),
                            }
                        }
                    }
                    if enabled.contains(&ProjectRule::TranslationEmitsIntent) {
                        let judged: Vec<Result<Vec<Draft>, String>> = layer_files
                            .par_iter()
                            .filter(|file| is_translation_file(file, translation))
                            .map(|file| {
                                std::fs::read_to_string(&file.file.path)
                                    .map(|source| judge_translation_intents(file, &source, layers, translation, &index, world))
                                    .map_err(|error| format!("{}: cannot read: {}", file.file.rel, error))
                            })
                            .collect();
                        for result in judged {
                            match result {
                                Ok(found) => drafts.extend(found),
                                Err(error) => report.errors.push(error),
                            }
                        }
                    }
                }
                crate::timing::mark("before-arch-in-layers");
                if let Some(architecture) = &settings.architecture {
                    if enabled.contains(&ProjectRule::UnusedDependency) {
                        drafts.extend(crate::timing::timed("unused-dependencies", || judge_unused_dependencies(root, architecture, &crossings)));
                    }
                    if enabled.contains(&ProjectRule::WorldHandlerMisplaced) && !architecture.world_handlers.is_empty() {
                        drafts.extend(crate::timing::timed("world-handler-places", || {
                            judge_world_handler_places(root, architecture, layers, &layer_files, &world_place_files, hy)
                        }));
                    }
                    if enabled.contains(&ProjectRule::TestKindMismatch) && !architecture.world_handlers.is_empty() {
                        let (found, errors) = crate::timing::timed("test-kinds", || judge_test_kinds(root, architecture, hy, &raw.catalog));
                        drafts.extend(found);
                        report.errors.extend(errors);
                    }
                    if enabled.contains(&ProjectRule::WorldHandlerWithoutContractTest)
                        && (!architecture.world_handlers.is_empty() || !architecture.stand_ins.is_empty())
                    {
                        drafts.extend(crate::timing::timed("contract-tests", || judge_contract_tests(root, architecture, hy)));
                    }
                    let fake_rules = [
                        ProjectRule::BusinessEffectFake,
                        ProjectRule::StaleCounterexampleRow,
                        ProjectRule::TestOnlyFake,
                        ProjectRule::IntentAnswererNotTranslation,
                        ProjectRule::ServiceWithoutCounterexample,
                        ProjectRule::ClauseWithoutCounterexample,
                        ProjectRule::IntentEffectUncovered,
                        ProjectRule::IntentFakedInVerification,
                    ];
                    if let Some(decl) = architecture.business_fakes.as_ref().filter(|_| fake_rules.iter().any(|r| enabled.contains(r))) {
                        let judged = crate::timing::timed("business-fakes", || {
                            judge_business_fakes(root, architecture, Some(layers), decl, architecture.assembly_shape.as_ref(), hy, enabled)
                        });
                        drafts.extend(judged.drafts);
                        report.errors.extend(judged.problems);
                        report.notes.extend(judged.notes);
                        unread.extend(judged.unread);
                    }
                    if let (Some(decl), Some(shape)) = (architecture.business_fakes.as_ref(), architecture.assembly_shape.as_ref()) {
                        if enabled.contains(&ProjectRule::AssemblyShapeBroken) || enabled.contains(&ProjectRule::AssemblyAnswerMisplaced) {
                            let (found, problems) =
                                crate::timing::timed("assembly-shape", || judge_assembly_shape(root, architecture, Some(layers), decl, shape, hy, enabled));
                            drafts.extend(found);
                            report.errors.extend(problems);
                        }
                    }
                    if enabled.contains(&ProjectRule::ServiceUntestedOnSim) {
                        drafts.extend(crate::timing::timed("untested-services", || judge_untested_services(root, architecture, hy)).into_iter().map(|d| Draft { path: root.join(&d.rel), ..d }));
                    }
                    if enabled.contains(&ProjectRule::ServiceInvariantsMissing) {
                        drafts.extend(crate::timing::timed("service-invariants", || judge_service_invariants(root, architecture, hy)));
                    }
                    if enabled.contains(&ProjectRule::ServiceSystemMissing) {
                        drafts.extend(crate::timing::timed("service-systems", || judge_service_systems(root, architecture, hy)));
                    }
                    if enabled.contains(&ProjectRule::SystemAccessUnwritten) {
                        drafts.extend(crate::timing::timed("system-access", || judge_system_access(root, architecture, hy)));
                    }
                    if let Some(decl) = architecture.business_fakes.as_ref().filter(|_| enabled.contains(&ProjectRule::RecordChangeWakesJob)) {
                        let (found, problems) = crate::timing::timed("record-waits", || judge_record_waits(root, decl, focus));
                        drafts.extend(found);
                        report.errors.extend(problems);
                    }
                    if let Some(decl) = architecture.business_fakes.as_ref().filter(|_| enabled.contains(&ProjectRule::PollingOnTimer)) {
                        let (found, problems) = crate::timing::timed("timed-refetch", || judge_timed_refetch(root, decl));
                        drafts.extend(found);
                        report.errors.extend(problems);
                    }
                    if let Some(raw) = settings.raw.as_ref().filter(|r| r.world_modules.is_some()) {
                        let placed: BTreeSet<&str> = layer_files.iter().map(|f| f.file.rel.as_str()).collect();
                        drafts.extend(crate::timing::timed("unplaced-world", || judge_unplaced_world(root, architecture, raw, &placed, hy, enabled)));
                    }
                    if let Some(forms) = architecture.test_forms.as_ref().filter(|_| enabled.contains(&ProjectRule::TestFormNotDeftest)) {
                        drafts.extend(crate::timing::timed("test-forms", || test_forms::find(root, forms)).into_iter().map(|found| {
                            let start = Position { line: found.line, character: 0 };
                            Draft {
                                rule: ProjectRule::TestFormNotDeftest,
                                layer: None,
                                path: root.join(&found.rel),
                                rel: found.rel.clone(),
                                range: Range { start, end: start },
                                message: format!("{} — test form {} ({}) — tests must be deftest only", found.rel, found.form, found.detail),
                                detail: Some(found.form.to_string()),
                                base: Severity::Error,
                                explain: Explain::TestFormNotDeftest { form: found.form, detail: found.detail },
                            }
                        }));
                    }
                    if !architecture.single_point_vocabulary.is_empty() && enabled.contains(&ProjectRule::VocabularyOutsideSinglePoint) {
                        drafts.extend(crate::timing::timed("single-point-vocabulary", || single_point_vocabulary::find(root, &architecture.single_point_vocabulary, focus)).into_iter().map(|hit| {
                            let start = Position { line: hit.line, character: 0 };
                            Draft {
                                rule: ProjectRule::VocabularyOutsideSinglePoint,
                                layer: None,
                                path: root.join(&hit.rel),
                                rel: hit.rel.clone(),
                                range: Range { start, end: start },
                                message: format!("{} — vocabulary {} appears on {} lines outside the single point of judgment (#146) — {}", hit.rel, hit.group, hit.count, hit.instead),
                                detail: Some(hit.group.clone()),
                                base: Severity::Error,
                                explain: Explain::VocabularyOutsideSinglePoint { group: hit.group, count: hit.count, instead: hit.instead },
                            }
                        }));
                    }
                }
            }
            crate::timing::mark("before-places");
            if let (Some(architecture), Some(layers)) = (&settings.architecture, &settings.layers) {
                if enabled.contains(&ProjectRule::UndeclaredPlace) || enabled.contains(&ProjectRule::UndeclaredDirectory) {
                    let files = crate::timing::timed("collect-architecture-files", || collect_architecture_files(root, architecture, layers));
                    drafts.extend(crate::timing::timed("places", || judge_places(root, architecture, layers, &files, enabled, PlaceScope::Whole, None)));
                }
            }
            if let Some(definitions) = &settings.definitions {
                if wants_definitions(enabled) {
                    let failure = crate::timing::timed("failure-types", || failure_types_for(root, enabled, &definitions.tags));
                    let repo_defks = crate::timing::timed("defk-names", || defk_names_for(root, enabled));
                    let defks = repo_defks.all();
                    if enabled.contains(&ProjectRule::DefkCalledBare) {
                        report.notes.extend(path_dependencies::missing_notes(root, named));
                    }
                    let program_params = crate::timing::timed("program-params", || program_params_for(root, enabled, &defks));
                    let (program_fields, unread_fields) = crate::timing::timed("program-fields", || program_fields_for(root, enabled));
                    unread.extend(unread_fields);
                    let finder = defk_finder(root, repo_defks, settings, hy, named, batch_memo::Reads::Alone);
                    // The range walked (under the root plus the settings' include — also test dirs outside the root).
                    // If something is named, walk and judge only the files under it — the judgment is decided by one file (and the whole-repo tables), and the output is narrowed by the named path
                    // (the same predicate as main's project_results). Judging everything used 2.4 seconds of CPU in a one-file commit hook.
                    let files: Vec<SourceFile> = crate::timing::timed("walk-definition-files", || hy_files::walked(root, &settings.include, focus)
                        .into_iter()
                        .filter_map(|(rel, path)| {
                            is_bare_call_file(&rel, definitions)
                                .then_some(SourceFile { rel, path, language: Language::Hy })
                        })
                        .collect());
                    let judged: Vec<Result<Vec<Draft>, String>> = crate::timing::timed("definitions-judge", || files
                        .par_iter()
                        .map(|file| {
                            std::fs::read_to_string(&file.path)
                                .map(|source| {
                                    // A place only `[tool.doeff-linter.bare_calls]` adds is judged by DOEFF126 alone (the definition-style rules are not applied there).
                                    let only_bare_calls = is_bare_call_only_file(&file.rel, definitions);
                                    let mut found = Vec::new();
                                    if !only_bare_calls {
                                        found.extend(judge_definitions(file, &source, definitions, enabled, plain_callable_reasons(settings), hy.get(&file.rel)));
                                        found.extend(judge_smells(file, &source, settings, definitions, enabled, &failure));
                                        found.extend(judge_stale_branches(file, &source, definitions, enabled, &failure));
                                    }
                                    // A repo with no defk matches neither bare calls nor argument calls (the set is empty — a single-file run has a set of only the named modules,
                                    // so even if empty, other modules may have defks. Only a whole run is excluded here).
                                    if !defks.is_empty() {
                                        found.extend(judge_bare_calls(root, file, &source, definitions, enabled, &finder, &program_params, &program_fields));
                                    }
                                    if enabled.contains(&ProjectRule::EffectsDisagreeWithInference) && !only_bare_calls {
                                        found.extend(judge_effect_mismatches(file, &source, definitions, effect_world.as_ref()));
                                    }
                                    without_exempted(found, &layer_exemption(&file.path))
                                })
                                .map_err(|error| format!("{}: cannot read: {}", file.rel, error))
                        })
                        .collect());
                    unread.extend(finder.unread());
                    for result in judged {
                        match result {
                            Ok(found) => drafts.extend(found),
                            Err(error) => report.errors.push(error),
                        }
                    }
                }
            }
            crate::timing::mark("before-json");
            if let Some(architecture) = &settings.architecture {
                if enabled.contains(&ProjectRule::JsonValueOutsideWire) {
                    // Each file is judged from its own contents and the settings alone, and a finding outside the named paths is dropped before reporting (main's project_results),
                    // so a named run (the commit hook) reads only the named files instead of every Python and Hy file of the repo (about 3 CPU seconds in agora-controllers).
                    let json_files: Vec<SourceFile> = crate::timing::timed("json-value-files", || collect_json_value_files(root, focus));
                    crate::timing::count("json-value-files", "judged", json_files.len());
                    let judged: Vec<Result<Option<Draft>, String>> = crate::timing::timed("json-value-judge", || json_files
                        .par_iter()
                        .map(|file| {
                            std::fs::read_to_string(&file.path)
                                .map(|source| judge_json_value(file, &source, architecture, settings.layers.as_ref()))
                                .map_err(|error| format!("{}: cannot read: {}", file.rel, error))
                        })
                        .collect());
                    for result in judged {
                        match result {
                            Ok(found) => drafts.extend(found),
                            Err(error) => report.errors.push(error),
                        }
                    }
                }
            }
            if let Some(decl) = settings.architecture.as_ref().and_then(|a| a.handler_arguments.as_ref()).filter(|_| enabled.contains(&ProjectRule::HandlerArgumentHoldsState)) {
                let (classes, unread_classes) = crate::timing::timed("handler-argument-classes", || handler_arguments::class_index(root, None));
                unread.extend(unread_classes);
                let judged: Vec<Result<Vec<Draft>, String>> = handler_arguments::population(root, decl)
                    .par_iter()
                    .map(|(rel, path)| {
                        std::fs::read_to_string(path)
                            .map(|source| judge_handler_arguments(root, rel, &source, decl, &classes))
                            .map_err(|error| format!("{}: cannot read: {}", rel, error))
                    })
                    .collect();
                for result in judged {
                    match result {
                        Ok(found) => drafts.extend(found),
                        Err(error) => report.errors.push(error),
                    }
                }
            }
            crate::timing::mark("before-env");
            if let Some(env) = &settings.environment {
                if enabled.contains(&ProjectRule::EnvironmentName) {
                    for file in &env_files {
                        match std::fs::read_to_string(&file.path) {
                            Ok(source) => drafts.extend(judge_environment_names(file, &source, env, hy.get(&file.rel))),
                            Err(error) => report.errors.push(format!("{}: cannot read: {}", file.rel, error)),
                        }
                    }
                }
            }
            crate::timing::mark("before-sleep");
            if let Some(places) = settings.program_sleep.as_ref().filter(|_| enabled.contains(&ProjectRule::ProgramSleepsOnWallClock)) {
                let walk = SleepWalk { root, include: &settings.include, focus, label: "program-sleep" };
                for result in walk.judge(|rel| is_program_sleep_file(rel, places), judge_program_sleep) {
                    match result {
                        Ok(found) => drafts.extend(found),
                        Err(error) => report.errors.push(error),
                    }
                }
            }
            if let Some(places) = settings.test_sleep.as_ref().filter(|_| enabled.contains(&ProjectRule::TestSleepsOnWallClock)) {
                let walk = SleepWalk { root, include: &settings.include, focus, label: "test-sleep" };
                for result in walk.judge(|rel| is_test_sleep_file(rel, places), judge_test_sleep) {
                    match result {
                        Ok(found) => drafts.extend(found),
                        Err(error) => report.errors.push(error),
                    }
                }
            }
        }
        Target::Single { path, source } => {
            let (path, source) = (path.clone(), *source);
            let rel = relative_path(root, &path);
            plain_files = match (&settings.definitions, &rel) {
                (Some(definitions), Some(rel)) if language_of(&path) == Some(Language::Hy) && is_definition_file(rel, definitions) => {
                    vec![(SourceFile { rel: rel.clone(), path: root.join(rel), language: Language::Hy }, Some(source.to_string()))]
                }
                _ => Vec::new(),
            };
            semantic_files = match (&settings.layers, &rel) {
                (Some(layers), Some(rel)) => classify_layer_file(rel, layers)
                    .or_else(|| infer_layer_site(rel, source, layers))
                    .map(|(site, language)| {
                        let file = LayerFile { file: SourceFile { rel: rel.clone(), path: root.join(rel), language }, module: module_of(rel), site };
                        vec![(file, Some(source.to_string()))]
                    })
                    .unwrap_or_default(),
                _ => Vec::new(),
            };
            // Files inside the root give "root + path from the root", as in a whole run (to align the keys by which the editor replaces results).
            let path = rel.as_ref().map(|r| root.join(r)).unwrap_or(path);
            let wants_index = wants_raw
                || enabled.contains(&ProjectRule::EnvironmentName)
                || enabled.contains(&ProjectRule::ClassWithBehaviour)
                || enabled.contains(&ProjectRule::SemanticClassRole);
            let hy_file = match (language_of(&path), wants_index) {
                (Some(Language::Hy), true) => crate::timing::timed("single.index", || hy_index::index_stdin_source(root, &path, source, &raw).files.into_iter().next()),
                _ => None,
            };
            if let (Some(index), Some(rel)) = (&hy_file, &rel) {
                indexes.insert(rel.clone(), index.clone());
            }
            let effect_world = crate::timing::timed("effect-world", || rel.as_ref().and_then(|rel| effect_world_for(root, settings, enabled, Some((rel.as_str(), source)))));
            if let (Some(layers), Some(rel)) = (&settings.layers, &rel) {
                if let Some((site, language)) = classify_layer_file(rel, layers).or_else(|| infer_layer_site(rel, source, layers)) {
                    let file = LayerFile { file: SourceFile { rel: rel.clone(), path: path.clone(), language }, module: module_of(rel), site };
            // For import targets, judge only the modules the written file looks up (do not build a table that lines up all layer modules and infers the layer of files outside the locations from their contents).
                    let index = named_site_index(root, layers, Some(&file));
                    let judged = crate::timing::timed("single.layer-judge", || judge_layer_file(&file, source, layers, settings, enabled, &index, hy_file.as_ref()));
                    drafts.extend(judged.drafts);
                    if let (Some(translation), Some(world)) = (&settings.translation, &effect_world) {
                        if enabled.contains(&ProjectRule::TranslationEmitsIntent) && is_translation_file(&file, translation) {
                            drafts.extend(judge_translation_intents(&file, source, layers, translation, &index, world));
                        }
                        if let Some(decl) = lower_layer_decl(settings).filter(|_| enabled.contains(&ProjectRule::LowerLayerInDomain) && is_domain_file(&file, translation)) {
                            drafts.extend(judge_lower_layer_uses(&file, source, layers, translation, decl, world));
                        }
                    }
                    report.modules.extend(judged.summary);
                    report.errors.extend(judged.errors);
                    unread.extend(judged.unread.map(|reason| (file.file.path.clone(), reason)));
                }
            }
            // Also apply the allowlist rules (DOEFF106, 131) to Hy files outside the layer locations — the same judgment as the whole run's judge_unplaced_world,
            // for this one file (because a single-file run declares it judges these two). The index is only this file's, built above.
            if let (Some(architecture), Some(layers), Some(raw_spec), Some(rel)) =
                (&settings.architecture, &settings.layers, settings.raw.as_ref().filter(|r| r.world_modules.is_some()), &rel)
            {
                if classify_layer_file(rel, layers).or_else(|| infer_layer_site(rel, source, layers)).is_none() {
                    drafts.extend(judge_unplaced_world(root, architecture, raw_spec, &BTreeSet::new(), &indexes, enabled));
                }
            }
            if let (Some(architecture), Some(layers), Some(rel)) = (&settings.architecture, &settings.layers, &rel) {
                if is_architecture_file(rel, architecture, layers) {
                    let file = SourceFile { rel: rel.clone(), path: path.clone(), language: language_of(&path).unwrap_or(Language::Hy) };
                    drafts.extend(judge_places(root, architecture, layers, &[file], enabled, PlaceScope::Single, Some(source)));
                }
            }
            // The names of the definition-style rules are looked up by the walked range — even outside the root, a file under the settings' include dir has a relative path containing `..` (the same name as the whole run's
            // hy_files::walked).
            let definition_rel = rel.clone().or_else(|| hy_files::walked_rel(root, &settings.include, &path));
            if let (Some(definitions), Some(rel)) = (&settings.definitions, &definition_rel) {
                if wants_definitions(enabled)
                    && language_of(&path) == Some(Language::Hy)
                    && is_bare_call_file(rel, definitions)
                {
                    let file = SourceFile { rel: rel.clone(), path: path.clone(), language: Language::Hy };
                    // A place only `[tool.doeff-linter.bare_calls]` adds is judged by DOEFF126 alone (the definition-style rules are not applied there).
                    let only_bare_calls = is_bare_call_only_file(rel, definitions);
                    let mut found = Vec::new();
                    if !only_bare_calls {
                        found.extend(crate::timing::timed("single.definitions", || judge_definitions(&file, source, definitions, enabled, plain_callable_reasons(settings), hy_file.as_ref())));
                    }
                    // The repo's facts are built only from the files of modules the written file names (defk names, record fields — looked up by the name including the module, and
                    // the looked-up name is the written file's symbol resolved). Reverse dependencies — failure types (declared by a defeffect in another file) and Programs passed as arguments
                    // (passed by callers in other files) — are built only when looked up, and only from files that contain the looked-up name literally (`SpelledFailures`, `SpelledCallers` —
                    // both the declaration and the caller must contain the spelling of the looked-up name). A class's frozen-ness is decided by whether a class of the same name exists anywhere in the repo, so it is built from the whole repo when looked up (`Deferred`).
                    let (named_files, named_py_files) = if enabled.contains(&ProjectRule::DefkCalledBare) {
                        let hy = crate::timing::timed("named-files", || named_files_by_source_root(root, &file.rel, source, hy_files::by_module));
                        (hy, crate::timing::timed("named-py-files", || named_python_files(root, &file.rel, source, reads)))
                    } else {
                        (Vec::new(), Vec::new())
                    };
                    let failure = spelled_failures::SpelledFailures::new(root, enabled, &definitions.tags);
                    if !only_bare_calls {
                        found.extend(crate::timing::timed("single.smells", || judge_smells(&file, source, settings, definitions, enabled, &failure)));
                        found.extend(crate::timing::timed("single.stale-branches", || judge_stale_branches(&file, source, definitions, enabled, &failure)));
                    }
                    if enabled.contains(&ProjectRule::DefkCalledBare) {
                        let missing = || batch_memo::MemoKey::MissingDependencies { root: root.to_path_buf(), named: named.clone() };
                        report.notes.extend(reads.once(missing, || path_dependencies::missing_notes(root, named)));
                    }
                    let (program_fields, unread_fields) = crate::timing::timed("program-fields", || {
                        let files: Vec<(String, PathBuf)> = named_files.iter().chain(&named_py_files).cloned().collect();
                        program_fields_over(root, enabled, facts_cache::Reach::Named, &files, reads)
                    });
                    unread.extend(unread_fields);
                    let finder = crate::timing::timed("defk-finder-new", || defk_finder(root, repo_defks::RepoDefks::asked_for(root, reads), settings, &indexes, named, reads));
                    found.extend(crate::timing::timed("single.bare-calls", || judge_bare_calls(root, &file, source, definitions, enabled, &finder, &program_params, &program_fields)));
                    unread.extend(finder.unread());
                    if enabled.contains(&ProjectRule::EffectsDisagreeWithInference) && !only_bare_calls {
                        found.extend(crate::timing::timed("single.effect-mismatches", || judge_effect_mismatches(&file, source, definitions, effect_world.as_ref())));
                    }
                    // At the same single point as a whole run, drop the definition-style rules for definitions that the layer declaration excluded from the named module (#2913).
                    drafts.extend(without_exempted(found, &layer_exemption(&file.path)));
                }
            }
            if let (Some(architecture), Some(rel), Some(language)) = (&settings.architecture, &rel, language_of(&path)) {
                if enabled.contains(&ProjectRule::JsonValueOutsideWire) && is_json_value_file(rel) {
                    let file = SourceFile { rel: rel.clone(), path: path.clone(), language };
                    drafts.extend(judge_json_value(&file, source, architecture, settings.layers.as_ref()));
                }
            }
            if let (Some(architecture), Some(rel)) = (&settings.architecture, &rel) {
                let (words, calls) = retired_groups(architecture, enabled);
                let parts = retired::PartCalls::new(calls, &architecture.boundary_touches(), &raw.catalog);
                let (word_hits, call_hits) = crate::timing::timed("single.retired", || retired::judge(rel, source, words, calls, &parts));
                drafts.extend(retired_drafts(&path, source, word_hits, call_hits));
                if enabled.contains(&ProjectRule::UntypedStructuredValue) && architecture.typed_values.as_ref().is_some_and(|s| typed_values::wants(rel, s)) {
                    match typed_values::judge(rel, source) {
                        Ok(hits) => drafts.extend(typed_value_drafts(rel, &path, source, hits)),
                        Err(reason) => report.errors.push(format!("{}: cannot read the DOEFF144 judgment ({})", rel, reason)),
                    }
                }
                if let Some(selection) = architecture.record_stubs.as_ref().filter(|_| enabled.contains(&ProjectRule::RecordStubNotKwOnly)) {
                    if record_stubs::wants(rel, &path, selection) {
                        match record_stubs::judge_file(&path, source) {
                            Ok(found) => drafts.extend(record_stub_drafts(rel, &path, source, found)),
                            Err(reason) => report.errors.push(format!("{}: cannot read the DOEFF145 judgment ({})", rel, reason)),
                        }
                    } else if let Some((stub_rel, stub_path)) = record_stubs::stub_of_hy(rel, &path, selection) {
                        // The pre-save .hy is the stdin contents, the adjacent type declaration (.pyi) is read from disk, and the hit is reported at the .pyi path.
                        let judged = std::fs::read_to_string(&stub_path)
                            .map_err(|error| error.to_string())
                            .and_then(|stub| record_stubs::judge(source, &stub).map(|found| (stub, found)));
                        match judged {
                            Ok((stub, found)) => drafts.extend(record_stub_drafts(&stub_rel, &stub_path, &stub, found)),
                            Err(reason) => report.errors.push(format!("{}: cannot read the DOEFF145 judgment ({})", stub_rel, reason)),
                        }
                    }
                }
                if let Some(decl) = architecture.design_evidence.as_ref().filter(|_| enabled.contains(&ProjectRule::DesignEvidence)) {
                    // A .hy is judged with its stdin contents and the sibling evidence from disk; an evidence file is judged with its stdin contents against the sibling .hy
                    // from disk, and the hits are reported at the .hy.
                    let (judging, ledger_error) = crate::timing::timed("single.design-evidence.ledger", || design_evidence::Judging::load(root, decl));
                    report.errors.extend(ledger_error);
                    if design_evidence::wants(rel, decl) {
                        match crate::timing::timed("single.design-evidence", || judging.judge_module(rel, &path, source)) {
                            Ok(found) => drafts.extend(design_evidence_drafts(rel, &path, source, found)),
                            Err(reason) => report.errors.push(format!("{}: cannot read the DOEFF212 judgment ({})", rel, reason)),
                        }
                    } else if let Some((module_rel, module_path)) = design_evidence::module_of(rel, &path).filter(|(m, p)| design_evidence::wants(m, decl) && p.is_file()) {
                        match judging.judge_evidence(&module_rel, &module_path, source) {
                            Ok((module_source, found)) => drafts.extend(design_evidence_drafts(&module_rel, &module_path, &module_source, found)),
                            Err(reason) => report.errors.push(format!("{}: cannot read the DOEFF212 judgment ({})", module_rel, reason)),
                        }
                    }
                }
                if let Some(decl) = architecture.design_evidence.as_ref().filter(|_| enabled.contains(&ProjectRule::TypeSubstitute)) {
                    if type_substitutes::wants(rel, decl) {
                        let (counts, ledger_error) = type_substitutes::load(root, decl);
                        report.errors.extend(ledger_error);
                        match crate::timing::timed("single.type-substitutes", || type_substitutes::judge(rel, source, &counts)) {
                            Ok(excess) => drafts.extend(type_substitute_drafts(rel, &path, source, excess)),
                            Err(reason) => report.errors.push(format!("{}: cannot read the DOEFF213 judgment ({})", rel, reason)),
                        }
                    }
                }
                if let Some(decl) = architecture.design_evidence.as_ref().filter(|_| enabled.contains(&ProjectRule::LedgerGrew)) {
                    // A ledger, the approvals file, or architecture.hy: the guard reads them from disk (the stdin contents of a ledger are not judged).
                    let architecture_rel = declared_rel(root, &architecture.path);
                    if ledger_guard::reads(rel, &architecture_rel, decl) {
                        match crate::timing::timed("single.ledger-guard", || ledger_guard::judge(root, &architecture_rel, decl)) {
                            Ok(hits) => drafts.extend(ledger_guard_drafts(root, hits.into_iter().filter(|h| h.rel == *rel).collect())),
                            Err(reason) => report.errors.push(reason),
                        }
                    }
                }
            }
            if let (Some(env), Some(rel)) = (&settings.environment, &rel) {
                if enabled.contains(&ProjectRule::EnvironmentName) && is_environment_file(rel, env) {
                    if let Some(language) = language_of(&path) {
                        let file = SourceFile { rel: rel.clone(), path: path.clone(), language };
                        drafts.extend(crate::timing::timed("single.environment", || judge_environment_names(&file, source, env, hy_file.as_ref())));
                    }
                }
            }
            // The names are looked up by the walked range (the same as the definition-style rules — even outside the root, a file under the settings' include dir has a relative path containing `..`).
            let program_rel = rel.clone().or_else(|| hy_files::walked_rel(root, &settings.include, &path));
            if let (Some(places), Some(rel)) = (&settings.program_sleep, &program_rel) {
                if enabled.contains(&ProjectRule::ProgramSleepsOnWallClock) && is_program_sleep_file(rel, places) {
                    let file = SourceFile { rel: rel.clone(), path: path.clone(), language: Language::Hy };
                    drafts.extend(crate::timing::timed("single.program-sleep", || judge_program_sleep(&file, source)));
                }
            }
            if let (Some(places), Some(rel)) = (&settings.test_sleep, &program_rel) {
                if enabled.contains(&ProjectRule::TestSleepsOnWallClock) && is_test_sleep_file(rel, places) {
                    let file = SourceFile { rel: rel.clone(), path: path.clone(), language: Language::Hy };
                    drafts.extend(crate::timing::timed("single.test-sleep", || judge_test_sleep(&file, source)));
                }
            }
            if let (Some(decl), Some(rel)) = (settings.architecture.as_ref().and_then(|a| a.handler_arguments.as_ref()), &rel) {
                if enabled.contains(&ProjectRule::HandlerArgumentHoldsState) && handler_arguments::in_population(rel, decl) {
                    // A class's frozen-ness is looked up by name, and if a class of the same name that is not frozen exists anywhere in the repo, it is not frozen (a declaration in an unnamed file changes the answer), so
                    // it is built from the whole repo only when there are arguments judged by type and it is looked up (the index covers all Hy and Python files — 3000 facts). The classes of unchanged files are looked up by git's
                    // blob id and their contents are not read (`class_index_by_blobs`).
                    let classes = deferred::Deferred::new(|| crate::timing::timed("handler-argument-classes", || handler_arguments::class_index_by_blobs(root, Some((rel.as_str(), source)))));
                    drafts.extend(crate::timing::timed("single.handler-arguments", || judge_handler_arguments(root, rel, source, decl, &classes)));
                    unread.extend(classes.built().map(|(_, unread)| unread.clone()).unwrap_or_default());
                }
            }
            // Return the table built with the same root and the same overlay — the editor's headings and bindings (version 2) use it without rebuilding (it used to be built twice in one run, #1033).
            report.world = effect_world;
        }
    }
    if let (Some(semantic), Some(layers)) = (&settings.semantic, &settings.layers) {
        let wanted = [
            ProjectRule::SemanticBusinessDecision,
            ProjectRule::SemanticTransportKnowledge,
            ProjectRule::SemanticPlainCallable,
            ProjectRule::SemanticClassRole,
            ProjectRule::SemanticMixedConcerns,
        ]
            .iter()
            .any(|r| enabled.contains(r));
        if wanted {
            let plain = PlainCallableInput {
                files: plain_files,
                accepted: plain_callable_reasons(settings).to_vec(),
                rejected: settings.architecture.as_ref().map(|a| a.rejected_plain_callable_reasons.clone()).unwrap_or_default(),
                marker: settings.definitions.as_ref().map(|d| d.deff_reason_marker.clone()).unwrap_or_else(|| DEFAULT_REASON_MARKER.to_string()),
                tags: settings.definitions.as_ref().map(|d| d.tags.clone()),
                indexes: &indexes,
            };
            let (found, summary, errors, probes) =
                crate::timing::timed("semantic", || judge_semantic(root, semantic, layers, enabled, &semantic_files, semantic_mode, &plain));
            drafts.extend(found);
            report.errors.extend(errors);
            report.semantic = Some(summary);
            semantic_probes = probes;
        }
    }
    // Cleanup of the index (the whole repo's Hy, hundreds of MB) is done in another thread — it does not make the end of the run wait (0.07 seconds in a one-file commit hook).
    // If the process ends first, the OS takes care of the cleanup.
    crate::timing::mark("before-drop-index");
    crate::timing::timed("drop-index", || {
        std::thread::spawn(move || drop(indexes));
    });
    if judged_rules.contains(&ProjectRule::RegistryEntryStale) {
        let stale = crate::timing::timed("stale-registry", || stale_registry_drafts(root, settings, enabled, &registry, &drafts));
        drafts.extend(stale);
    }
    // The hits of the rules that were named and applied (lent) were used only for the judgment of 166 — findings of rules not in enable are not reported.
    drafts.retain(|draft| !lent.contains(&draft.rule));
    crate::timing::mark("before-labels");
    let labels = crate::timing::timed("labels", || {
        let load = || {
            let mut errors = Vec::new();
            let labels = judged_labels(root, settings, &mut errors);
            (labels, errors)
        };
        let (labels, errors) = reads.once(|| batch_memo::MemoKey::Labels { root: root.to_path_buf(), lists: settings.semantic.as_ref().map(|semantic| (semantic.false_positives.clone(), semantic.true_positives.clone())) }, load);
        report.errors.extend(errors);
        labels
    });
    let (findings, dropped, bare_call_hits) = crate::timing::timed("finish", || finish(drafts, settings, &registry, &labels.false_positives));
    report.findings = findings;
    if let Some(summary) = report.semantic.as_mut() {
        summary.false_positives = dropped;
        summary.labeled = labeled_summary(settings, &labels, &semantic_probes);
    }
    // Unreadable Hy files are reported regardless of the list of enabled rules (a missing violation is not silently hidden — DOEFF128).
    report.findings.extend(crate::timing::timed("unreadable-findings", || unreadable_findings(root, settings, &target)));
    report.judged = judged_rules;
    report.judged.insert(ProjectRule::UnreadableFile);
    (report, bare_call_hits, unread)
}

/// Reads the catalog (the bundled one plus the settings' additions). If an addition cannot be read, the reason is accumulated and only the bundled one is used for judging.
fn raw_settings(root: &Path, settings: &ProjectSettings, errors: &mut Vec<String>) -> RawSettings {
    let bundled = match RawCatalog::bundled() {
        Ok(catalog) => catalog,
        Err(reason) => {
            errors.push(format!("cannot read the catalog of raw side effects: {}", reason));
            let empty = RawCatalog { categories: Vec::new(), ignored: Vec::new(), exception_suffixes: Vec::new() };
            return RawSettings { catalog: empty, problems: Vec::new() };
        }
    };
    let extra = settings.raw.as_ref().and_then(|raw| raw.catalog_extra.as_ref());
    match extra {
        None => RawSettings { catalog: bundled, problems: Vec::new() },
        Some(extra) => {
            let parsed = std::fs::read_to_string(root.join(extra))
                .map_err(|e| e.to_string())
                .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).map_err(|e| e.to_string()));
            match parsed {
                Ok(value) => {
                    let (catalog, problems) = bundled.with_extra(&value);
                    errors.extend(problems.iter().map(|p| format!("raw_side_effects.catalog_extra: {}", p)));
                    RawSettings { catalog, problems }
                }
                Err(reason) => {
                    errors.push(format!("cannot read raw_side_effects.catalog_extra {}: {}", extra, reason));
                    RawSettings { catalog: bundled, problems: Vec::new() }
                }
            }
        }
    }
}

/// For a named run (focus), when every enabled rule is declared to be decided by the contents of one file and the settings alone (`ProjectRule::needs_whole_repo` is false, and it is not a rule that
/// asks Jev), the range to read (the named paths) — the commit hook's shape. The hits are decided by the contents of the named files alone,
/// and the output is narrowed by the named path, so the answer is the same without reading outside the named ones. None (read everything) if even one rule needs the whole repo.
/// Previously DOEFF106, 131 and 108 built the Hy index of the whole repo even in a named run, using 20-60 seconds of CPU and 0.8-1 GB for one file of agora-controllers.
fn file_local_scope<'a>(focus: Option<&'a [PathBuf]>, enabled: &BTreeSet<ProjectRule>) -> Option<&'a [PathBuf]> {
    focus.filter(|_| enabled.iter().all(|rule| reads_one_file(*rule)))
}

/// Whether a hit of the rule is decided by one file's contents and the settings alone — the rules a named run judges without reading the whole repo
/// (file_local_scope). The semantic rules build their questions from the named files only; DOEFF204 alone reads the raw side effects a class reaches through
/// calls into other files (the whole Hy index with the walk through calls, as DOEFF119).
fn reads_one_file(rule: ProjectRule) -> bool {
    !rule.needs_whole_repo() && rule != ProjectRule::SemanticClassRole
}

/// Pure: splits the enabled rules into those decided by the named files alone (a named run reads only those files) and those that need the whole repo or ask Jev
/// (one of them makes a named run build the Hy index of the whole repo — 2.35-2.69 GiB in agora-controllers, 2026-11).
pub fn split_for_named_run(enabled: &BTreeSet<ProjectRule>) -> (BTreeSet<ProjectRule>, BTreeSet<ProjectRule>) {
    enabled.iter().copied().partition(|rule| reads_one_file(*rule))
}

/// Turns unreadable Hy files into DOEFF128 violations (whole = read the Hy files that rules read, one after another; single file = only the pre-save contents).
fn unreadable_findings(root: &Path, settings: &ProjectSettings, target: &Target) -> Vec<Finding> {
    match target {
        Target::Single { path, source } => {
            let is_hy = language_of(path) == Some(Language::Hy);
            let rel = relative_path(root, path).unwrap_or_else(|| path.to_string_lossy().into_owned());
            if is_hy && is_judged_file(&rel, source, settings) {
                unreadable::finding(&rel, &root.join(&rel), source).into_iter().collect()
            } else {
                Vec::new()
            }
        }
        // Files in the walked range (under the root, and the settings' include) — the same list as the population of the definition rules. Each file is judged from its own contents alone, and a
        // finding outside the named paths is dropped before reporting (main's project_results), so a named run (the commit hook) reads and parses only the named files instead of every Hy file of the repo.
        Target::Whole { focus } => {
            let walked: Vec<(String, PathBuf)> = hy_files::walked(root, &settings.include, *focus);
            crate::timing::count("unreadable-findings", "files", walked.len());
            walked
                .par_iter()
                .filter_map(|(rel, path)| {
                    let source = std::fs::read_to_string(path).ok()?;
                    is_judged_file(rel, &source, settings).then(|| unreadable::finding(rel, path, &source)).flatten()
                })
                .collect()
        }
    }
}

/// Whether any rule reads the file (layer locations, the population of definition rules, test locations, the population of business names) — a file that no rule reads (such as an excerpt inside a
/// document) does not lose any violation even if unreadable, so it is not reported.
fn is_judged_file(rel: &str, source: &str, settings: &ProjectSettings) -> bool {
    let layered = settings.layers.as_ref().is_some_and(|layers| classify_layer_file(rel, layers).or_else(|| infer_layer_site(rel, source, layers)).is_some());
    let defined = settings.definitions.as_ref().is_some_and(|d| is_bare_call_file(rel, d));
    let named = settings.environment.as_ref().is_some_and(|env| is_environment_file(rel, env));
    let programs = settings.program_sleep.as_ref().is_some_and(|places| is_program_sleep_file(rel, places));
    let tests = settings.test_sleep.as_ref().is_some_and(|places| is_test_sleep_file(rel, places));
    layered || defined || named || programs || tests
}

/// The set of rules to judge (from the list of IDs with `enable` and `disable` expanded. None means all).
pub fn enabled_rules(enabled_ids: Option<&[String]>) -> BTreeSet<ProjectRule> {
    match enabled_ids {
        None => ProjectRule::ALL.iter().copied().collect(),
        Some(ids) => ids.iter().filter_map(|id| ProjectRule::parse(id)).collect(),
    }
}

#[cfg(test)]
mod judged_rules_tests {
    use super::json_value_places::is_json_value_dir;
    use super::*;

    #[test]
    fn a_single_file_run_does_not_judge_rules_judged_only_on_the_whole_repo() {
        // A single-file run does not judge rules judged only across the whole repo, such as DOEFF166 (registry lines that match nothing). A whole run
        // judges it, and a whole run with named paths judges everything except 166 (its hits may lie outside the named paths).
        let single = Target::Single { path: PathBuf::from("/repo/app/core/x.hy"), source: "" };
        let whole = Target::Whole { focus: None };
        let focus = [PathBuf::from("/repo/app/core/x.hy")];
        let named = Target::Whole { focus: Some(&focus) };
        assert!(!single.judges(ProjectRule::RegistryEntryStale));
        assert!(whole.judges(ProjectRule::RegistryEntryStale));
        assert!(!named.judges(ProjectRule::RegistryEntryStale));
        // Rules that walk the whole repo (DOEFF141, 162) are not judged in a single file. Rules that have a single-file branch (DOEFF101, 106, 110) are judged.
        for rule in [ProjectRule::BlindDefinitionReads, ProjectRule::EffectOutsideCensus, ProjectRule::VocabularyOutsideSinglePoint] {
            assert!(!single.judges(rule), "{}", rule.id());
            assert!(whole.judges(rule) && named.judges(rule), "{}", rule.id());
        }
        for rule in [ProjectRule::LayerImportDirection, ProjectRule::RawSideEffectDirect, ProjectRule::DefnForbidden] {
            assert!(single.judges(rule) && whole.judges(rule) && named.judges(rule), "{}", rule.id());
        }
        // A whole run judges all the enabled rules (a run with named paths excludes only 166).
        assert!(ProjectRule::ALL.iter().all(|rule| whole.judges(*rule)));
        let not_named: Vec<&str> = ProjectRule::ALL.iter().filter(|rule| !named.judges(**rule)).map(|rule| rule.id()).collect();
        assert_eq!(not_named, vec!["DOEFF166"]);
    }

    #[test]
    fn the_report_names_only_judged_rules_and_runs_nothing_else_on_a_single_file() {
        // A single-file run's report does not put in judged the rules that are enabled but not judged on a single file, and does include DOEFF128, which is emitted regardless of the enabled rules.
        let root = tempfile::TempDir::new().unwrap();
        let settings = ProjectSettings::default();
        let enabled: BTreeSet<ProjectRule> = [ProjectRule::RegistryEntryStale, ProjectRule::DefnForbidden].into_iter().collect();
        let path = root.path().join("x.hy");
        let (single, _) = run(root.path(), &settings, &enabled, Target::Single { path, source: "(defn f [] 1)\n" });
        assert_eq!(single.judged, [ProjectRule::UnreadableFile, ProjectRule::DefnForbidden].into_iter().collect::<BTreeSet<_>>());
        assert!(single.findings.iter().all(|f| single.judged.contains(&f.rule)), "{:?}", single.findings);
        let (whole, _) = run(root.path(), &settings, &enabled, Target::Whole { focus: None });
        assert_eq!(
            whole.judged,
            [ProjectRule::UnreadableFile, ProjectRule::DefnForbidden, ProjectRule::RegistryEntryStale].into_iter().collect::<BTreeSet<_>>()
        );
    }

    #[test]
    fn named_site_index_without_own_matches_whole_table_for_inferred_import_target() {
        let dir = tempfile::TempDir::new().unwrap();
        let root = dir.path();
        let arch_path = root.join("architecture.hy");
        std::fs::write(
            &arch_path,
            "(defarchitecture sample\n  :root \"app\"\n  :layers [(layer core :roles [judgment] :imports [core])\n           (layer entry :roles [entry] :imports [core entry])])\n(defservice billing \"Billing\" {:layers [core entry]})\n",
        )
        .unwrap();
        let write = |rel: &str, text: &str| {
            let path = root.join(rel);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, text).unwrap();
            path
        };
        let core_source = "(val MODULE-TAGS {:context \"billing\" :role \"judgment\"})\n(import app.core.entry_mod [RUN])\n";
        let core_path = write("app/billing/core/service.hy", core_source);
        // Layer-first path (`app/core/...`) does not match `app/*/core`, so `infer_layer_site` infers `entry` from `:role "entry"`.
        let inferred_path = write("app/core/entry_mod.hy", "(val MODULE-TAGS {:context \"billing\" :role \"entry\"})\n(val RUN 1)\n");
        let _unrelated_path = write("app/core/unrelated.hy", "(val MODULE-TAGS {:context \"billing\" :role \"entry\"})\n(val OTHER 2)\n");

        let arch = architecture::Architecture::load(&arch_path, root).unwrap();
        let settings = crate::config::Config::default().project_settings_with(Some(arch)).unwrap();
        let layers = settings.layers.as_ref().unwrap();
        let enabled: BTreeSet<ProjectRule> = [ProjectRule::LayerImportDirection].into_iter().collect();

        // Scoped collection reads only the named path and still infers the layer of a file outside declared places.
        let scoped_core = collect_layer_files(root, layers, Some(&[core_path.clone()]));
        assert_eq!(scoped_core.iter().map(|f| f.file.rel.as_str()).collect::<Vec<_>>(), vec!["app/billing/core/service.hy"]);
        let scoped_inferred = collect_layer_files(root, layers, Some(&[inferred_path.clone()]));
        assert_eq!(scoped_inferred.iter().map(|f| f.file.rel.as_str()).collect::<Vec<_>>(), vec!["app/core/entry_mod.hy"]);
        assert!(scoped_inferred[0].site.by_tags);
        assert_eq!(layers.layers[scoped_inferred[0].site.layer.0].name, "entry");

        // Judging DOEFF101 (core -> inferred entry) with `named_site_index(..., None)` matches the whole layer table.
        let whole_files = collect_layer_files(root, layers, None);
        let whole_index = SiteIndex::whole(whole_files.iter().map(|f| (f.module.clone(), f.site.clone())));
        let named_index = named_site_index(root, layers, None);
        let summary = |index: &SiteIndex<'_>| -> Vec<(ProjectRule, String, Option<String>)> {
            judge_layer_file(&scoped_core[0], core_source, layers, &settings, &enabled, index, None)
                .drafts
                .into_iter()
                .map(|d| (d.rule, d.rel, d.detail))
                .collect()
        };
        let expected = summary(&whole_index);
        assert!(!expected.is_empty() && expected.iter().all(|(rule, _, _)| *rule == ProjectRule::LayerImportDirection), "{expected:?}");
        assert_eq!(summary(&named_index), expected);
    }

    #[test]
    fn collect_json_value_files_prunes_skipped_and_hidden_dirs_in_focus() {
        let dir = tempfile::TempDir::new().unwrap();
        let root = dir.path();
        for rel in ["app/ok.hy", "app/.hidden_file.hy", "app/.hidden/skip.hy", "app/node_modules/skip.py"] {
            let path = root.join(rel);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, "").unwrap();
        }
        let whole: Vec<String> = collect_json_value_files(root, None).into_iter().map(|f| f.rel).collect();
        assert_eq!(whole, vec!["app/.hidden_file.hy", "app/ok.hy"]);
        let skipped = [root.join("app/.hidden"), root.join("app/.hidden/skip.hy"), root.join("app/node_modules"), root.join("app/node_modules/skip.py")];
        assert!(named_walk::starts(root, Some(&skipped), is_json_value_dir).is_empty());
        assert!(collect_json_value_files(root, Some(&skipped)).is_empty());
        let focused = [root.join("app/.hidden_file.hy"), root.join("app/ok.hy"), root.join("app/.hidden")];
        assert_eq!(collect_json_value_files(root, Some(&focused)).into_iter().map(|f| f.rel).collect::<Vec<_>>(), whole);
    }
}
