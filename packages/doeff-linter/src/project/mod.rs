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
mod bare_call_judge;
mod definition_graph;
mod definition_judge;
mod draft;
mod effect_mismatches;
mod effect_names;
mod environment_names;
mod graph_reach;
mod hy_index_read;
mod json_value_files;
mod json_value_places;
mod layer_exemption;
mod layer_files;
mod layer_judge;
mod lower_layer_uses;
mod place_verdict;
mod production_reach;
mod raw_evidence;
mod reason_comment;
mod registry_rules;
mod semantic_judge;
mod semantic_labels;
mod service_tests;
mod sleep_walk;
mod source_files;
mod test_reach;
mod translation_intents;
mod unused_dependencies;
mod world_handler_places;

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};

use bare_call_judge::{defk_finder, judge_bare_calls};
use bare_calls::{program_fields_for, program_fields_over};
use definition_graph::{DefinitionGraph, definition_graph};
use definition_judge::{is_bare_call_file, is_bare_call_only_file, is_definition_file, is_program_sleep_file, judge_definitions, judge_smells, judge_stale_branches};
use design_evidence::design_evidence_drafts;
use doeff_indexer::hy_index::{self, Definition, DefinitionKind, HyFileIndex, RawCatalog, RawCategory, RawSettings};
use draft::Draft;
use effect_mismatches::judge_effect_mismatches;
use effect_names::EffectNames;
use environment_names::judge_environment_names;
use explain::{Explain, Narrator, Placement};
use facts::{Language, Misread, language_of, read_facts};
use graph_reach::forward_edges;
use handler_arguments::judge_handler_arguments;
use hy_index_read::cached_hy_files;
use invariants::judge_service_invariants;
use json_value_files::{collect_json_value_files, is_json_value_file};
use json_value_places::judge_json_value;
use law::LawSpec;
use layer_exemption::{layer_exemption, without_exempted};
use layer_files::{LayerFile, SiteIndex, classify_layer_file, collect_layer_files, infer_layer_site, named_site_index};
use layer_judge::LayerJudge;
use layers::LayerSettings;
use ledger_guard::ledger_guard_drafts;
use lower_layer_uses::judge_lower_layer_uses;
use named_modules::{named_files_by_source_root, named_python_files};
use names::{hy_mangle, module_of};
use param_calls::program_params_for;
use paths::matches_place;
use place_verdict::{PlaceVerdict, place_verdict};
use production_reach::{production_entry_roots, reached_from};
use program_sleep::judge_program_sleep;
use raw_evidence::{boundary_allows, judge_unplaced_world};
use rayon::prelude::*;
use reason_comment::DEFAULT_REASON_MARKER;
use record_stubs::record_stub_drafts;
use record_waits::judge_record_waits;
use registry::Registry;
use registry_rules::{judged_rules_of, rules_named_by_registry};
use repo_defks::defk_names_for;
use retired::{judge_retired_files, retired_drafts, retired_groups};
use rule::ProjectRule;
use semantic_judge::{PlainCallableInput, SemanticProbe, judge_semantic};
use semantic_labels::{JudgedLabels, judged_labels};
use service_tests::{judge_clause_coverage, judge_counterexample_coverage, judge_untested_services};
use settings::{ProjectSettings, TestSleepSettings};
use sleep_walk::SleepWalk;
use smells::failure_types_for;
use source_files::{SourceFile, collect_architecture_files, collect_environment_files, collect_world_handler_place_files, is_architecture_file, is_environment_file};
use system_access::judge_system_access;
use system_decls::judge_service_systems;
use test_reach::{judge_contract_tests, judge_test_kinds};
use test_sleep::judge_test_sleep;
use timed_refetch::judge_timed_refetch;
use translation_intents::judge_translation_intents;
use type_substitutes::type_substitute_drafts;
use typed_values::typed_value_drafts;
use unused_dependencies::judge_unused_dependencies;
use walkdir::WalkDir;
use world_handler_places::judge_world_handler_places;

use crate::models::Severity;
use crate::path_dep_flag::PathDependencyDirs;
use crate::position::{LineIndex, Position, Range};
use crate::python_syntax::{Unreadable, text_in};
use crate::unread::Unread;

// The definition of the path helpers is in paths.rs. The names read by outside crates (tests) are kept, and modules inside project read paths directly (#2119).
pub use paths::{declared_rel, glob_matches, relative_path};
// The definition of the diagnostic types is in report.rs, and the kinds of DOEFF137 hits are in contract_breach.rs. The names read by outside crates (main.rs, tests) are kept, and modules
// inside project and editor.rs read the defining modules directly (re-reading through mod.rs makes a dependency cycle — #2121).
pub use contract_breach::ContractTestBreach;
pub use report::{Finding, FindingOrigin, ModuleSummary, ProjectReport, Standing};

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

/// Whether the path is inside the range to read (file_local_scope — None = everything).
fn in_scope(path: &Path, scope: Option<&[PathBuf]>) -> bool {
    scope.is_none_or(|only| only.iter().any(|p| path.starts_with(p)))
}

/// The Hy index of a whole run (path from the repo root -> file index). When evidence through calls (DOEFF107) is needed, the whole root is indexed;
/// otherwise only the files to be judged are indexed. If a read range (scope) exists, only the files in it are read, without going through the cache — following calls
/// crosses files so it is not done (only a run of rules decided by one file has a range). The cache is not used because rewriting the cache would treat files not in the passed
/// set of files as vanished and delete the index placed by a whole run.
#[allow(clippy::too_many_arguments)]
fn whole_hy_index(
    root: &Path,
    settings: &ProjectSettings,
    enabled: &BTreeSet<ProjectRule>,
    raw: &RawSettings,
    layer_files: &[LayerFile],
    world_place_files: &[(String, SourceFile)],
    env_files: &[SourceFile],
    wants_raw: bool,
    scope: Option<&[PathBuf]>,
) -> HashMap<String, HyFileIndex> {
    let wants_env = enabled.contains(&ProjectRule::EnvironmentName) && settings.environment.is_some();
    // DOEFF119 looks at the raw side effects (also through calls) of classes in business files, so it builds the whole index.
    let wants_classes = (enabled.contains(&ProjectRule::ClassWithBehaviour) || enabled.contains(&ProjectRule::SemanticClassRole)) && settings.definitions.is_some();
    // DOEFF133 uses the whole index including test files, and follows definitions from tests.
    // A repo that has an allowlist applies DOEFF106, 131 also to files outside the layer locations (#1147), so it builds the whole index.
    // DOEFF136 checks whether a deftest of a simulated environment reaches a definition in a service's entry layer.
    let wants_tests = ((enabled.contains(&ProjectRule::BusinessEffectFake)
        || enabled.contains(&ProjectRule::StaleCounterexampleRow)
        || enabled.contains(&ProjectRule::TestOnlyFake)
        || enabled.contains(&ProjectRule::IntentAnswererNotTranslation)
        || enabled.contains(&ProjectRule::ServiceWithoutCounterexample)
        || enabled.contains(&ProjectRule::ClauseWithoutCounterexample)
        || enabled.contains(&ProjectRule::IntentEffectUncovered)
        || enabled.contains(&ProjectRule::IntentFakedInVerification)
        || enabled.contains(&ProjectRule::AssemblyShapeBroken)
        || enabled.contains(&ProjectRule::AssemblyAnswerMisplaced))
        && settings.architecture.as_ref().is_some_and(|a| a.business_fakes.is_some()))
        || ((enabled.contains(&ProjectRule::TestKindMismatch) || enabled.contains(&ProjectRule::WorldHandlerWithoutContractTest))
            && settings.architecture.as_ref().is_some_and(|a| a.edge_mark.is_some()))
        || (enabled.contains(&ProjectRule::ServiceUntestedOnSim) && settings.architecture.as_ref().is_some_and(|a| a.verification_environment.is_some()))
        || (enabled.contains(&ProjectRule::ServiceInvariantsMissing) && settings.architecture.is_some())
        || (enabled.contains(&ProjectRule::ServiceSystemMissing) && settings.architecture.is_some())
        || (enabled.contains(&ProjectRule::SystemAccessUnwritten) && settings.architecture.as_ref().is_some_and(|a| a.outside_writers.is_some()))
        || (settings.raw.as_ref().is_some_and(|r| r.world_modules.is_some())
            && (enabled.contains(&ProjectRule::RawSideEffectDirect) || enabled.contains(&ProjectRule::WorldHandlerNamedOutsideList)));
    if !(wants_raw && settings.raw.is_some()) && !wants_env && !wants_classes && !wants_tests {
        return HashMap::new();
    }
    // The same construction as hy_index::index_root / index_paths (read each file in the collected order and annotate raw side effects) — except that the per-file read is
    // drawn from the cache (cached_hy_files). The walk through calls is built every time because its answer changes with the contents of other files and the catalog.
    let (paths, via) = if (enabled.contains(&ProjectRule::RawSideEffectVia) && settings.raw.is_some()) || wants_classes || wants_tests {
        (crate::timing::timed("hy-index.collect", || hy_files::walked(root, &[], scope).into_iter().map(|(_, path)| path).collect()), true)
    } else {
        let paths: BTreeSet<PathBuf> = layer_files
            .iter()
            .map(|f| &f.file)
            .chain(world_place_files.iter().map(|(_, f)| f))
            .chain(env_files.iter())
            .filter(|f| f.language == Language::Hy)
            .map(|f| f.path.clone())
            .collect();
        (paths.into_iter().collect::<Vec<_>>(), false)
    };
    let mut files = match scope {
        Some(_) => crate::timing::timed("hy-index.read-scoped", || {
            paths.iter().filter(|path| in_scope(path, scope)).map(|path| hy_index::index_file(root, path)).collect()
        }),
        None => crate::timing::timed("hy-index.read", || cached_hy_files(root, &paths, &raw.catalog)),
    };
    // The walk through calls does not enter definitions declared to bear real I/O (:world-handlers) — the raw side effects beyond them are that definition's responsibility, and
    // there is no point counting that callers reach them (all 39 cases of DOEFF107 were this shape).
    let stops: BTreeSet<String> = settings.architecture.as_ref().map(|a| a.world_definition_targets().into_keys().collect()).unwrap_or_default();
    if scope.is_some() {
        crate::timing::timed("hy-index.annotate", || hy_index::annotate_raw(&mut files, &raw.catalog, hy_index::ViaTrace::Skip));
    } else if via {
        crate::timing::timed("hy-index.annotate", || hy_index::annotate_via(&mut files, &stops));
    }
    if crate::timing::enabled() {
        hy_index_census(&files);
    }
    files.into_iter().filter_map(|file| relative_path(root, Path::new(&file.path)).map(|rel| (rel, file))).collect()
}

/// The timing instrument's count of what the whole-repo Hy index holds (rows and heap bytes per part), to see which part of the index fills the memory.
fn hy_index_census(files: &[HyFileIndex]) {
    use doeff_indexer::hy_index::{Call, Import, RawEvidence, RawStep, Reference};
    let text = |s: &String| s.capacity();
    let maybe = |s: &Option<String>| s.as_ref().map_or(0, String::capacity);
    let evidence = |e: &RawEvidence| std::mem::size_of::<RawEvidence>() + e.name.capacity() + e.path.capacity();
    let step = |s: &RawStep| std::mem::size_of::<RawStep>() + s.path.capacity() + s.name.capacity();
    let (mut definitions, mut references, mut calls, mut imports, mut via) = (0, 0, 0, 0, 0);
    let (mut definition_bytes, mut reference_bytes, mut target_bytes, mut call_bytes, mut raw_bytes) = (0, 0, 0, 0, 0);
    for file in files {
        definitions += file.definitions.len();
        references += file.references.len();
        calls += file.calls.len();
        imports += file.imports.len();
        for d in &file.definitions {
            definition_bytes += std::mem::size_of::<Definition>()
                + text(&d.name)
                + text(&d.mangled)
                + text(&d.qualified_name)
                + maybe(&d.container)
                + maybe(&d.docstring)
                + d.params.iter().chain(&d.bases).chain(&d.decorators).map(text).sum::<usize>()
                + d.contracts.iter().map(|c| c.text.capacity()).sum::<usize>();
            via += d.raw.via.len();
            raw_bytes += d.raw.direct.iter().map(evidence).sum::<usize>()
                + d.raw.via.iter().map(|v| evidence(&v.evidence) + v.through.iter().map(step).sum::<usize>()).sum::<usize>();
        }
        for r in &file.references {
            reference_bytes += std::mem::size_of::<Reference>() + text(&r.name) + text(&r.mangled) + maybe(&r.qualifier);
            target_bytes += maybe(&r.target);
        }
        for c in &file.calls {
            call_bytes += std::mem::size_of::<Call>()
                + text(&c.callee)
                + text(&c.mangled)
                + maybe(&c.qualifier)
                + c.keywords.iter().map(text).sum::<usize>()
                + c.arguments.capacity() * 32;
            target_bytes += maybe(&c.target);
        }
        call_bytes += file.imports.len() * std::mem::size_of::<Import>();
    }
    let mib = |bytes: usize| bytes >> 20;
    crate::timing::count("hy-index.census", "files", files.len());
    crate::timing::count("hy-index.census", "definitions", definitions);
    crate::timing::count("hy-index.census", "references", references);
    crate::timing::count("hy-index.census", "calls", calls);
    crate::timing::count("hy-index.census", "imports", imports);
    crate::timing::count("hy-index.census", "raw_via", via);
    crate::timing::count("hy-index.census", "definition_mib", mib(definition_bytes));
    crate::timing::count("hy-index.census", "reference_mib", mib(reference_bytes));
    crate::timing::count("hy-index.census", "target_mib", mib(target_bytes));
    crate::timing::count("hy-index.census", "call_mib", mib(call_bytes));
    crate::timing::count("hy-index.census", "raw_mib", mib(raw_bytes));
}

/// The result of judging one layer module (draft violations, one row of the map, the reason it could not be read, and the pairs that read another service).
#[derive(Default)]
struct LayerJudgement {
    drafts: Vec<Draft>,
    summary: Option<ModuleSummary>,
    errors: Vec<String>,
    /// Why the file could not be read, if it could not.
    unread: Option<Unreadable>,
    /// (this file's service, the service of the import target) — to find declared but unused dependencies (DOEFF117).
    crossings: Vec<(String, String)>,
}

/// Judges one layer module (draft violations, one row of the map, the reason it could not be read).
fn judge_layer_file(
    file: &LayerFile,
    source: &str,
    layers: &LayerSettings,
    settings: &ProjectSettings,
    enabled: &BTreeSet<ProjectRule>,
    index: &SiteIndex<'_>,
    hy_file: Option<&HyFileIndex>,
) -> LayerJudgement {
    let facts = read_facts(file.file.language, source, &file.module, &layers.tags);
    let mut errors = Vec::new();
    let mut unread = None;
    for misread in facts.errors.iter() {
        match misread {
            Misread::Unclosed(places) => errors.push(format!("{}: there are {} places where a parenthesis or string is not closed", file.file.rel, places)),
            Misread::NoTree(reason) => unread = Some(reason.clone()),
        }
    }
    let lines = LineIndex::new(source);
    let spec = &layers.layers[file.site.layer.0];
    let mut roles: Vec<String> = Vec::new();
    for tags in facts.tag_sets() {
        if let Some(role) = tags.role.clone().filter(|r| !r.is_empty() && !roles.contains(r)) {
            roles.push(role);
        }
    }
    let placement = Placement { layer: file.site.layer, dir: file.site.dir.clone(), service: file.site.service.clone(), roles, by_tags: file.site.by_tags };
    let contexts: Vec<String> = facts.tag_sets().into_iter().filter_map(|t| t.context.clone()).filter(|c| !c.is_empty()).collect();
    let narrator = Narrator { layers: Some(layers), raw: settings.raw.as_ref() };
    let layer_reason = narrator.layer_reason(&placement);
    let judge = LayerJudge { file, source, lines: &lines, layers, layer: file.site.layer, placement };
    let mut drafts = Vec::new();
    if enabled.contains(&ProjectRule::ModuleDeclaresTags) {
        drafts.extend(judge.declares_tags(&facts));
    }
    if enabled.contains(&ProjectRule::RoleMatchesLayer) {
        drafts.extend(judge.role_matches_layer(&facts));
    }
    if enabled.contains(&ProjectRule::LayerTypesOnly) && spec.types_only {
        drafts.extend(judge.types_only(&facts));
    }
    if enabled.contains(&ProjectRule::LayerForbiddenModule) {
        drafts.extend(judge.forbidden_modules(&facts));
    }
    if enabled.contains(&ProjectRule::LayerImportDirection) {
        drafts.extend(judge.import_direction(&facts, index));
    }
    // DOEFF169: all Hy files in the layer locations (no settings needed — a match clause that never matches).
    if enabled.contains(&ProjectRule::MatchFieldHyphen) && file.file.language == Language::Hy {
        drafts.extend(judge.match_field_hyphens());
    }
    // DOEFF170, 171: Hy and Python files of layers that pass values by type only (architecture.hy's layer :wire-free True — agora's core)
    // (the Python fields are #2203 — a mapping in a .py dataclass field was silently missed).
    let wire_free_rules = [ProjectRule::WireInWireFreeLayer, ProjectRule::BareMapInWireFreeLayer];
    if spec.wire_free && wire_free_rules.iter().any(|r| enabled.contains(r)) {
        drafts.extend(judge.wire_free(enabled));
    }
    // DOEFF172: smell of where mappings are placed — all Hy and Python files in the layer locations (fields only outside the layers that pass values by type only — those are DOEFF171, (2) of #2143).
    if enabled.contains(&ProjectRule::DictOutsideItsPlace) {
        drafts.extend(judge.dict_smells(!spec.wire_free));
    }
    // DOEFF168: only Hy files of layers in the declaration's :layers (business layers — locations whose layer is unknown are outside the layer rules).
    if let Some(decl) = settings.architecture.as_ref().and_then(|a| a.environment_branches.as_ref()) {
        if enabled.contains(&ProjectRule::EnvironmentBranch) && file.file.language == Language::Hy && decl.layers.contains(&spec.name) {
            drafts.extend(judge.environment_branches(decl));
        }
    }
    let mut crossings = Vec::new();
    if let Some(architecture) = &settings.architecture {
        // Finding the service of each import looks its file up on disk: it is not done in a run where no rule asks for it (the land gate's DOEFF126 run).
        if [ProjectRule::ServiceDependency, ProjectRule::UnusedDependency].iter().any(|rule| enabled.contains(rule)) {
            let (found, crossed) = judge.service_dependencies(
                &facts,
                index,
                architecture,
                enabled.contains(&ProjectRule::ServiceDependency),
                enabled.contains(&ProjectRule::LayerImportDirection),
            );
            drafts.extend(found);
            crossings = crossed;
        }
        if enabled.contains(&ProjectRule::PlacedDependency) {
            drafts.extend(judge.placed_dependencies(&facts, index, architecture));
        }
        if enabled.contains(&ProjectRule::ContextMatchesService) {
            // For a service whose name differs from its dir via :dir (compartments hidden in a dir starting with _ — doeff's ADR-DOE-API-001 R15), :context is checked against
            // the service's name, not the dir.
            let declared = judge.placement.service.as_deref().and_then(|s| architecture.service_by_dir(s));
            let shared = settings::ServiceSettings {
                shared: architecture.shared.iter().cloned().collect(),
                guarded: BTreeSet::new(),
                open: BTreeSet::new(),
                exceptions: BTreeSet::new(),
                check_context: true,
            };
            if let Some(mut draft) = judge.context_matches_service(&facts, &contexts, &shared, declared.map(|s| s.name.as_str())) {
                if declared.is_some() {
                    draft.base = Severity::Warning;
                }
                drafts.push(draft);
            }
        }
    }
    if let Some(services) = &settings.services {
        if enabled.contains(&ProjectRule::ServiceBoundary) {
            drafts.extend(judge.service_boundary(&facts, index, services));
        }
        if enabled.contains(&ProjectRule::ContextMatchesService) && services.check_context {
            drafts.extend(judge.context_matches_service(&facts, &contexts, services, None));
        }
    }
    if let (Some(raw), Some(hy_file)) = (&settings.raw, hy_file) {
        // In a repo that has an allowlist, only the modules of the allowlist's definitions are allowed (not allowed by layer).
        let allowed_here = match &raw.world_modules {
            Some(modules) => modules.contains(&architecture::mangle_dotted(&file.module)),
            None => raw.allowed.contains(&file.site.layer),
        };
        if !allowed_here {
            if enabled.contains(&ProjectRule::RawSideEffectDirect) {
                drafts.extend(judge.raw_direct(hy_file, raw, &file.module));
            }
            if enabled.contains(&ProjectRule::RawSideEffectVia) {
                drafts.extend(judge.raw_via(hy_file));
            }
        }
    }
    // Reading environment variables in Python files — for `.py` outside the Hy index too, the same single allowance judgment as the Hy branch is used.
    if let (Some(raw), Language::Python, true) = (&settings.raw, file.file.language, enabled.contains(&ProjectRule::RawSideEffectDirect)) {
        let allowed_here = match &raw.world_modules {
            Some(modules) => modules.contains(&architecture::mangle_dotted(&file.module)),
            None => raw.allowed.contains(&file.site.layer),
        };
        if !allowed_here && !boundary_allows(raw, &file.module, RawCategory::Env) {
            drafts.extend(judge.python_env_direct(raw));
        }
    }
    if let (Some(architecture), Some(hy_file)) = (&settings.architecture, hy_file) {
        if enabled.contains(&ProjectRule::WorldHandlerNamedOutsideList) && !architecture.world_handlers.is_empty() {
            drafts.extend(judge.world_handler_named(hy_file, architecture));
        }
    }
    let tags = facts.summary_tags();
    let summary = ModuleSummary {
        path: file.file.path.clone(),
        rel: file.file.rel.clone(),
        layer: Some(spec.name.clone()),
        context: tags.and_then(|t| t.context.clone()),
        role: tags.and_then(|t| t.role.clone()),
        service: file.site.service.clone(),
        layer_reason: Some(layer_reason),
    };
    LayerJudgement { drafts, summary: Some(summary), errors, unread, crossings }
}

/// Whole run or single file (DOEFF115's dir notice is emitted once per dir in a whole run, and on that file in a single-file run).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PlaceScope {
    Whole,
    Single,
}

/// DOEFF114, 115: checks modules under root against architecture.hy's declarations. In a whole run, 115 is emitted only once per dir, at the first file.
fn judge_places(
    root: &Path,
    architecture: &architecture::Architecture,
    layers: &LayerSettings,
    files: &[SourceFile],
    enabled: &BTreeSet<ProjectRule>,
    scope: PlaceScope,
    single_source: Option<&str>,
) -> Vec<Draft> {
    let _ = root;
    let mut drafts = Vec::new();
    // Proposed destination: the service from the :context tag (`-` becomes `_`), the layer from the layer inferred from the :role tag, or, if it cannot be inferred, the layer name of the current path segment.
    let destination = |file: &SourceFile| -> String {
        let source = match single_source {
            Some(text) => Some(text.to_string()),
            None => std::fs::read_to_string(&file.path).ok(),
        }
        .unwrap_or_default();
        let facts = read_facts(file.language, &source, &module_of(&file.rel), &layers.tags);
        let service = facts
            .tag_sets()
            .iter()
            .find_map(|t| t.context.clone().filter(|c| !c.is_empty()))
            .map(|c| c.replace('-', "_"))
            .unwrap_or_else(|| "<service>".to_string());
        let parts: Vec<&str> = file.rel.split('/').collect();
        let by_path = layers.layers.iter().find(|l| parts[..parts.len().saturating_sub(1)].contains(&l.name.as_str())).map(|l| l.name.clone());
        // The layer, if exactly one layer allows all the :role tags.
        let roles: Vec<String> = facts.tag_sets().iter().filter_map(|t| t.role.clone()).filter(|r| !r.is_empty()).collect();
        let by_roles = || {
            let fitting: Vec<&layers::LayerSpec> = layers
                .layers
                .iter()
                .filter(|l| !roles.is_empty() && roles.iter().all(|role| l.roles.as_ref().is_some_and(|allowed| allowed.contains(role))))
                .collect();
            match fitting.as_slice() {
                [only] => Some(only.name.clone()),
                _ => None,
            }
        };
        // The layer is inferred from the definition's :role (DOEFF114 is emitted because the location is wrong — the current path segment cannot be the proposal), and only when it cannot be inferred, the layer name of the path segment.
        let layer = by_roles().or(by_path).unwrap_or_else(|| "<layer>".to_string());
        let name = parts.last().copied().unwrap_or("");
        let root_dir = layers::normalize_dir(&architecture.root);
        match architecture.foundation.as_deref() == Some(layer.as_str()) {
            true => format!("{}/{}/{}", root_dir, layer, name),
            false => format!("{}/{}/{}/{}", root_dir, service, layer, name),
        }
    };
    let mut reported_dirs = BTreeSet::new();
    for file in files {
        let draft = |rule: ProjectRule, range: Range, message: String, detail: Option<String>, explain: Explain, rel: String| Draft {
            rule,
            layer: None,
            rel,
            path: file.path.clone(),
            range,
            message,
            detail,
            base: Severity::Error,
            explain,
        };
        match place_verdict(&file.rel, architecture) {
            PlaceVerdict::Declared => {}
            PlaceVerdict::UndeclaredPlace(problem) => {
                if enabled.contains(&ProjectRule::UndeclaredPlace) {
                    drafts.push(draft(
                        ProjectRule::UndeclaredPlace,
                        zero_range(),
                        format!("{} is in an undeclared location", file.rel),
                        None,
                        Explain::UndeclaredPlace { rel: file.rel.clone(), problem, root: architecture.root.clone(), destination: destination(file) },
                        file.rel.clone(),
                    ));
                }
            }
            PlaceVerdict::UndeclaredDirectory { dir, problem } => {
                // A module in a dir outside the declaration is also emitted per file (visible per file in the editor, with a destination proposal attached per file).
                if enabled.contains(&ProjectRule::UndeclaredPlace) {
                    drafts.push(draft(
                        ProjectRule::UndeclaredPlace,
                        zero_range(),
                        format!("{} is in an undeclared location", file.rel),
                        None,
                        Explain::UndeclaredPlace {
                            rel: file.rel.clone(),
                            problem: explain::PlaceProblem::InUndeclaredDirectory { dir: dir.clone() },
                            root: architecture.root.clone(),
                            destination: destination(file),
                        },
                        file.rel.clone(),
                    ));
                }
                let first_in_dir = scope == PlaceScope::Single || reported_dirs.insert(dir.clone());
                if enabled.contains(&ProjectRule::UndeclaredDirectory) && first_in_dir {
                    drafts.push(draft(
                        ProjectRule::UndeclaredDirectory,
                        zero_range(),
                        format!("dir {} is not declared in architecture.hy", dir),
                        None,
                        Explain::UndeclaredDirectory { dir: dir.clone(), problem },
                        dir,
                    ));
                }
            }
        }
    }
    drafts
}

/// A zero-length range at the head of the file (a location violation applies to the whole file).
fn zero_range() -> Range {
    let start = Position { line: 0, character: 0 };
    Range { start, end: start }
}

/// All the effect clauses in the graph, and their shapes (clauses of unread files are not counted). The shape of a clause is computed only once here, and DOEFF143, 155, 156, 157, 158, 164,
/// 167 and 206 read the same thing. If `names` is passed, the clause's effect is resolved to the canonical name of its defining origin (if not passed, the index's spelling as is — DOEFF155 and 156 match against the reference spelling).
fn effect_clauses(
    root: &Path,
    graph: &DefinitionGraph,
    hy: &HashMap<String, HyFileIndex>,
    decl: &architecture::BusinessFakes,
    mut names: Option<&mut EffectNames>,
) -> Vec<business_fakes::Clause> {
    use business_fakes::FileRole;
    let mut clauses: Vec<business_fakes::Clause> = Vec::new();
    let mut shapes: HashMap<&str, HashMap<(String, String), business_fakes::ClauseShape>> = HashMap::new();
    for (node, &(rel, index)) in graph.nodes.iter().enumerate() {
        let d = &hy[rel].definitions[index];
        let role = business_fakes::role_of(rel, decl);
        if d.kind != DefinitionKind::EffectClause || role == FileRole::Skipped {
            continue;
        }
        let Some(written) = d.handles.as_ref().and_then(|h| h.target.clone()) else { continue };
        let handler = d.container.clone().unwrap_or_default();
        let effect = match names.as_deref_mut() {
            Some(names) => names.name(&written, Some(rel), || format!("the clause of {} in {}", handler, rel)),
            None => written.clone(),
        };
        let file_shapes =
            shapes.entry(rel).or_insert_with(|| std::fs::read_to_string(root.join(rel)).map(|s| business_fakes::clause_shapes_in(&s)).unwrap_or_default());
        let head = d.handles.as_ref().map(|h| h.name.clone()).unwrap_or_default();
        let shape = file_shapes.get(&(handler.clone(), head)).copied().unwrap_or(business_fakes::ClauseShape::ANSWERING);
        clauses.push(business_fakes::Clause { node, rel: rel.to_string(), handler, effect, written, shape });
    }
    clauses
}

/// DOEFF155 and 156: turns breaches of the assembly shape into notices (the judgment is in assembly_shape). Needs the whole index (whole runs only).
fn judge_assembly_shape(
    root: &Path,
    architecture: &architecture::Architecture,
    layers: Option<&LayerSettings>,
    decl: &architecture::BusinessFakes,
    shape: &architecture::AssemblyShape,
    hy: &HashMap<String, HyFileIndex>,
    enabled: &BTreeSet<ProjectRule>,
) -> (Vec<Draft>, Vec<String>) {
    // Build the judgment inputs from the definition graph and pass them on (the graph's types and assembly are in mod.rs, and assembly_shape does not read mod.rs — #2121).
    let graph = definition_graph(architecture, hy);
    let inputs = assembly_shape::GraphInputs {
        callees: forward_edges(&graph),
        clauses: effect_clauses(root, &graph, hy, decl, None),
        layers: layers
            .map(|l| {
                graph
                    .rels
                    .iter()
                    .filter_map(|rel| classify_layer_file(rel, l).map(|(site, _)| (rel.to_string(), (l.layers[site.layer.0].name.clone(), site.service))))
                    .collect()
            })
            .unwrap_or_default(),
        nodes: graph.nodes.len(),
        base: graph.base,
        rels: graph.rels,
    };
    let (breaches, problems) = assembly_shape::find(root, architecture, decl, shape, hy, inputs);
    let drafts = breaches
        .into_iter()
        .map(|breach| {
            let rule = if breach.is_shape() { ProjectRule::AssemblyShapeBroken } else { ProjectRule::AssemblyAnswerMisplaced };
            let range = breach
                .at
                .as_ref()
                .and_then(|at| hy.get(&breach.rel)?.definitions.iter().find(|d| &d.qualified_name == at).map(|d| d.range))
                .unwrap_or_else(zero_range);
            let (subject, reason) = breach.explain(shape);
            Draft {
                rule,
                layer: None,
                path: root.join(&breach.rel),
                rel: breach.rel.clone(),
                range,
                message: format!("{} — {}", subject, reason),
                detail: Some(breach.detail()),
                base: Severity::Error,
                explain: Explain::AssemblyShape { subject, reason },
            }
        })
        .filter(|draft| enabled.contains(&draft.rule))
        .collect();
    (drafts, problems)
}

/// DOEFF143: walks the definition-edge graph forward from the simulation roots and the production entries, and reports where an effect clause (a fake) reachable only from the simulation root answers a business effect, not as a tap,
/// and the rot of the outside-world table and the counterexample table. Needs the whole index (whole runs only).
/// The judgments, the reasons for unreadable tables (into errors), and the notices for tables read as empty because absent (into notes).
struct FakesJudgement {
    drafts: Vec<Draft>,
    problems: Vec<String>,
    notes: Vec<String>,
    /// The Python files that could not be read.
    unread: Unread,
}

/// The judgment of DOEFF143 (returns `FakesJudgement`).
fn judge_business_fakes(
    root: &Path,
    architecture: &architecture::Architecture,
    layers: Option<&LayerSettings>,
    decl: &architecture::BusinessFakes,
    shape: Option<&architecture::AssemblyShape>,
    hy: &HashMap<String, HyFileIndex>,
    enabled: &BTreeSet<ProjectRule>,
) -> FakesJudgement {
    use business_fakes::{FileRole, Verdict};
    let mut problems = Vec::new();
    let mut notes = Vec::new();
    let mut unread = Unread::new();
    let mut table = |dir: &Option<String>, absent: registry::Absent| -> BTreeMap<String, String> {
        let Some(dir) = dir else { return BTreeMap::new() };
        let judged = registry::JudgedKeys::load(root, std::slice::from_ref(dir), absent);
        problems.extend(judged.problems);
        notes.extend(judged.notes);
        judged.reasons
    };
    // The outside-world table and the counterexample table are declarations (a nonexistent dir is a spelling error); :unserved is a shrink-only table that pins violations (nonexistent dir = empty — #1918)
    let external = table(&decl.external_effects, registry::Absent::Unreadable);
    let counterexamples = table(&decl.counterexamples, registry::Absent::Unreadable);
    let unserved = table(&decl.unserved, registry::Absent::Empty);
    // A clause's effect and a table row's effect are both matched by the canonical name of their defining origin (a table row stays in the spelling as written — notices are given with the key as written).
    let mut origins = crate::origins::Origins::new(root, hy, &PathDependencyDirs::default());
    origins.extend(architecture.import_roots.iter().cloned());
    let mut names = EffectNames::new(origins);
    let (external, external_written) = names.table(&external, decl.external_effects.as_deref(), &mut problems);
    let (counterexamples, counterexample_written) = names.table(&counterexamples, decl.counterexamples.as_deref(), &mut problems);
    let (unserved, _) = names.table(&unserved, decl.unserved.as_deref(), &mut problems);
    let graph = definition_graph(architecture, hy);
    let count = graph.nodes.len();
    let callees = forward_edges(&graph);
    let definition = |node: usize| {
        let (rel, index) = graph.nodes[node];
        &hy[rel].definitions[index]
    };
    let role = |node: usize| business_fakes::role_of(graph.nodes[node].0, decl);
    let mut by_name: HashMap<&str, usize> = HashMap::new();
    for node in 0..count {
        by_name.entry(definition(node).qualified_name.as_str()).or_insert(node);
    }
    // Simulation roots: definitions of the simulation environment and assembly layer, and the simulation assembly functions in the assembly files.
    let simulation_roots: Vec<usize> = (0..count)
        .filter(|&n| {
            let (rel, _) = graph.nodes[n];
            matches!(role(n), FileRole::Simulation | FileRole::Assembly)
                || (role(n) == FileRole::Production && business_fakes::set_member(rel, &definition(n).name, decl.simulation_prefix.as_deref(), decl))
        })
        .collect();
    let production_code = |rel: &str| business_fakes::production_code(rel, decl);
    let production_roots = production_entry_roots(root, decl, &graph, hy);
    let reach = |roots: &[usize]| reached_from(&callees, roots);
    let simulated_nodes = reach(&simulation_roots);
    let produced_nodes = reach(&production_roots);
    // Test roots: all definitions of test files (business copies in the production code's location that only tests use are also reached from here).
    let test_roots: Vec<usize> = (0..count).filter(|&n| role(n) == FileRole::Test).collect();
    let tested_nodes = reach(&test_roots);
    let clauses = effect_clauses(root, &graph, hy, decl, Some(&mut names));
    let simulated: Vec<bool> = clauses.iter().map(|c| simulated_nodes[c.node]).collect();
    let produced: Vec<bool> = clauses.iter().map(|c| produced_nodes[c.node]).collect();
    let tested: Vec<bool> = clauses.iter().map(|c| tested_nodes[c.node]).collect();
    // Layer names (intent and translation) are read from :assembly-shape. An effect's layer is decided by the location of its defining-origin module.
    let layer_of = |rel: &str| layers.and_then(|l| classify_layer_file(rel, l).map(|(site, _)| l.layers[site.layer.0].name.clone()));
    // Whether an effect (fully qualified name) is an intent-layer effect — DOEFF158 and 165's clause reading and DOEFF206's clause and table-row reading use this same one.
    let effect_in_intent = |effect: &str| {
        let base = business_fakes::module_of_effect(effect).replace('.', "/");
        let layer = layer_of(&format!("{}.hy", base)).or_else(|| layer_of(&format!("{}.py", base)));
        shape.is_some_and(|s| layer.as_deref() == Some(s.intent_layer.as_str()))
    };
    let intent_effect: Vec<bool> = clauses.iter().map(|c| effect_in_intent(&c.effect)).collect();
    let translation_file: Vec<bool> =
        clauses.iter().map(|c| shape.is_some_and(|s| layer_of(&c.rel).as_deref() == Some(s.translation_layer.as_str()))).collect();
    // Effects that production Python handlers (outside the index graph) answer with isinstance.
    let python_answered: BTreeSet<String> = WalkDir::new(root)
        .follow_links(false)
        .into_iter()
        .filter_entry(|e| !e.file_name().to_string_lossy().starts_with('.') && e.file_name() != "__pycache__")
        .filter_map(Result::ok)
        .filter(|e| e.file_type().is_file() && e.path().extension().is_some_and(|x| x == "py"))
        .filter_map(|e| relative_path(root, e.path()).map(|rel| (rel, e.path().to_path_buf())))
        .filter(|(rel, _)| decl.entry_string_modules.iter().any(|m| rel.starts_with(&format!("{}/", m.replace('.', "/")))) && production_code(rel))
        .filter_map(|(rel, path)| {
            let module = module_of(&rel);
            match text_in(&path).and_then(|source| business_fakes::python_isinstance_effects(&source, &module)) {
                Ok(effects) => Some(effects.into_iter().map(move |effect| (effect, module.clone()))),
                Err(reason) => {
                    unread.insert(path, reason);
                    None
                }
            }
        })
        .flatten()
        .collect::<Vec<_>>()
        .into_iter()
        .map(|(effect, module)| names.name(&effect, None, || format!("isinstance in module {}", module)))
        .collect();
    let inputs = business_fakes::Inputs {
        clauses: &clauses,
        simulated: &simulated,
        produced: &produced,
        tested: &tested,
        intent_effect: &intent_effect,
        translation_file: &translation_file,
        external: &external,
        counterexamples: &counterexamples,
        unserved: &unserved,
        python_answered: &python_answered,
    };
    // Notices of table rot. Stale rows of the counterexample table are DOEFF176; rot of the outside-world table is DOEFF143 (the number of fakes and the number of stale rows are counted under different numbers).
    let table_draft = |rule: ProjectRule, dir: &Option<String>, detail: String, subject: String, reason: &str| {
        let rel = dir.clone().unwrap_or_else(|| "architecture.hy".to_string());
        Draft {
            rule,
            layer: None,
            path: root.join(&rel),
            rel,
            range: zero_range(),
            message: subject.clone(),
            detail: Some(detail),
            base: Severity::Error,
            explain: Explain::BusinessEffectFake { subject, reason: reason.to_string() },
        }
    };
    // Notice for one clause (key detail = `[<kind>:]<handler>::<effect>`).
    let clause_draft = |rule: ProjectRule, i: usize, kind: Option<&str>, what: String, reason: &str| {
        let clause = &clauses[i];
        let explain = Explain::BusinessEffectFake { subject: format!("clause {} of handler {}", clause.written, clause.handler), reason: reason.to_string() };
        Draft {
            rule,
            layer: None,
            path: root.join(&clause.rel),
            rel: clause.rel.clone(),
            range: definition(clause.node).range,
            message: format!("{}: handler {} {}", clause.rel, clause.handler, what),
            detail: Some(match kind {
                Some(kind) => format!("{}:{}::{}", kind, clause.handler, clause.written),
                None => format!("{}::{}", clause.handler, clause.written),
            }),
            base: Severity::Error,
            explain,
        }
    };
    // DOEFF165 (#1561 K3): the coverage table per intent-layer effect — reads 3 columns from the same reach (simulation roots and production entries) and from the definitions reachable forward from deftests.
    let coverage: Vec<Draft> = match shape.filter(|_| enabled.contains(&ProjectRule::IntentEffectUncovered)) {
        None => Vec::new(),
        Some(shape) => {
            // The emitting-side roots are only the deftests of test files (definitions merely reachable from a test helper are not counted as "tested" — separate from DOEFF157's test roots).
            let deftest_roots: Vec<usize> = test_roots.iter().copied().filter(|&n| definition(n).kind == DefinitionKind::Deftest).collect();
            let deftested = reach(&deftest_roots);
            let service_root = layers::normalize_dir(&architecture.root);
            let services: Vec<(String, String)> =
                architecture.services.iter().map(|s| (s.name.clone(), format!("{}/{}", service_root, s.dir))).collect();
            let answerers = |effect: &str, reached: &[bool]| -> Vec<String> {
                let names: BTreeSet<String> =
                    clauses.iter().zip(reached).filter(|(c, r)| **r && c.effect == effect).map(|(c, _)| c.handler.clone()).collect();
                names.into_iter().collect()
            };
            let facts: Vec<intent_coverage::EffectFacts> = (0..count)
                .filter(|&n| definition(n).kind == DefinitionKind::Defeffect && layer_of(graph.nodes[n].0).as_deref() == Some(shape.intent_layer.as_str()))
                .map(|n| {
                    let effect = definition(n).qualified_name.clone();
                    // Emitting side = among the definitions that name this effect, those excluding the responders (the effect clause and its handler) and the declaration itself, that are reachable from a deftest.
                    let emitters: BTreeSet<String> = graph.callers[n]
                        .iter()
                        .chain(&graph.carried[n])
                        .filter(|&&m| deftested[m] && !matches!(definition(m).kind, DefinitionKind::EffectClause | DefinitionKind::Defhandler | DefinitionKind::Defeffect))
                        .map(|&m| definition(m).qualified_name.clone())
                        .collect();
                    let rel = graph.nodes[n].0.to_string();
                    intent_coverage::EffectFacts {
                        service: intent_coverage::service_of(&rel, &services).map(str::to_string),
                        simulated: answerers(&effect, &simulated),
                        produced: answerers(&effect, &produced),
                        emitters: emitters.into_iter().collect(),
                        effect,
                        rel,
                    }
                })
                .collect();
            intent_coverage::table(facts)
                .into_iter()
                .filter(|row| !row.gaps.is_empty())
                .map(|row| {
                    let node = by_name.get(row.facts.effect.as_str()).copied();
                    Draft {
                        rule: ProjectRule::IntentEffectUncovered,
                        layer: None,
                        path: root.join(&row.facts.rel),
                        rel: row.facts.rel.clone(),
                        range: node.map(|n| definition(n).range).unwrap_or_else(zero_range),
                        message: format!("intent effect {} has a coverage gap: {} — {}", row.facts.effect, row.gap_words(), row.columns()),
                        detail: Some(row.detail()),
                        // A gap is a failure (#1562 K4). Existing gaps go in the repo's registry, and finish lowers registered gaps to warning.
                        base: Severity::Error,
                        explain: Explain::IntentEffectCoverage {
                            effect: row.facts.effect.clone(),
                            service: row.facts.service.clone().unwrap_or_else(|| "-".to_string()),
                            columns: row.columns(),
                            gaps: row.gap_words(),
                        },
                    }
                })
                .collect()
        }
    };
    // DOEFF206 (#3407): table rows that let a violation through (one key per file — applied to the row's file) and clauses inside the verification environment's dir.
    let pass_rows: Vec<business_fakes::PassRow> = if enabled.contains(&ProjectRule::IntentFakedInVerification) {
        let mut rows = Vec::new();
        // Read errors of the outside-world table are reported by the table above. For the lower-layer pass-through table and the test-only fake table, a nonexistent dir is read as empty (Registry's reading).
        for (dir, report) in [(&decl.external_effects, false), (&decl.lower_layer_passages, true), (&decl.test_only_fakes, true)] {
            let Some(dir) = dir else { continue };
            let read = Registry::load(root, std::slice::from_ref(dir), &[]);
            if report {
                problems.extend(read.problems);
                notes.extend(read.notes);
            }
            rows.extend(read.keys.into_iter().map(|key| business_fakes::PassRow {
                origin: read.origins.get(&key).cloned().unwrap_or_else(|| dir.clone()),
                table: dir.clone(),
                key,
            }));
        }
        rows
    } else {
        Vec::new()
    };
    let intent_fakes: Vec<Verdict> = if enabled.contains(&ProjectRule::IntentFakedInVerification) {
        // A row's effect also has its layer judged by its defining-origin name (a row spelled via a re-exporting entry is also read as an intent effect).
        let row_intent: Vec<bool> = pass_rows
            .iter()
            .map(|row| {
                let canonical = business_fakes::PassRow { key: names.key(&row.key, || format!("table {} row {}", row.table, row.key)), ..row.clone() };
                effect_in_intent(canonical.effect())
            })
            .collect();
        let in_verification: Vec<bool> = clauses.iter().map(|c| architecture.in_verification_environment(&c.rel)).collect();
        business_fakes::judge_intent_fakes(&business_fakes::IntentFakeInputs {
            clauses: &clauses,
            intent_effect: &intent_effect,
            in_verification: &in_verification,
            counterexamples: &counterexamples,
            rows: &pass_rows,
            row_intent: &row_intent,
        })
    } else {
        Vec::new()
    };
    let mut drafts: Vec<Draft> = business_fakes::judge(&inputs, decl)
        .into_iter()
        .chain(intent_fakes)
        .map(|verdict| match verdict {
            Verdict::Fake(i) => clause_draft(
                ProjectRule::BusinessEffectFake,
                i,
                None,
                format!("is a fake answering business effect {} (reachable only from the simulation root)", clauses[i].written),
                "A definition reachable from the simulation root but not from the production entry builds answers to a business effect. Write business operations with a defk that emits lower-layer effects, and have tests swap only the outside-world handlers.",
            ),
            Verdict::LowerLayerFake(i) => clause_draft(
                ProjectRule::BusinessEffectFake,
                i,
                Some("lower"),
                format!("is a second fake answering lower-layer effect {} (reachable only from the simulation root)", clauses[i].written),
                "The fake answering a lower-layer effect is only the single canonical one that the lower layer owns. The simulation is built from outside-world handlers and the canonical fake.",
            ),
            Verdict::TestOnlyFake(i) => clause_draft(
                ProjectRule::TestOnlyFake,
                i,
                None,
                format!("is a test-only fake answering {} (reachable only from test definitions)", clauses[i].written),
                "A definition reachable only from tests builds answers to a business effect or a lower-layer effect. The business handler is only the single production one, and tests are built by swapping handlers of the foundation (record effects, clock, outside parties). If it is a deliberately broken counterexample, list it in the counterexample table.",
            ),
            Verdict::IntentAnsweredOutside(i) => clause_draft(
                ProjectRule::IntentAnswererNotTranslation,
                i,
                Some("outside"),
                format!("answers intent effect {} outside the translation layer (reachable from the production entry)", clauses[i].written),
                "Only a single translation-layer handler answers an intent effect (the same in production and simulation). Do not answer with a separate responder per environment or with a foundation handler; the simulation swaps the foundation.",
            ),
            Verdict::IntentAnsweredTwice(i, n) => clause_draft(
                ProjectRule::IntentAnswererNotTranslation,
                i,
                Some("shared"),
                format!("is one of {1} translation handlers answering intent effect {0}", clauses[i].written, n),
                "Only a single translation handler answers one intent effect. Merge the answers into one handler.",
            ),
            Verdict::StaleCounterexample(key) => {
                let key = counterexample_written.get(&key).cloned().unwrap_or(key);
                table_draft(
                ProjectRule::StaleCounterexampleRow,
                &decl.counterexamples,
                format!("counterexample-unused::{}", key),
                format!("{} of the counterexample table no longer matches", key),
                "A row of the counterexample table is kept only while the deliberately broken counterexample handler still exists — remove it from the table.",
            )
            }
            Verdict::UnusedExternal(effect) => {
                let effect = external_written.get(&effect).cloned().unwrap_or(effect);
                table_draft(
                ProjectRule::BusinessEffectFake,
                &decl.external_effects,
                format!("external-unused::{}", effect),
                format!("no fake answers {} of the outside-world table", effect),
                "The outside-world table declares outside-world effects that fakes answer — remove a row with no answering fake from the table (do not let the table rot).",
            )
            }
            Verdict::IntentPassedByTable(r) => {
                let row = &pass_rows[r];
                let subject = format!("table {} row {}", row.table, row.key);
                Draft {
                    rule: ProjectRule::IntentFakedInVerification,
                    layer: None,
                    path: root.join(&row.origin),
                    rel: row.origin.clone(),
                    range: zero_range(),
                    message: format!("{} passes the intent-layer effect {} (a table row allowing the verification environment its own answer)", subject, row.effect()),
                    detail: Some(format!("pass:{}", row.key)),
                    base: Severity::Error,
                    explain: Explain::IntentFakedInVerification {
                        subject,
                        reason: "An intent-layer effect is not allowed to be declared outside-world by the table — what touches the outside world is a foundation effect, and an intent effect is answered by the production translation handler (layer protocol) even in the verification environment. Delete the table row and swap the foundation handler under the translation.".to_string(),
                    },
                }
            }
            Verdict::IntentAnsweredInVerification(i) => {
                let clause = &clauses[i];
                Draft {
                    rule: ProjectRule::IntentFakedInVerification,
                    layer: None,
                    path: root.join(&clause.rel),
                    rel: clause.rel.clone(),
                    range: definition(clause.node).range,
                    message: format!("{}: handler {} answers the intent-layer effect {} by itself (inside the verification environment)", clause.rel, clause.handler, clause.written),
                    detail: Some(format!("verification:{}::{}", clause.handler, clause.written)),
                    base: Severity::Error,
                    explain: Explain::IntentFakedInVerification {
                        subject: format!("clause {} of verification-environment handler {}", clause.written, clause.handler),
                        reason: "If the verification environment answers an intent effect, it goes green without the production translation handler ever running locally. Leave the answer to the production translation handler and swap only the foundation handler beneath it. The only exceptions are a clause that passes the received effect straight outward at every ending (resumes the re-emitted answer as is, reperforms it, or a :when clause), and a deliberately broken clause listed in the counterexample table. A clause that answers by itself in only one branch also matches if there is no table row.".to_string(),
                    },
                }
            }
            Verdict::UnservedExternal(effect) => {
                let effect = external_written.get(&effect).cloned().unwrap_or(effect);
                table_draft(
                ProjectRule::BusinessEffectFake,
                &decl.external_effects,
                format!("external-unserved::{}", effect),
                format!("no responder reachable from the production entry for {} of the outside-world table", effect),
                "An effect declared outside-world needs a production responder (a single fake does not let it pass) — write the production handler, or if it is a business effect, write it with a lower-layer effect. List the current shortfall in the :unserved table with a reason and an owner.",
            )
            }
        })
        .filter(|draft| enabled.contains(&draft.rule))
        .chain(coverage)
        .collect();
    if enabled.contains(&ProjectRule::ServiceWithoutCounterexample) {
        drafts.extend(
            judge_counterexample_coverage(root, architecture, &graph, hy, &clauses, &produced, &counterexamples)
                .into_iter()
                .map(|d| Draft { path: root.join(&d.rel), ..d }),
        );
    }
    if enabled.contains(&ProjectRule::ClauseWithoutCounterexample) {
        let mut claims = match decl.counterexamples.as_deref() {
            Some(dir) => clause_coverage::ClauseClaims::load(root, dir),
            None => clause_coverage::ClauseClaims::default(),
        };
        // The declared key is also matched by the same defining-origin name as the clause's key.
        claims.by_key = std::mem::take(&mut claims.by_key)
            .into_iter()
            .map(|(key, breaks)| (names.key(&key, || format!("counterexample table row {}", key)), breaks))
            .collect();
        let (found, claim_problems) = judge_clause_coverage(root, architecture, &graph, hy, &clauses, &produced, &counterexamples, &claims);
        drafts.extend(found.into_iter().map(|d| Draft { path: root.join(&d.rel), ..d }));
        problems.extend(claims.problems);
        problems.extend(claim_problems);
    }
    problems.extend(names.problems());
    unread.extend(names.origins.unread());
    FakesJudgement { drafts, problems, notes, unread }
}

/// Whether any of the definition-writing rules is enabled.
fn wants_definitions(enabled: &BTreeSet<ProjectRule>) -> bool {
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

/// The kinds of reason for allowing a plain function that architecture.hy declared (empty if none).
fn plain_callable_reasons(settings: &ProjectSettings) -> &[architecture::ReasonKind] {
    settings.architecture.as_ref().map(|a| a.plain_callable_reasons.as_slice()).unwrap_or(&[])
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

/// The table for DOEFF127, 130 and 174 (types, effects, defks and inference over all the repo's Hy files) — built once, only when any of the rules is enabled. A single-file run reads that file from
/// the stdin contents. How inference is read is in the one place `signatures::World`, the same as the defk headings (signatures of editor-json).
fn effect_world_for(root: &Path, settings: &ProjectSettings, enabled: &BTreeSet<ProjectRule>, overlay: Option<(&str, &str)>) -> Option<signatures::World> {
    let definitions = settings.definitions.is_some() && enabled.contains(&ProjectRule::EffectsDisagreeWithInference);
    let translation = settings.translation.is_some() && settings.layers.is_some() && enabled.contains(&ProjectRule::TranslationEmitsIntent);
    let lower_layer = settings.translation.is_some() && settings.layers.is_some() && lower_layer_decl(settings).is_some() && enabled.contains(&ProjectRule::LowerLayerInDomain);
    // A single-file run (overlay = the pre-save contents) builds the table only from the files of the modules the written file names (`World::build_for_file`).
    (definitions || translation || lower_layer).then(|| match overlay {
        Some((rel, source)) => signatures::World::build_for_file(root, rel, source),
        None => signatures::World::build(root, None),
    })
}

/// The population of DOEFF130 — Hy modules of the translation layer (the settings' handler_layers).
fn is_translation_file(file: &LayerFile, translation: &settings::TranslationSettings) -> bool {
    file.file.language == Language::Hy && translation.handler_layers.contains(&file.site.layer)
}

/// The population of DOEFF174 — Hy modules of the business layers (the settings' domain_layers).
fn is_domain_file(file: &LayerFile, translation: &settings::TranslationSettings) -> bool {
    file.file.language == Language::Hy && translation.domain_layers.contains(&file.site.layer)
}

/// The lower-layer declaration of DOEFF174 — :lower-layer-modules of :business-fakes in architecture.hy (not judged if empty).
fn lower_layer_decl(settings: &ProjectSettings) -> Option<&architecture::BusinessFakes> {
    settings.architecture.as_ref()?.business_fakes.as_ref().filter(|decl| !decl.lower_layer_modules.is_empty())
}

/// If this is a file for which a single-file run judges DOEFF126 (a Hy file in the population of the definition rules), its name (relative to the root — if outside the root but under a settings include dir, a relative path containing `..`).
/// With the same condition as the definition-style rule branch of `Target::Single`, decides whether to start prefetching at the start of the run (the answer does not change if it does not match — it is read when looked up).
fn bare_call_population_rel(root: &Path, settings: &ProjectSettings, enabled: &BTreeSet<ProjectRule>, path: &Path) -> Option<String> {
    let definitions = settings.definitions.as_ref()?;
    let rel = relative_path(root, path).or_else(|| hy_files::walked_rel(root, &settings.include, path))?;
    let in_population = language_of(path) == Some(Language::Hy) && is_bare_call_file(&rel, definitions);
    (wants_definitions(enabled) && in_population).then_some(rel)
}

/// Whether a file is in a test location (a Hy file whose path has a test-location dir name as a segment, or whose file name matches the test-name glob, and that does not match an excluded location (under a dir, or
/// the named file itself)).
fn is_test_sleep_file(rel: &str, places: &TestSleepSettings) -> bool {
    let (dirs, name) = match rel.rsplit_once('/') {
        Some((dirs, name)) => (dirs, name),
        None => ("", rel),
    };
    language_of(Path::new(rel)) == Some(Language::Hy)
        && (dirs.split('/').any(|part| places.parts.contains(part)) || places.names.iter().any(|pattern| glob_matches(pattern, name)))
        && !places.exclude.iter().any(|place| matches_place(rel, place))
}

/// The violation key `<path from the repo root>::<law name or rule ID>[::<detail>]` (the spelling that the registry and the false-positive list match against — built in this one place).
fn finding_key(law: Option<&LawSpec>, rule: ProjectRule, rel: &str, detail: Option<&str>) -> String {
    let segment = law.map(|l| l.name.as_str()).unwrap_or_else(|| rule.id());
    match detail {
        Some(detail) => format!("{}::{}::{}", rel, segment, detail),
        None => format!("{}::{}", rel, segment),
    }
}

/// DOEFF166: among registry keys, those for rules judged in this run that match none of the drafts' keys become drafts (in key order; key detail = the registry key).
fn stale_registry_drafts(root: &Path, settings: &ProjectSettings, enabled: &BTreeSet<ProjectRule>, registry: &Registry, drafts: &[Draft]) -> Vec<Draft> {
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

/// Matches human verdicts against Jev's answers (in key order). A definition that is listed but has no answer (unjudged, or no longer present) is counted only in listed.
fn labeled_summary(settings: &ProjectSettings, labels: &JudgedLabels, probes: &[SemanticProbe]) -> semantic::LabeledSummary {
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
fn finish(drafts: Vec<Draft>, settings: &ProjectSettings, registry: &Registry, false_positives: &BTreeMap<String, String>) -> (Vec<Finding>, usize, Vec<BareCallHit>) {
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

/// The set of rules to judge (from the list of IDs with `enable` and `disable` expanded. None means all).
pub fn enabled_rules(enabled_ids: Option<&[String]>) -> BTreeSet<ProjectRule> {
    match enabled_ids {
        None => ProjectRule::ALL.iter().copied().collect(),
        Some(ids) => ids.iter().filter_map(|id| ProjectRule::parse(id)).collect(),
    }
}

#[cfg(test)]
mod judged_rules_tests {
    use super::json_value_files::is_json_value_dir;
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
