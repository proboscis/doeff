//! Walks over the definition graph.

use std::collections::{BTreeSet, HashMap};

use doeff_indexer::hy_index::{DefinitionKind, HyFileIndex};

use super::definition_graph::DefinitionGraph;

/// Nodes that reach a seed node on the graph of edges between definitions (used by DOEFF133 and 137). reaches[n] = n reaches a seed; toward[n] = the next node from n toward a seed
/// (None if n itself is a seed).
pub(super) struct Reach {
    pub(super) reaches: Vec<bool>,
    pub(super) toward: Vec<Option<usize>>,
}

/// Definitions that reach an entry that runs systems (:runners in :systems) (follow ordinary edges in reverse from the definitions that name the entry).
pub(super) fn running_nodes(graph: &DefinitionGraph) -> Vec<bool> {
    let mut running = graph.runs.clone();
    let mut queue: std::collections::VecDeque<usize> = (0..graph.nodes.len()).filter(|n| running[*n]).collect();
    while let Some(node) = queue.pop_front() {
        for &caller in &graph.callers[node] {
            if !running[caller] {
                running[caller] = true;
                queue.push_back(caller);
            }
        }
    }
    running
}

/// Follows in reverse from the seed nodes (the same way as DOEFF133's edge counting). seeds[n] = n itself is a seed; carried_seeds[n] = n touches a seed inside a system value.
/// Two stages: direct = reaches without passing an edge inside a system value; via_system = reaches by passing an edge inside a system value at least once (#1390). Reaches = reaches directly, or reaches from inside a system value
/// and also reaches an entry that runs systems (running).
pub(super) fn reach_seeds(graph: &DefinitionGraph, seeds: &[bool], carried_seeds: &[bool], running: &[bool]) -> Reach {
    let (callers, carried, count) = (&graph.callers, &graph.carried, graph.nodes.len());
    let mut direct: Vec<bool> = seeds.to_vec();
    let mut toward: Vec<Option<usize>> = vec![None; count];
    let mut queue: std::collections::VecDeque<usize> = (0..count).filter(|n| direct[*n]).collect();
    while let Some(node) = queue.pop_front() {
        for &caller in &callers[node] {
            if !direct[caller] {
                direct[caller] = true;
                toward[caller] = Some(node);
                queue.push_back(caller);
            }
        }
    }
    let mut via_system: Vec<bool> = vec![false; count];
    let mut queue: std::collections::VecDeque<usize> = std::collections::VecDeque::new();
    let mark_via = |node: usize, from: Option<usize>, via_system: &mut Vec<bool>, toward: &mut Vec<Option<usize>>, queue: &mut std::collections::VecDeque<usize>| {
        if !direct[node] && !via_system[node] {
            via_system[node] = true;
            toward[node] = from;
            queue.push_back(node);
        }
    };
    for node in 0..count {
        if carried_seeds[node] {
            mark_via(node, None, &mut via_system, &mut toward, &mut queue);
        }
        if direct[node] {
            for &caller in &carried[node] {
                mark_via(caller, Some(node), &mut via_system, &mut toward, &mut queue);
            }
        }
    }
    while let Some(node) = queue.pop_front() {
        for &caller in callers[node].iter().chain(carried[node].iter()) {
            mark_via(caller, Some(node), &mut via_system, &mut toward, &mut queue);
        }
    }
    let reaches: Vec<bool> = (0..count).map(|n| direct[n] || (via_system[n] && running[n])).collect();
    Reach { reaches, toward }
}

/// The forward edges of the definition-edge graph (callees[n] = definitions reachable from n). Edges inside system values (the body of defsystem, the arguments of :carriers) are also run by the system in production,
/// so they count as reachable (separate from how DOEFF133 counts edges — #1390). Used by DOEFF143, 155 and 156.
pub(super) fn forward_edges(graph: &DefinitionGraph) -> Vec<Vec<usize>> {
    let mut callees: Vec<Vec<usize>> = vec![Vec::new(); graph.nodes.len()];
    for (callee, (callers, carried)) in graph.callers.iter().zip(&graph.carried).enumerate() {
        for &caller in callers.iter().chain(carried) {
            callees[caller].push(callee);
        }
    }
    callees
}

/// The deftests reached by walking callers backward from seeds (the same edges as DOEFF136 — calls, references, nesting, and edges inside system values).
pub(super) fn deftests_reaching(graph: &DefinitionGraph, hy: &HashMap<String, HyFileIndex>, seeds: &[usize]) -> BTreeSet<usize> {
    let mut seen = vec![false; graph.nodes.len()];
    let mut queue: std::collections::VecDeque<usize> = seeds.iter().copied().collect();
    seeds.iter().for_each(|n| seen[*n] = true);
    let mut found = BTreeSet::new();
    while let Some(node) = queue.pop_front() {
        let (rel, index) = graph.nodes[node];
        if hy[rel].definitions[index].kind == DefinitionKind::Deftest {
            found.insert(node);
        }
        for &caller in graph.callers[node].iter().chain(graph.carried[node].iter()) {
            if !seen[caller] {
                seen[caller] = true;
                queue.push_back(caller);
            }
        }
    }
    found
}
