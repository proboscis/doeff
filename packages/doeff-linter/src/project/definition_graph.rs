//! The graph of which definition reaches which across the Hy files, and the readings of it that more than one rule asks for.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::Path;

use doeff_indexer::hy_index::{DefinitionKind, HyFileIndex, RawStrength};
use walkdir::WalkDir;

use crate::position::Range;
use super::{architecture, business_fakes, invariants, world_catalog};
use super::layer_files::under;
use super::paths::{glob_matches, relative_path};
use super::spans::innermost_definition;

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

/// A reading that resolves an effect's name (fully qualified) to the canonical name of its defining origin (the resolver of `crate::origins`), and the spellings that could not be resolved. The keys, table matching and layer judgments of DOEFF143, 157, 164, 167 and 206
/// read the names resolved here, on both the clause side and the table-row side (they do not match by import spelling — merely re-importing the same effect from an entry that re-exports it
/// changed the key and table rows stopped matching).
pub(super) struct EffectNames<'a> {
    pub(super) origins: crate::origins::Origins<'a>,
    /// Spellings that could not be resolved -> where first seen.
    pub(super) unresolved: BTreeMap<String, String>,
}

impl<'a> EffectNames<'a> {
    pub(super) fn new(origins: crate::origins::Origins<'a>) -> Self {
        Self { origins, unresolved: BTreeMap::new() }
    }

    /// The canonical name for the spelling `written` (a name written in file `from` — if none, looked up from the root origin only). If it cannot be resolved, the spelling is returned as is and the fact that it could not be resolved is
    /// remembered (shown in the findings — it does not silently fall back to the spelling).
    pub(super) fn name(&mut self, written: &str, from: Option<&str>, at: impl FnOnce() -> String) -> String {
        match self.origins.origin_from(written, from) {
            Some(origin) => origin,
            None => {
                self.unresolved.entry(written.to_string()).or_insert_with(at);
                written.to_string()
            }
        }
    }

    /// For a key `<path>::<handler>::<effect>` (a key without `::` is the effect's fully qualified name itself), the key with the effect part resolved to the canonical name.
    pub(super) fn key(&mut self, key: &str, at: impl FnOnce() -> String) -> String {
        match key.rsplit_once("::") {
            Some((place, effect)) => {
                let file = place.split("::").next();
                format!("{}::{}", place, self.name(effect, file, at))
            }
            None => self.name(key, None, at),
        }
    }

    /// A table (key -> reason) with keys resolved to canonical names, and the mapping from resolved key -> key written in the table. If two rows hit the same canonical key, it is reported.
    pub(super) fn table(&mut self, table: &BTreeMap<String, String>, dir: Option<&str>, problems: &mut Vec<String>) -> (BTreeMap<String, String>, BTreeMap<String, String>) {
        let mut out = BTreeMap::new();
        let mut written = BTreeMap::new();
        let shown = dir.unwrap_or("-");
        for (key, reason) in table {
            let canonical = self.key(key, || format!("table {} row {}", shown, key));
            if let Some(first) = written.insert(canonical.clone(), key.clone()) {
                problems.push(format!("rows {} and {} of table {} get the same key {} by the effect's defining-origin name — merge them into one row", first, key, shown, canonical));
            }
            out.insert(canonical, reason.clone());
        }
        (out, written)
    }

    /// Findings for the spellings that could not be resolved (one line per spelling).
    pub(super) fn problems(&self) -> Vec<String> {
        self.unresolved
            .iter()
            .map(|(written, at)| {
                format!("cannot resolve the defining origin of effect {} ({}) — neither the defining module's file nor a re-export leading to it was found. Matched by the spelling as written", written, at)
            })
            .collect()
    }
}

/// All the effect clauses in the graph, and their shapes (clauses of unread files are not counted). The shape of a clause is computed only once here, and DOEFF143, 155, 156, 157, 158, 164,
/// 167 and 206 read the same thing. If `names` is passed, the clause's effect is resolved to the canonical name of its defining origin (if not passed, the index's spelling as is — DOEFF155 and 156 match against the reference spelling).
pub(super) fn effect_clauses(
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

/// A service's entry definitions (the graph's clauses), and the entry spelling written in notices — the population of DOEFF136, 164 and 167, and the seeds from which reachability is traced. A service that writes `:entry-modules`
/// uses the definitions in those modules' files (a repo with no layer dirs — decided the same as DOEFF163's "code-holding service"),
/// and a service that does not uses the definitions under the entry-layer dir (`<root>/<dir>/entry`). A service with neither is None (not counted).
pub(super) fn entry_seeds(root: &str, service: &architecture::ArchService, graph: &DefinitionGraph) -> Option<(Vec<usize>, String)> {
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
