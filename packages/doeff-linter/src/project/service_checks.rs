//! Judges what architecture.hy declares per service: its assembly, fakes, invariants, system, counterexamples and waits.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};

use doeff_indexer::hy_index::{DefinitionKind, HyFileIndex};
use walkdir::WalkDir;

use crate::models::Severity;
use crate::path_dep_flag::PathDependencyDirs;
use crate::position::{Position, Range};
use crate::python_syntax::text_in;
use crate::unread::Unread;
use super::{architecture, assembly_shape, business_fakes, clause_coverage, intent_coverage, invariants, layers, record_waits, registry, system_access, system_decls, timed_refetch};
use super::definition_graph::{DefinitionGraph, EffectNames, definition_graph, deftests_reaching, effect_clauses, entry_seeds, forward_edges, production_entry_roots, reached_from};
use super::draft::{Draft, zero_range};
use super::explain::Explain;
use super::layer_files::{classify_layer_file, under};
use super::layers::LayerSettings;
use super::names::module_of;
use super::paths::{declared_rel, relative_path};
use super::registry::Registry;
use super::rule::ProjectRule;

/// DOEFF155 and 156: turns breaches of the assembly shape into notices (the judgment is in assembly_shape). Needs the whole index (whole runs only).
pub(super) fn judge_assembly_shape(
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
pub(super) struct FakesJudgement {
    pub(super) drafts: Vec<Draft>,
    pub(super) problems: Vec<String>,
    pub(super) notes: Vec<String>,
    /// The Python files that could not be read.
    pub(super) unread: Unread,
}

/// The judgment of DOEFF143 (returns `FakesJudgement`).
pub(super) fn judge_business_fakes(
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

/// DOEFF136: for each service, walks callers backward from the entry-layer definitions, and if no deftest under the simulation environment (:verification-environment)
/// is reached, reports that defservice. A service with no entry layer is not counted.
pub(super) fn judge_untested_services(repo: &Path, architecture: &architecture::Architecture, hy: &HashMap<String, HyFileIndex>) -> Vec<Draft> {
    let Some(place) = architecture.verification_environment.as_deref() else { return Vec::new() };
    let root = layers::normalize_dir(&architecture.root);
    let sim = format!("{}/{}", root, place);
    let graph = definition_graph(architecture, hy);
    let definition = |node: usize| {
        let (rel, index) = graph.nodes[node];
        &hy[rel].definitions[index]
    };
    let on_sim = |node: usize| under(graph.nodes[node].0, &sim) && definition(node).kind == DefinitionKind::Deftest;
    let mut drafts = Vec::new();
    for (service, seeds, entry) in architecture.services.iter().filter_map(|s| entry_seeds(&root, s, &graph).map(|(n, e)| (s, n, e))) {
        // If the entry layer is declared but has 0 definitions, there is no assembly to run (not counted).
        if seeds.is_empty() {
            continue;
        }
        let mut seen = vec![false; graph.nodes.len()];
        let mut queue: std::collections::VecDeque<usize> = seeds.iter().copied().collect();
        seeds.iter().for_each(|n| seen[*n] = true);
        let mut tested = false;
        while let Some(node) = queue.pop_front() {
            if on_sim(node) {
                tested = true;
                break;
            }
            // Edges inside system values are also counted (even if the simulation environment's test only builds the system, it reaches the assembly's entry).
            for &caller in graph.callers[node].iter().chain(graph.carried[node].iter()) {
                if !seen[caller] {
                    seen[caller] = true;
                    queue.push_back(caller);
                }
            }
        }
        if tested {
            continue;
        }
        drafts.push(Draft {
            rule: ProjectRule::ServiceUntestedOnSim,
            layer: None,
            rel: declared_rel(repo, &service.file),
            path: service.file.clone(),
            range: service.range,
            message: format!("service {}'s entry layer ({} definitions) is not reached by any deftest of the simulation environment {}", service.name, seeds.len(), sim),
            detail: Some(service.name.clone()),
            base: Severity::Error,
            explain: Explain::ServiceUntestedOnSim { service: service.name.clone(), entry, definitions: seeds.len(), sim: sim.clone() },
        });
    }
    drafts
}

/// DOEFF163: turns gaps in a code-holding service's invariant declarations into drafts at the defservice's position (key detail = the service's name; a missing function is named with `::`).
pub(super) fn judge_service_invariants(root: &Path, architecture: &architecture::Architecture, hy: &HashMap<String, HyFileIndex>) -> Vec<Draft> {
    invariants::gaps(architecture, hy)
        .into_iter()
        .map(|(service, gap)| {
            let message = gap.describe(&service.name);
            Draft {
                rule: ProjectRule::ServiceInvariantsMissing,
                layer: None,
                rel: declared_rel(root, &service.file),
                path: service.file.clone(),
                range: service.range,
                detail: Some(match gap.detail() {
                    Some(spelling) => format!("{}::{}", service.name, spelling),
                    None => service.name.clone(),
                }),
                base: Severity::Error,
                explain: Explain::ServiceInvariantsMissing { service: service.name.clone(), gap: message.clone() },
                message,
            }
        })
        .collect()
}

/// DOEFF173: turns gaps in a code-holding service's system declarations into drafts at the defservice's position (key detail = the service's name; a missing system is named with `::`).
pub(super) fn judge_service_systems(root: &Path, architecture: &architecture::Architecture, hy: &HashMap<String, HyFileIndex>) -> Vec<Draft> {
    system_decls::gaps(root, architecture, hy)
        .into_iter()
        .map(|(service, gap)| {
            let message = gap.describe(&service.name);
            Draft {
                rule: ProjectRule::ServiceSystemMissing,
                layer: None,
                rel: declared_rel(root, &service.file),
                path: service.file.clone(),
                range: service.range,
                detail: Some(match gap.detail() {
                    Some(spelling) => format!("{}::{}", service.name, spelling),
                    None => service.name.clone(),
                }),
                base: Severity::Error,
                explain: Explain::ServiceSystemMissing { service: service.name.clone(), gap: message.clone() },
                message,
            }
        })
        .collect()
}

/// Non-job writers of DOEFF207: the defk and deff reachable forward from the production entries (the same `production_entry_roots` as DOEFF143) that are the pairs declared by the contract's `:writes`
/// (a task Program that passes from a system job as a foundation value). The production entries are decided by the `:business-fakes` declaration,
/// so it is empty in a repo with no declaration or a repo that does not write `:outside-writers` (only the job's :writes are counted). Simulation-only definitions are not reached, so not counted.
fn reachable_function_writers(root: &Path, architecture: &architecture::Architecture, hy: &HashMap<String, HyFileIndex>) -> BTreeSet<String> {
    let (Some(_), Some(decl)) = (architecture.outside_writers.as_ref(), architecture.business_fakes.as_ref()) else {
        return BTreeSet::new();
    };
    let graph = definition_graph(architecture, hy);
    let callees = forward_edges(&graph);
    let reached = reached_from(&callees, &production_entry_roots(root, decl, &graph, hy));
    let mut sources: HashMap<&str, Option<String>> = HashMap::new();
    let mut writers = BTreeSet::new();
    for (node, &(rel, index)) in graph.nodes.iter().enumerate() {
        let definition = &hy[rel].definitions[index];
        if !reached[node] || !matches!(definition.kind, DefinitionKind::Defk | DefinitionKind::Deff) {
            continue;
        }
        let source = sources.entry(rel).or_insert_with(|| std::fs::read_to_string(root.join(rel)).ok());
        if let Some(written) = source.as_deref().and_then(|text| system_access::function_writes(text, &definition.name)) {
            writers.extend(written);
        }
    }
    writers
}

/// DOEFF207: turns gaps in the read/write fields of production system jobs, and reads with no writer, into drafts at the job row's position (key detail = system::job::field or system::job::pair).
pub(super) fn judge_system_access(root: &Path, architecture: &architecture::Architecture, hy: &HashMap<String, HyFileIndex>) -> Vec<Draft> {
    system_access::gaps(root, architecture, hy, &reachable_function_writers(root, architecture, hy))
        .into_iter()
        .map(|found| {
            let message = found.describe();
            let start = Position { line: found.line, character: 0 };
            Draft {
                rule: ProjectRule::SystemAccessUnwritten,
                layer: None,
                path: root.join(&found.rel),
                rel: found.rel.clone(),
                range: Range { start, end: start },
                detail: Some(found.detail()),
                base: Severity::Error,
                explain: Explain::SystemAccessUnwritten { subject: format!("{}::{}", found.system, found.job), reason: message.clone() },
                message,
            }
        })
        .collect()
}

/// DOEFF208: turns the places where production code wakes a job by waiting on a record change into drafts at the call head's position (key detail = definition name::head spelling), and
/// the reasons for unreadable files.
pub(super) fn judge_record_waits(root: &Path, decl: &architecture::BusinessFakes, focus: Option<&[PathBuf]>) -> (Vec<Draft>, Vec<String>) {
    let (found, problems) = record_waits::find_in(root, decl, focus);
    let drafts = found
        .into_iter()
        .map(|found| {
            let message = format!("{} — {}", found.rel, found.describe());
            Draft {
                rule: ProjectRule::RecordChangeWakesJob,
                layer: None,
                path: root.join(&found.rel),
                range: found.range,
                detail: Some(found.detail()),
                base: Severity::Error,
                explain: Explain::RecordChangeWakesJob {
                    subject: found.subject(),
                    reason: "A record is a record, and a start is a start. If you wake a job by waiting for a record change, the record store doubles as the carrier of events, the reaction is delayed by the waiting seconds and the re-reading, and the store's load grows in proportion to the number of waiters. Receive the waking notice from the event infrastructure and only write the record — a catch-up read at startup or reconnection is enough as a single non-waiting read (0 seconds).".to_string(),
                },
                rel: found.rel,
                message,
            }
        })
        .collect();
    (drafts, problems)
}

/// DOEFF209: turns the places where production code's Program repeatedly fetches the same thing with time waits in between into drafts at the call head's position (key detail =
/// definition name::head spelling::category), and the reasons for unreadable files.
pub(super) fn judge_timed_refetch(root: &Path, decl: &architecture::BusinessFakes) -> (Vec<Draft>, Vec<String>) {
    let (found, problems) = timed_refetch::find(root, decl);
    let drafts = found
        .into_iter()
        .map(|found| {
            let message = format!("{} — {}", found.rel, found.describe());
            Draft {
                rule: ProjectRule::PollingOnTimer,
                layer: None,
                path: root.join(&found.rel),
                range: found.range,
                detail: Some(found.detail()),
                base: Severity::Error,
                explain: Explain::PollingOnTimer {
                    subject: format!("{} (category {})", found.subject(), found.refetch.label()),
                    reason: "Polling by time is a last resort (every polling loop is a target to fix). Fetching the same thing at intervals delays the reaction to a change by the interval, keeps reading the other party while nothing changes, and makes the load grow in proportion to the number of pollers. What wakes should be the other party's change notice (an event), and for a deadline whose wake time is decided by a row or a schedule, schedule that time.".to_string(),
                },
                rel: found.rel,
                message,
            }
        })
        .collect();
    (drafts, problems)
}

/// DOEFF164: whether each service has a counterexample of a broken handler. A counterexample clause = a clause that matches a key of the counterexample table and is not reachable from the production entry.
/// The owner is the service dir that contains the file of the clause's effect's defining origin (an effect under no service's dir is a foundation effect). It counts as present if even one deftest reaching a counterexample clause
/// reaches the service's entry-layer definitions (walking the same graph as DOEFF136 backward). The population is the same as DOEFF136 (services with definitions in the entry layer).
fn judge_counterexample_coverage(
    repo: &Path,
    architecture: &architecture::Architecture,
    graph: &DefinitionGraph,
    hy: &HashMap<String, HyFileIndex>,
    clauses: &[business_fakes::Clause],
    produced: &[bool],
    counterexamples: &BTreeMap<String, String>,
) -> Vec<Draft> {
    let root = layers::normalize_dir(&architecture.root);
    let service_dir = |service: &architecture::ArchService| format!("{}/{}", root, service.dir);
    let mut keys = BTreeSet::new();
    let mut cases = Vec::new();
    for (i, clause) in clauses.iter().enumerate() {
        if !clause.counterexample_in(produced[i], counterexamples) || !keys.insert(clause.key()) {
            continue;
        }
        let base = business_fakes::module_of_effect(&clause.effect).replace('.', "/");
        let owner = architecture.services.iter().find(|s| under(&base, &service_dir(s))).map(|s| s.name.clone());
        cases.push(business_fakes::CounterexampleCase { owner, tests: deftests_reaching(graph, hy, &[clause.node]) });
    }
    let mut services = Vec::new();
    let mut entries = Vec::new();
    for (service, seeds, entry) in architecture.services.iter().filter_map(|s| entry_seeds(&root, s, graph).map(|(n, e)| (s, n, e))) {
        // If the entry layer is declared but has 0 definitions, there is no assembly to run (not counted, same as DOEFF136).
        if seeds.is_empty() {
            continue;
        }
        services.push(business_fakes::ServiceCase { name: service.name.clone(), entry_tests: deftests_reaching(graph, hy, &seeds) });
        entries.push((service, entry));
    }
    business_fakes::services_without_counterexample(&cases, &services)
        .into_iter()
        .map(|missing| {
            let (service, entry) = &entries[missing.service];
            Draft {
                rule: ProjectRule::ServiceWithoutCounterexample,
                layer: None,
                rel: declared_rel(repo, &service.file),
                path: service.file.clone(),
                range: service.range,
                message: format!(
                    "service {} has no counterexample of a broken handler (of {} counterexample-table clauses, {} are candidates — no deftest reaching any of them reaches {})",
                    service.name,
                    cases.len(),
                    missing.candidates,
                    entry
                ),
                detail: Some(service.name.clone()),
                base: Severity::Error,
                explain: Explain::ServiceWithoutCounterexample {
                    service: service.name.clone(),
                    entry: entry.clone(),
                    counterexamples: cases.len(),
                    candidates: missing.candidates,
                },
            }
        })
        .collect()
}

/// DOEFF167: counterexample coverage per service and per clause. The effective counterexample clauses and the population are the same as DOEFF164 (clauses in the counterexample table that are not reachable from
/// the production entry, and services with definitions in the entry layer). The clause a counterexample clause claims is read from the counterexample table row's `breaks:` (claims), and if even one deftest reaching the clause reaches
/// the service's entry layer, that clause is covered. The second return value = the reasons for `breaks:` claiming a service or clause not in the declaration (unreadable rows of the table).
fn judge_clause_coverage(
    repo: &Path,
    architecture: &architecture::Architecture,
    graph: &DefinitionGraph,
    hy: &HashMap<String, HyFileIndex>,
    clauses: &[business_fakes::Clause],
    produced: &[bool],
    counterexamples: &BTreeMap<String, String>,
    claims: &clause_coverage::ClauseClaims,
) -> (Vec<Draft>, Vec<String>) {
    let root = layers::normalize_dir(&architecture.root);
    let mut keys = BTreeSet::new();
    let mut cases = Vec::new();
    for (i, clause) in clauses.iter().enumerate() {
        if !clause.counterexample_in(produced[i], counterexamples) || !keys.insert(clause.key()) {
            continue;
        }
        let breaks = claims.by_key.get(&clause.key()).cloned().unwrap_or_default();
        if !breaks.is_empty() {
            cases.push(clause_coverage::ClauseCase { breaks, tests: deftests_reaching(graph, hy, &[clause.node]) });
        }
    }
    let mut services = Vec::new();
    let mut declared_services = Vec::new();
    for (service, seeds, _) in architecture.services.iter().filter_map(|s| entry_seeds(&root, s, graph).map(|(n, e)| (s, n, e))) {
        // If the entry layer is declared but has 0 definitions, there is no assembly to run (not counted, same as DOEFF164).
        if seeds.is_empty() {
            continue;
        }
        services.push(clause_coverage::ServiceClauses {
            name: service.name.clone(),
            clauses: service.clauses.clone(),
            exempt: service.clause_exemptions.iter().map(|e| e.clause.clone()).collect(),
            entry_tests: deftests_reaching(graph, hy, &seeds),
        });
        declared_services.push(service);
    }
    let declared: BTreeMap<String, BTreeSet<String>> = architecture
        .services
        .iter()
        .map(|s| (s.name.clone(), s.clauses.iter().flatten().cloned().collect()))
        .collect();
    let problems = clause_coverage::unknown_claims(claims, &declared);
    let drafts = clause_coverage::gaps(&cases, &services)
        .into_iter()
        .map(|(index, gap)| {
            let service = declared_services[index];
            let message = gap.describe(&service.name);
            Draft {
                rule: ProjectRule::ClauseWithoutCounterexample,
                layer: None,
                rel: declared_rel(repo, &service.file),
                path: service.file.clone(),
                range: service.range,
                detail: Some(match gap.detail() {
                    Some(clause) => format!("{}::{}", service.name, clause),
                    None => service.name.clone(),
                }),
                base: Severity::Error,
                explain: Explain::ClauseWithoutCounterexample {
                    service: service.name.clone(),
                    clause: gap.detail().map(str::to_string),
                    gap: message.clone(),
                },
                message,
            }
        })
        .collect();
    (drafts, problems)
}
