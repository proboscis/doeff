//! The graph of the edges between the Hy definitions of a repo.

use std::collections::{BTreeSet, HashMap};

use doeff_indexer::hy_index::{DefinitionKind, HyFileIndex, RawStrength};

use crate::position::Range;
use super::architecture;
use super::spans::innermost_definition;
use super::world_catalog;

/// Whether definition range inner is inside outer (the same range is not nested).
pub(super) fn range_inside(inner: &Range, outer: &Range) -> bool {
    outer.start <= inner.start && inner.end <= outer.end && inner != outer
}

/// The graph of edges between definitions (calls, references, nesting) — built once from the whole index (used by DOEFF133 and 136).
pub(super) struct DefinitionGraph<'h> {
    pub(super) rels: Vec<&'h String>,
    /// One definition = one node (in file order, then index order within a file).
    pub(super) nodes: Vec<(&'h str, usize)>,
    pub(super) base: HashMap<&'h str, usize>,
    /// world[n] = the reason that definition itself touches the outside world (the spelling of an allow-list definition, the spelling of a :wraps handler, the name of raw I/O evidence).
    pub(super) world: Vec<Option<String>>,
    /// callers[n] = definitions that reach n (the reverse direction of edges).
    pub(super) callers: Vec<Vec<usize>>,
    /// world_carried[n] = the reason it touches the outside world inside a system value (the body of defsystem, the arguments of :carriers in :systems).
    pub(super) world_carried: Vec<Option<String>>,
    /// carried[n] = definitions that reach n by an edge inside a system value (only carried as a system value; edges that do not run here).
    pub(super) carried: Vec<Vec<usize>>,
    /// runs[n] = that definition names an entry that runs systems (:runners in :systems).
    pub(super) runs: Vec<bool>,
    /// References outside the index (node, the fully qualified name named, whether inside a system value) — only names that the `foreign` passed at build time accepted (DOEFF133's
    /// Python functions).
    pub(super) foreign: Vec<(usize, String, bool)>,
}

pub(super) fn definition_graph<'h>(architecture: &architecture::Architecture, hy: &'h HashMap<String, HyFileIndex>) -> DefinitionGraph<'h> {
    definition_graph_with(architecture, hy, &|_| false)
}

/// Resolves a reference/call target written in file `rel` against `by_name` (which stores repo-root-relative `qualified_name`s).
/// When `target` is not directly in `by_name` and `subroots` (from `:world-handler-places`) has a directory prefix containing `rel`,
/// retries with that subroot's mangled module prefix (so e.g. `agent-env/cli/tests/` importing `agora_cli.foundation.http` connects to `agent_env.cli.agora_cli.foundation.http`).
pub(super) fn resolve_in_by_name(rel: &str, target: &str, by_name: &HashMap<&str, usize>, subroots: &[(String, String)]) -> Option<usize> {
    if let Some(&node) = by_name.get(target) {
        return Some(node);
    }
    for (dir_prefix, mod_prefix) in subroots {
        if rel.starts_with(dir_prefix) {
            let qualified = format!("{}.{}", mod_prefix, target);
            if let Some(&node) = by_name.get(qualified.as_str()) {
                return Some(node);
            }
        }
    }
    None
}

/// Builds the graph of edges between definitions, and among names outside the index, leaves the references that foreign accepts in the `foreign` field (not as edges — the reading side decides).
pub(super) fn definition_graph_with<'h>(
    architecture: &architecture::Architecture,
    hy: &'h HashMap<String, HyFileIndex>,
    foreign: &dyn Fn(&str) -> bool,
) -> DefinitionGraph<'h> {
    let subroots = architecture.world_handler_subroots();
    let listed: HashMap<String, (String, Vec<architecture::WorldTouch>)> =
        architecture.world_handlers.iter().map(|h| (h.definition.target(), (h.definition.spelling(), h.touches.clone()))).collect();
    let catalog = architecture.world_catalog();
    let wrapped = catalog.world_targets(architecture);
    let static_readers: BTreeSet<String> = architecture.static_readers.iter().map(|r| r.target()).collect();
    // What builds a system value = :carriers and the index's defsystem definitions (the foundation of the arguments of their calls is carried as a system value).
    let carriers: BTreeSet<String> = architecture
        .systems
        .iter()
        .flat_map(|s| s.carriers.iter().map(|r| r.target()))
        .chain(architecture.systems.iter().flat_map(|_| {
            hy.values().flat_map(|f| f.definitions.iter().filter(|d| d.kind == DefinitionKind::Defsystem).map(|d| d.qualified_name.clone()))
        }))
        .collect();
    let runners: BTreeSet<String> = architecture.systems.iter().flat_map(|s| s.runners.iter().map(|r| r.target())).collect();
    let mut rels: Vec<&String> = hy.keys().collect();
    rels.sort();
    // One definition = one node (in file order, then index order within a file).
    let mut nodes: Vec<(&str, usize)> = Vec::new();
    let mut base: HashMap<&str, usize> = HashMap::new();
    let mut by_name: HashMap<&str, usize> = HashMap::new();
    for rel in &rels {
        base.insert(rel.as_str(), nodes.len());
        for (index, definition) in hy[*rel].definitions.iter().enumerate() {
            by_name.entry(definition.qualified_name.as_str()).or_insert(nodes.len());
            nodes.push((rel.as_str(), index));
        }
    }
    // world[n] = the reason that definition itself touches the outside world (the spelling of an allow-list definition, the spelling of a :wraps handler, the name of raw I/O evidence).
    let mut world: Vec<Option<String>> = vec![None; nodes.len()];
    // callers[n] = definitions that reach n (the reverse direction of edges).
    let mut callers: Vec<Vec<usize>> = vec![Vec::new(); nodes.len()];
    let mut world_carried: Vec<Option<String>> = vec![None; nodes.len()];
    let mut carried: Vec<Vec<usize>> = vec![Vec::new(); nodes.len()];
    let mut runs: Vec<bool> = vec![false; nodes.len()];
    let mut foreign_spots: Vec<(usize, String, bool)> = Vec::new();
    for rel in &rels {
        let file = &hy[*rel];
        let first = base[rel.as_str()];
        let definitions = &file.definitions;
        for (index, definition) in definitions.iter().enumerate() {
            // Only the :edge-touches targets count as an edge (an allow-list definition by its :touches, raw I/O by the classification of the evidence).
            if let Some((spelling, _)) = listed.get(&definition.qualified_name).filter(|(_, t)| architecture.counts_as_edge(t)) {
                world[first + index] = Some(spelling.clone());
            } else if let Some(evidence) = definition
                .raw
                .direct
                .iter()
                .find(|e| e.strength == RawStrength::Strong && architecture.counts_as_edge(&[world_catalog::touch_of_raw(e.category)]))
            {
                world[first + index] = Some(evidence.name.clone());
            }
        }
        // Nesting: an outer definition reaches what the inner definition reaches (arrange in start order and look up the parent with a stack of open definitions).
        let mut order: Vec<usize> = (0..definitions.len()).collect();
        order.sort_by(|a, b| definitions[*a].full_range.start.cmp(&definitions[*b].full_range.start).then(definitions[*b].full_range.end.cmp(&definitions[*a].full_range.end)));
        let mut open: Vec<usize> = Vec::new();
        for index in order {
            while open.last().is_some_and(|top| !range_inside(&definitions[index].full_range, &definitions[*top].full_range)) {
                open.pop();
            }
            if let Some(parent) = open.last() {
                callers[first + index].push(first + *parent);
            }
            open.push(index);
        }
        let in_import = |range: &Range| file.imports.iter().any(|imp| imp.range.start <= range.start && range.end <= imp.range.end);
        // References inside the arguments of calls to read-only receivers (:static-readers) are only read as values and not executed — they are not edges.
        let read_only: Vec<&Range> =
            file.calls.iter().filter(|c| c.target.as_deref().is_some_and(|t| static_readers.contains(t))).map(|c| &c.form_range).collect();
        let only_read = |range: &Range| read_only.iter().any(|form| range_inside(range, form));
        // Names inside a system value (the arguments of :carriers calls, the body of defsystem) are edges that are only carried as a system value (#1390).
        let carrier_forms: Vec<&Range> =
            file.calls.iter().filter(|c| c.target.as_deref().is_some_and(|t| carriers.contains(t))).map(|c| &c.form_range).collect();
        let in_carrier = |range: &Range| carrier_forms.iter().any(|form| range_inside(range, form));
        // Look only at names that become edges (index definitions or :wraps handlers) — do not look up the owner definitions of other names.
        let known = |t: &str| resolve_in_by_name(rel, t, &by_name, &subroots).is_some() || wrapped.contains_key(t) || runners.contains(t);
        let interesting = |t: &str| known(t) || foreign(t);
        // A reference that only inspects a value (a comparison form or an operand of assert — the index's `Reference::inspected`) does not call, wrap or pass the named value, so
        // it is not an edge. References that call, put in a with-handlers list, pass as an argument of another definition, or read an attribute outside a comparison are edges as before.
        let spots = file
            .references
            .iter()
            .filter(|r| r.target.as_deref().is_some_and(interesting) && !in_import(&r.range) && !only_read(&r.range) && !r.inspected)
            .filter_map(|r| r.target.as_deref().map(|t| (t, innermost_definition(definitions, &r.range), in_carrier(&r.range))))
            .chain(file.calls.iter().filter_map(|c| {
                c.target.as_deref().filter(|t| interesting(t)).map(|t| (t, c.caller, in_carrier(&c.range)))
            }));
        for (target, owner, inside_carrier) in spots {
            let Some(owner_index) = owner else { continue };
            let owner = first + owner_index;
            // A repo that does not declare :systems works as before (edges inside defsystem are ordinary edges — the entry is unknown, so the inside of a system is not counted separately).
            let is_carried = architecture.systems.is_some() && (inside_carrier || definitions[owner_index].kind == DefinitionKind::Defsystem);
            if !known(target) {
                foreign_spots.push((owner, target.to_string(), is_carried));
                continue;
            }
            if runners.contains(target) {
                runs[owner] = true;
                continue;
            }
            if let Some((spelling, _, touches)) = wrapped.get(target) {
                // Rows the catalog does not count (rows that can be written in :wraps only during migration) do not touch the outside world.
                let counted = catalog.handlers.get(target).is_some_and(|h| h.counts());
                if counted && architecture.counts_as_edge(touches) {
                    let slot = if is_carried { &mut world_carried[owner] } else { &mut world[owner] };
                    if slot.is_none() {
                        *slot = Some(spelling.clone());
                    }
                }
            } else if let Some(callee) = resolve_in_by_name(rel, target, &by_name, &subroots) {
                if callee != owner {
                    if is_carried { carried[callee].push(owner) } else { callers[callee].push(owner) }
                }
            }
        }
    }
    DefinitionGraph { rels, nodes, base, world, callers, world_carried, carried, runs, foreign: foreign_spots }
}
