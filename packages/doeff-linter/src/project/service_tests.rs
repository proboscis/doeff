//! The rules on the tests each declared service has in the simulation.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::Path;

use doeff_indexer::hy_index::{DefinitionKind, HyFileIndex};

use crate::models::Severity;
use super::architecture;
use super::business_fakes;
use super::clause_coverage;
use super::definition_graph::{DefinitionGraph, definition_graph};
use super::draft::Draft;
use super::explain::Explain;
use super::graph_reach::deftests_reaching;
use super::invariants;
use super::layers;
use super::paths::{declared_rel, under};
use super::rule::ProjectRule;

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

/// A service's entry definitions (the graph's clauses), and the entry spelling written in notices — the population of DOEFF136, 164 and 167, and the seeds from which reachability is traced. A service that writes `:entry-modules`
/// uses the definitions in those modules' files (a repo with no layer dirs — decided the same as DOEFF163's "code-holding service"),
/// and a service that does not uses the definitions under the entry-layer dir (`<root>/<dir>/entry`). A service with neither is None (not counted).
fn entry_seeds(root: &str, service: &architecture::ArchService, graph: &DefinitionGraph) -> Option<(Vec<usize>, String)> {
    match &service.entry_modules {
        Some(modules) => {
            let files: Vec<String> = modules.iter().map(|m| invariants::module_path(m)).collect();
            let seeds = (0..graph.nodes.len()).filter(|n| files.iter().any(|f| graph.nodes[*n].0 == f)).collect();
            Some((seeds, files.join(", ")))
        }
        None if service.layers.iter().any(|l| l == "entry") => {
            let entry = format!("{}/{}/entry", root, service.dir);
            Some(((0..graph.nodes.len()).filter(|n| under(graph.nodes[*n].0, &entry)).collect(), entry))
        }
        None => None,
    }
}

/// DOEFF164: whether each service has a counterexample of a broken handler. A counterexample clause = a clause that matches a key of the counterexample table and is not reachable from the production entry.
/// The owner is the service dir that contains the file of the clause's effect's defining origin (an effect under no service's dir is a foundation effect). It counts as present if even one deftest reaching a counterexample clause
/// reaches the service's entry-layer definitions (walking the same graph as DOEFF136 backward). The population is the same as DOEFF136 (services with definitions in the entry layer).
pub(super) fn judge_counterexample_coverage(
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
pub(super) fn judge_clause_coverage(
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
