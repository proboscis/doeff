//! What the production entries reach in the definition graph.

use std::collections::{BTreeSet, HashMap};
use std::path::Path;

use doeff_indexer::hy_index::{DefinitionKind, HyFileIndex};
use walkdir::WalkDir;

use super::architecture;
use super::business_fakes;
use super::definition_graph::{DefinitionGraph, definition_graph};
use super::graph_reach::forward_edges;
use super::paths::{glob_matches, relative_path};
use super::system_access;

/// The production entries (one place read by DOEFF143, 164, 165 and DOEFF207): the definitions named by the clauses of the production assembly functions, defsystem and __main__ in the production code's assembly files, and
/// the definitions that the entry strings point to (#3496). Returned as indexes of the graph's clauses (the same clause may enter twice).
pub(super) fn production_entry_roots(
    root: &Path,
    decl: &architecture::BusinessFakes,
    graph: &DefinitionGraph,
    hy: &HashMap<String, HyFileIndex>,
) -> Vec<usize> {
    let definition = |node: usize| {
        let (rel, index) = graph.nodes[node];
        &hy[rel].definitions[index]
    };
    let mut by_name: HashMap<&str, usize> = HashMap::new();
    for node in 0..graph.nodes.len() {
        by_name.entry(definition(node).qualified_name.as_str()).or_insert(node);
    }
    let production_code = |rel: &str| business_fakes::production_code(rel, decl);
    let mut production_roots: Vec<usize> = (0..graph.nodes.len())
        .filter(|&n| {
            let (rel, _) = graph.nodes[n];
            let d = definition(n);
            production_code(rel)
                && (business_fakes::set_member(rel, &d.name, decl.production_prefix.as_deref(), decl) || d.kind == DefinitionKind::Defsystem)
        })
        .collect();
    let mut entry_strings: Vec<String> = Vec::new();
    for rel in graph.rels.iter().filter(|r| production_code(r.as_str())) {
        let Ok(source) = std::fs::read_to_string(root.join(rel.as_str())) else { continue };
        entry_strings.extend(business_fakes::entry_names(&source, decl));
        let guards = business_fakes::main_guard_lines(&source);
        if guards.is_empty() {
            continue;
        }
        let file = &hy[rel.as_str()];
        let inside = |line: u32| guards.iter().any(|(s, e)| *s <= line && line <= *e);
        let targets = file
            .references
            .iter()
            .filter(|r| inside(r.range.start.line))
            .filter_map(|r| r.target.as_deref())
            .chain(file.calls.iter().filter(|c| inside(c.range.start.line)).filter_map(|c| c.target.as_deref()));
        production_roots.extend(targets.filter_map(|t| by_name.get(t).copied()));
    }
    for path in WalkDir::new(root).follow_links(false).into_iter().filter_map(Result::ok).filter(|e| e.file_type().is_file()) {
        let Some(rel) = relative_path(root, path.path()) else { continue };
        if rel.starts_with('.') || !decl.entry_string_files.iter().any(|p| glob_matches(p, &rel)) {
            continue;
        }
        if let Ok(source) = std::fs::read_to_string(path.path()) {
            entry_strings.extend(business_fakes::entry_names(&source, decl));
        }
    }
    // A string spelling is shrunk to the definition's fully qualified name (an attribute spelling goes to the definition).
    for spelling in entry_strings {
        let mut name = spelling.as_str();
        loop {
            if let Some(&node) = by_name.get(name) {
                production_roots.push(node);
                break;
            }
            match name.rsplit_once('.') {
                Some((head, _)) => name = head,
                None => break,
            }
        }
    }
    production_roots
}

/// The clauses reachable from `roots` by forward edges (`forward_edges`) (including the roots themselves).
pub(super) fn reached_from(callees: &[Vec<usize>], roots: &[usize]) -> Vec<bool> {
    let mut seen = vec![false; callees.len()];
    let mut queue: std::collections::VecDeque<usize> = roots.iter().copied().collect();
    roots.iter().for_each(|&n| seen[n] = true);
    while let Some(node) = queue.pop_front() {
        for &next in &callees[node] {
            if !seen[next] {
                seen[next] = true;
                queue.push_back(next);
            }
        }
    }
    seen
}

/// Non-job writers of DOEFF207: the defk and deff reachable forward from the production entries (the same `production_entry_roots` as DOEFF143) that are the pairs declared by the contract's `:writes`
/// (a task Program that passes from a system job as a foundation value). The production entries are decided by the `:business-fakes` declaration,
/// so it is empty in a repo with no declaration or a repo that does not write `:outside-writers` (only the job's :writes are counted). Simulation-only definitions are not reached, so not counted.
pub(super) fn reachable_function_writers(root: &Path, architecture: &architecture::Architecture, hy: &HashMap<String, HyFileIndex>) -> BTreeSet<String> {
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
