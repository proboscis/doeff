//! Judges what a test reaches: its kind, and the contract tests of world handlers and stand-ins.

use std::collections::{HashMap, HashSet};
use std::path::Path;

use doeff_indexer::hy_index;
use doeff_indexer::hy_index::{Definition, DefinitionKind, HyFileIndex, RawCatalog, RawCategory};

use crate::models::Severity;
use crate::position::Range;
use super::{architecture, python_reach, shared_forms, world_catalog};
use super::contract_breach::ContractTestBreach;
use super::definition_graph::{DefinitionGraph, Reach, definition_graph, definition_graph_with, range_inside, reach_seeds, resolve_in_by_name, running_nodes};
use super::draft::Draft;
use super::explain::Explain;
use super::layer_judge::definition_label;
use super::paths::declared_rel;
use super::rule::ProjectRule;
use super::spans::innermost_definition;

/// Reading of the marks of one test file (read once per file with the Hy reader — not re-read per deftest).
/// Module marks = the spelling of the value of a top-level `(val pytestmark value)` / `(setv pytestmark value)`. Deftest marks = start line of the deftest -> the sequence of spellings in :marks
/// (read the same way as doeff-hy's deftest — remove one fixture list `[..]` after the name, skip the leading string, and take :marks of the first dict).
/// Spellings in comments or in strings inside a test body are not marks. Deftests nested inside defadr and the like are also read.
struct FileMarks {
    module: Vec<String>,
    deftests: HashMap<usize, String>,
    /// The start lines of deftests that have a non-empty `:interpreters` (DOEFF137).
    interpreters: HashSet<usize>,
    /// Start line of deftest -> spellings of the elements of `:interpreters` that are symbols (DOEFF133 follows from the definition of the name constant and the assembly of the name -> assembly table).
    interpreter_symbols: HashMap<usize, Vec<String>>,
}

impl FileMarks {
    fn read(source: &str) -> FileMarks {
        use doeff_indexer::hy_index::reader::{Delim, Form, Node};
        let text = |form: &Form| source.get(form.span.start..form.span.end).unwrap_or("").to_string();
        let (forms, _) = shared_forms::read(source);
        let module = forms
            .iter()
            .filter_map(|form| match form.paren_items() {
                Some([head, name, value, ..])
                    if matches!(head.node, Node::Symbol) && matches!(text(head).as_str(), "val" | "setv") && text(name) == "pytestmark" =>
                {
                    Some(text(value))
                }
                _ => None,
            })
            .collect();
        // Byte position of the head of each line (look up the form's start line by binary search).
        let starts: Vec<usize> = std::iter::once(0).chain(source.match_indices('\n').map(|(at, _)| at + 1)).collect();
        let line_of = |form: &Form| starts.partition_point(|start| *start <= form.span.start).saturating_sub(1);
        let mut deftests = HashMap::new();
        let mut interpreters = HashSet::new();
        let mut interpreter_symbols = HashMap::new();
        let mut stack: Vec<&Form> = forms.iter().collect();
        while let Some(form) = stack.pop() {
            // A nested one is inside any parentheses (e.g. in the :tests [(deftest …) …] list of defadr).
            let Node::Seq { delim, items } = &form.node else { continue };
            stack.extend(items.iter());
            if *delim != Delim::Paren || !items.first().is_some_and(|head| text(head) == "deftest") {
                continue;
            }
            let mut body = items.get(2..).unwrap_or_default();
            if body.first().is_some_and(|form| form.bracket_items().is_some()) {
                body = &body[1..];
            }
            let options = body.iter().find(|form| !matches!(form.node, Node::Str { .. }));
            let option = |name: &str| match options.map(|options| &options.node) {
                Some(Node::Seq { delim: Delim::Brace, items }) => {
                    items.chunks(2).find(|pair| pair.first().is_some_and(|key| text(key) == name)).and_then(|pair| pair.get(1))
                }
                _ => None,
            };
            if let Some(marks) = option(":marks") {
                deftests.insert(line_of(form), text(marks));
            }
            // DOEFF137 only looks at whether the list is non-empty. DOEFF133 resolves the element symbols to the definitions of name constants and follows them (string elements are names that the conftest table looks up,
            // and cannot be resolved by the Hy index).
            if let Some(Node::Seq { items, .. }) = option(":interpreters").map(|value| &value.node) {
                if !items.is_empty() {
                    interpreters.insert(line_of(form));
                    let symbols: Vec<String> = items.iter().filter(|item| matches!(item.node, Node::Symbol)).map(text).collect();
                    if !symbols.is_empty() {
                        interpreter_symbols.insert(line_of(form), symbols);
                    }
                }
            }
        }
        FileMarks { module, deftests, interpreters, interpreter_symbols }
    }

    /// Whether a test definition has a non-empty `:interpreters` (an edge test — passing the same test through real and simulated interpreters, DOEFF137).
    fn runs_interpreters(&self, test: &Definition) -> bool {
        self.interpreters.contains(&(test.full_range.start.line as usize))
    }

    /// Spellings of the elements of a test definition's `:interpreters` that are symbols (DOEFF133).
    fn interpreter_symbols(&self, test: &Definition) -> &[String] {
        self.interpreter_symbols.get(&(test.full_range.start.line as usize)).map_or(&[], Vec::as_slice)
    }

    /// Whether a test definition or the module head has the edge mark `mark`. The mark's name is read in both the Python spelling (`real_world`) and the Hy spelling (`real-world`).
    fn carries(&self, test: &Definition, mark: &str) -> bool {
        let spellings = [mark.to_string(), mark.replace('_', "-")];
        let named = |text: &str| spellings.iter().any(|s| text.contains(&format!("\"{}\"", s)) || text.contains(&format!("mark.{}", s)));
        self.deftests.get(&(test.full_range.start.line as usize)).is_some_and(|marks| named(marks)) || self.module.iter().any(|value| named(value))
    }
}

/// DOEFF133: derives a test's kind from what it reaches. Builds the graph of edges between definitions (calls, references, nesting) once from the whole index, and follows in reverse from the outside-world side
/// (allow-list definitions, definitions that name a :wraps handler, definitions with strong raw I/O evidence) to find the set of "definitions that reach the outside world". If a deftest is in that set it is an edge (the :edge-mark is required); otherwise it is local (no mark).
/// Python tests are not counted (moved to deftest in R6).
/// For Python functions in the repo that a Hy definition names, follows their strong raw I/O evidence and the callees decided by name (Python functions, Hy definitions)
/// (python_reach). An unreadable Python module is named in the second answer (the report's errors).
pub(super) fn judge_test_kinds(
    root: &Path,
    architecture: &architecture::Architecture,
    hy: &HashMap<String, HyFileIndex>,
    catalog: &RawCatalog,
) -> (Vec<Draft>, Vec<String>) {
    let Some(mark) = architecture.edge_mark.as_deref() else { return (Vec::new(), Vec::new()) };
    let python = python_reach::PythonReach::new(root, catalog);
    let mut graph = definition_graph_with(architecture, hy, &|target| python.names_function(target));
    let by_name: HashMap<&str, usize> = graph
        .nodes
        .iter()
        .enumerate()
        .rev()
        .map(|(node, (rel, index))| (hy[*rel].definitions[*index].qualified_name.as_str(), node))
        .collect();
    // Symbols of a deftest's :interpreters -> the definitions of name constants, and the assembly that the module's name -> assembly table assigned to that name (the real side's assembly
    // reaches the network and cluster — the contract test is an edge on the real side). Python functions outside the index are followed by foreign, like other references.
    let marks_of: HashMap<String, FileMarks> = graph
        .rels
        .iter()
        .filter(|rel| hy[**rel].definitions.iter().any(|d| d.kind == DefinitionKind::Deftest))
        .filter_map(|rel| std::fs::read_to_string(root.join(rel.as_str())).ok().map(|source| (rel.to_string(), FileMarks::read(&source))))
        .collect();
    let subroots = architecture.world_handler_subroots();
    let mut tables: HashMap<String, HashMap<String, Vec<String>>> = HashMap::new();
    for rel in &graph.rels {
        let Some(marks) = marks_of.get(rel.as_str()) else { continue };
        let file = &hy[*rel];
        let first = graph.base[rel.as_str()];
        for (index, test) in file.definitions.iter().enumerate().filter(|(_, d)| d.kind == DefinitionKind::Deftest) {
            for symbol in marks.interpreter_symbols(test) {
                let Some(name) = file
                    .references
                    .iter()
                    .filter(|r| !r.member && (r.name == *symbol || r.mangled == *symbol) && range_inside(&r.range, &test.full_range))
                    .find_map(|r| r.target.clone())
                else {
                    continue;
                };
                let Some(constant) = resolve_in_by_name(rel, &name, &by_name, &subroots) else { continue };
                let (owner_rel, owner_idx) = graph.nodes[constant];
                let table = tables.entry(owner_rel.to_string()).or_insert_with(|| interpreter_table(root, owner_rel, &hy[owner_rel]));
                let constant_name = &hy[owner_rel].definitions[owner_idx].qualified_name;
                let assemblies = table.get(&name).or_else(|| table.get(constant_name)).cloned().unwrap_or_default();
                for target in std::iter::once(name).chain(assemblies) {
                    if let Some(callee) =
                        resolve_in_by_name(owner_rel, &target, &by_name, &subroots).or_else(|| resolve_in_by_name(rel, &target, &by_name, &subroots))
                    {
                        graph.callers[callee].push(first + index);
                    } else if python.names_function(&target) {
                        graph.foreign.push((first + index, target, false));
                    }
                }
            }
        }
    }
    let edge = |category: RawCategory| architecture.counts_as_edge(&[world_catalog::touch_of_raw(category)]);
    let mut answers: HashMap<String, python_reach::PythonReached> = HashMap::new();
    for (owner, target, is_carried) in std::mem::take(&mut graph.foreign) {
        let reached = answers.entry(target.clone()).or_insert_with(|| python.reach(&target, &edge, &|name| by_name.contains_key(name)));
        if let Some(trail) = &reached.world {
            let slot = if is_carried { &mut graph.world_carried[owner] } else { &mut graph.world[owner] };
            if slot.is_none() {
                *slot = Some(trail.join(" → "));
            }
        }
        for callee in reached.hy.iter().filter_map(|name| by_name.get(name.as_str())) {
            if *callee != owner {
                if is_carried { graph.carried[*callee].push(owner) } else { graph.callers[*callee].push(owner) }
            }
        }
    }
    let python_errors = python.errors();
    let running = running_nodes(&graph);
    let seeds: Vec<bool> = graph.world.iter().map(Option::is_some).collect();
    let carried_seeds: Vec<bool> = graph.world_carried.iter().map(Option::is_some).collect();
    let Reach { reaches, toward } = reach_seeds(&graph, &seeds, &carried_seeds, &running);
    let DefinitionGraph { rels, nodes, base, world, world_carried, .. } = graph;
    let world: Vec<Option<String>> = world.into_iter().zip(world_carried).map(|(w, c)| w.or(c)).collect();
    let name_of = |node: usize| -> String {
        let (rel, index) = nodes[node];
        hy[rel].definitions[index].name.clone()
    };
    let mut drafts = Vec::new();
    for rel in &rels {
        let file = &hy[*rel];
        let first = base[rel.as_str()];
        let tests: Vec<usize> = file.definitions.iter().enumerate().filter(|(_, d)| d.kind == DefinitionKind::Deftest).map(|(i, _)| i).collect();
        if tests.is_empty() {
            continue;
        }
        let Some(marks) = marks_of.get(rel.as_str()) else { continue };
        for index in tests {
            let test = &file.definitions[index];
            let edge = reaches[first + index];
            let marked = marks.carries(test, mark);
            if edge == marked {
                continue;
            }
            let mut reached = Vec::new();
            let mut at = first + index;
            while let Some(next) = toward[at] {
                reached.push(name_of(next));
                at = next;
            }
            if let Some(reason) = &world[at] {
                reached.push(reason.clone());
            }
            let message = if edge {
                format!("test {} reaches the outside world (edge — {}) but has no mark {}", test.name, reached.join(" → "), mark)
            } else {
                format!("test {} does not reach the outside world (local) but has the mark {}", test.name, mark)
            };
            drafts.push(Draft {
                rule: ProjectRule::TestKindMismatch,
                layer: None,
                rel: (*rel).clone(),
                path: root.join(rel.as_str()),
                range: test.range,
                message,
                detail: Some(format!("{}::{}", definition_label(test), if edge { "edge" } else { "local" })),
                base: Severity::Error,
                explain: Explain::TestKindMismatch { test: test.name.clone(), edge, mark: mark.to_string(), reached },
            });
        }
    }
    (drafts, python_errors)
}

/// DOEFF137: judges for each handler of the allow-list whether an edge test exists. Edge test = among deftests with a non-empty `:interpreters`, one that follows the same graph of edges between definitions as DOEFF133
/// and reaches that handler's definition (the elements of `:interpreters` are symbols of constants outside the file, so they are not resolved).
/// A handler with `:contract-test (none …)` with a reason is not judged; a `none` without a reason fires even if an edge test exists. The finding is positioned at the allow-list element in architecture.hy,
/// and the detail is the allow-list spelling (#1796).
/// For each pair in the stand-in list (:stand-ins), it also counts edge tests that reach both the stand-in and the real one (verified fake, Pact shape — run the same test through both
/// and compare the answers). The real one may be outside the index (a package such as doeff), in which case follow from the definitions that name the real one directly. The detail is "stand-in->real".
pub(super) fn judge_contract_tests(root: &Path, architecture: &architecture::Architecture, hy: &HashMap<String, HyFileIndex>) -> Vec<Draft> {
    let judged: Vec<&architecture::WorldHandler> =
        architecture.world_handlers.iter().filter(|h| !matches!(h.contract_test, architecture::ContractTest::Waived(_))).collect();
    let judged_stand_ins: Vec<&architecture::StandIn> =
        architecture.stand_ins.iter().filter(|s| !matches!(s.contract_test, architecture::ContractTest::Waived(_))).collect();
    if judged.is_empty() && judged_stand_ins.is_empty() {
        return Vec::new();
    }
    let graph = definition_graph(architecture, hy);
    let running = running_nodes(&graph);
    // Nodes of edge tests (deftests with a non-empty :interpreters) — read once per file.
    let mut contract_tests: Vec<usize> = Vec::new();
    for rel in &graph.rels {
        let file = &hy[*rel];
        let first = graph.base[rel.as_str()];
        let tests: Vec<usize> = file.definitions.iter().enumerate().filter(|(_, d)| d.kind == DefinitionKind::Deftest).map(|(i, _)| i).collect();
        if tests.is_empty() {
            continue;
        }
        let Ok(source) = std::fs::read_to_string(root.join(rel.as_str())) else { continue };
        let marks = FileMarks::read(&source);
        contract_tests.extend(tests.into_iter().filter(|index| marks.runs_interpreters(&file.definitions[*index])).map(|index| first + index));
    }
    let node_of: HashMap<&str, usize> = graph
        .nodes
        .iter()
        .enumerate()
        .rev()
        .map(|(node, (rel, index))| (hy[*rel].definitions[*index].qualified_name.as_str(), node))
        .collect();
    let rel = declared_rel(root, &architecture.path);
    let no_carried = vec![false; graph.nodes.len()];
    let mut drafts = Vec::new();
    for handler in judged {
        let target = handler.definition.target();
        let covered = || {
            node_of.get(target.as_str()).is_some_and(|&node| {
                let mut seeds = vec![false; graph.nodes.len()];
                seeds[node] = true;
                let reach = reach_seeds(&graph, &seeds, &no_carried, &running);
                contract_tests.iter().any(|test| reach.reaches[*test])
            })
        };
        let Some(breach) = contract_test_breach(&handler.contract_test, covered) else { continue };
        let spelling = handler.definition.spelling();
        let message = match breach {
            ContractTestBreach::NoEdgeTest => format!("allow-list handler {} has no edge test (a deftest with a non-empty :interpreters that reaches this handler)", spelling),
            ContractTestBreach::NoneWithoutReason => {
                format!("allow-list handler {} has no reason in :contract-test none (write the name of a test that explains why no edge test is required)", spelling)
            }
        };
        drafts.push(Draft {
            rule: ProjectRule::WorldHandlerWithoutContractTest,
            layer: None,
            rel: rel.clone(),
            path: architecture.path.clone(),
            range: handler.range,
            message,
            detail: Some(spelling.clone()),
            base: Severity::Error,
            explain: Explain::WorldHandlerWithoutContractTest { handler: spelling, breach },
        });
    }
    // Seeds are the definition of the name (if in the index), the definitions that name it directly (call, pass as a value, read an attribute — excluding inspection-only references and imports), and
    // the definitions that spell it as an interpreter name string (`"module:name"` / `"module:name@<variant>"`), followed in reverse. A real one outside the index (such as doeff's
    // handler) has no definition node, so only the definitions that name it become seeds.
    let subroots = architecture.world_handler_subroots();
    let spelled = if judged_stand_ins.is_empty() { HashMap::new() } else { spelled_handlers(root, &graph, hy, &node_of, &subroots) };
    let reach_of = |target: &str| -> Vec<bool> {
        let mut seeds = vec![false; graph.nodes.len()];
        if let Some(&node) = node_of.get(target) {
            seeds[node] = true;
        }
        for &node in spelled.get(target).into_iter().flatten() {
            seeds[node] = true;
        }
        let matches_target = |rel: &str, candidate: &str| -> bool {
            candidate == target
                || subroots.iter().any(|(dir_prefix, mod_prefix)| {
                    rel.starts_with(dir_prefix)
                        && target.strip_prefix(mod_prefix.as_str()).and_then(|rest| rest.strip_prefix('.')) == Some(candidate)
                })
        };
        for rel in &graph.rels {
            let file = &hy[*rel];
            let first = graph.base[rel.as_str()];
            let in_import = |range: &Range| file.imports.iter().any(|imp| imp.range.start <= range.start && range.end <= imp.range.end);
            let named = file
                .references
                .iter()
                .filter(|r| r.target.as_deref().is_some_and(|t| matches_target(rel, t)) && !r.inspected && !in_import(&r.range))
                .filter_map(|r| innermost_definition(&file.definitions, &r.range))
                .chain(file.calls.iter().filter(|c| c.target.as_deref().is_some_and(|t| matches_target(rel, t))).filter_map(|c| c.caller));
            for owner in named {
                seeds[first + owner] = true;
            }
        }
        reach_seeds(&graph, &seeds, &no_carried, &running).reaches
    };
    for stand_in in judged_stand_ins {
        let target = stand_in.definition.target();
        let covered = || {
            let (by_stand_in, by_real) = (reach_of(&target), reach_of(&stand_in.real.target()));
            contract_tests.iter().any(|test| by_stand_in[*test] && by_real[*test])
        };
        let Some(breach) = contract_test_breach(&stand_in.contract_test, covered) else { continue };
        let (spelling, real) = (stand_in.definition.spelling(), stand_in.real.spelling());
        let message = match breach {
            ContractTestBreach::NoEdgeTest => format!(
                "stand-in {} has no contract test of the same contract as real {} (a deftest with a non-empty :interpreters that reaches both the stand-in and the real one){}",
                spelling,
                real,
                if node_of.contains_key(target.as_str()) { "" } else { " (the stand-in's definition is not in the index)" }
            ),
            ContractTestBreach::NoneWithoutReason => {
                format!("stand-in {} has no reason in :contract-test none (write the name of a test that explains why no contract test is required)", spelling)
            }
        };
        drafts.push(Draft {
            rule: ProjectRule::WorldHandlerWithoutContractTest,
            layer: None,
            rel: rel.clone(),
            path: architecture.path.clone(),
            range: stand_in.range,
            message,
            detail: Some(format!("{}->{}", spelling, real)),
            base: Severity::Error,
            explain: Explain::StandInWithoutContractTest { stand_in: spelling, real, breach },
        });
    }
    drafts
}

/// Module name of the assembly for contract tests -> assembly table (`(val INTERPRETERS {name-constant assembly …})`) — among the pairs of dict literals, those whose key and value are
/// both symbols with resolvable names: the fully qualified name of the key -> the list of fully qualified names of the value (DOEFF133). Interpreter name constants are strings and do not name an assembly —
/// the assembly that runs is looked up by conftest from this table, so the table's pairs are read as edges from a name constant to an assembly.
fn interpreter_table(root: &Path, rel: &str, file: &HyFileIndex) -> HashMap<String, Vec<String>> {
    use doeff_indexer::hy_index::reader::{Delim, Form, Node};
    let mut out: HashMap<String, Vec<String>> = HashMap::new();
    let Ok(source) = std::fs::read_to_string(root.join(rel)) else { return out };
    let text = |form: &Form| source.get(form.span.start..form.span.end).unwrap_or("").to_string();
    let target_of = |symbol: &str| {
        file.references.iter().filter(|r| !r.member && (r.name == symbol || r.mangled == symbol)).find_map(|r| r.target.clone())
    };
    let (forms, _) = shared_forms::read(&source);
    let mut stack: Vec<&Form> = forms.iter().collect();
    while let Some(form) = stack.pop() {
        let Node::Seq { delim, items } = &form.node else { continue };
        stack.extend(items.iter());
        if *delim != Delim::Brace {
            continue;
        }
        for pair in items.chunks(2) {
            let [key, value] = pair else { continue };
            if !matches!(key.node, Node::Symbol) || !matches!(value.node, Node::Symbol) {
                continue;
            }
            if let (Some(key), Some(value)) = (target_of(&text(key)), target_of(&text(value))) {
                out.entry(key).or_default().push(value);
            }
        }
    }
    out
}

/// String literals inside a definition that are interpreter-name spellings `"module:name"` / `"module:name@<variant>"` — fully qualified name -> the clauses holding that string
/// (the counterpart pairs of DOEFF137). A contract test's assembly names the interpreter with a constant of the name string and connects it to the handler through a name -> assembly table,
/// so the constant's definition does not reference the handler (`(val OS-CONSOLE "controllers.foundation.console:os-console")`) — the spelling itself counts as naming it.
fn spelled_handlers(
    root: &Path,
    graph: &DefinitionGraph,
    hy: &HashMap<String, HyFileIndex>,
    node_of: &HashMap<&str, usize>,
    subroots: &[(String, String)],
) -> HashMap<String, Vec<usize>> {
    use doeff_indexer::hy_index::reader::{Form, Node, StrKind};
    let mut out: HashMap<String, Vec<usize>> = HashMap::new();
    for rel in &graph.rels {
        let Ok(source) = std::fs::read_to_string(root.join(rel.as_str())) else { continue };
        let definitions = &hy[*rel].definitions;
        let first = graph.base[rel.as_str()];
        let starts: Vec<usize> = std::iter::once(0).chain(source.match_indices('\n').map(|(at, _)| at + 1)).collect();
        let (forms, _) = shared_forms::read(&source);
        let mut stack: Vec<&Form> = forms.iter().collect();
        while let Some(form) = stack.pop() {
            let body = match &form.node {
                Node::Seq { items, .. } => {
                    stack.extend(items.iter());
                    continue;
                }
                Node::Str { kind: StrKind::Plain, body } => source.get(body.start..body.end).unwrap_or(""),
                _ => continue,
            };
            let spelling = body.split_once('@').map_or(body, |(head, _)| head);
            let Some(named) = architecture::DefinitionRef::parse(spelling) else { continue };
            // The innermost definition enclosing the string's line (the one that starts latest).
            let line = starts.partition_point(|start| *start <= form.span.start).saturating_sub(1);
            let owner = definitions
                .iter()
                .enumerate()
                .filter(|(_, d)| (d.full_range.start.line as usize) <= line && line <= d.full_range.end.line as usize)
                .max_by_key(|(_, d)| d.full_range.start)
                .map(|(index, _)| index);
            if let Some(owner) = owner {
                let raw_target = named.target();
                let resolved = if node_of.contains_key(raw_target.as_str()) {
                    raw_target
                } else {
                    subroots
                        .iter()
                        .filter(|(dir_prefix, _)| rel.starts_with(dir_prefix))
                        .map(|(_, mod_prefix)| format!("{}.{}", mod_prefix, raw_target))
                        .find(|qualified| node_of.contains_key(qualified.as_str()))
                        .unwrap_or(raw_target)
                };
                out.entry(resolved).or_default().push(first + owner);
            }
        }
    }
    out
}

/// Decides the DOEFF137 hits from a handler's edge-test declaration and whether the edge test reaches it (asked only when required).
fn contract_test_breach(declared: &architecture::ContractTest, covered: impl FnOnce() -> bool) -> Option<ContractTestBreach> {
    match declared {
        architecture::ContractTest::Waived(_) => None,
        architecture::ContractTest::NoneWithoutReason => Some(ContractTestBreach::NoneWithoutReason),
        architecture::ContractTest::Required => (!covered()).then_some(ContractTestBreach::NoEdgeTest),
    }
}

#[cfg(test)]
mod contract_test_breach_tests {
    use super::architecture::{ContractTest, ContractTestWaiver, TestNodeId};
    use super::*;

    fn node(text: &str) -> TestNodeId {
        TestNodeId::parse(text).unwrap()
    }

    #[test]
    fn waived_none_with_doeff_contract_test_passes_without_an_edge_test() {
        // DOEFF137: a none with a reason (the name of a contract test on the doeff side) does not fire even if there is no edge test.
        let waived = ContractTest::Waived(ContractTestWaiver::DoeffContractTest(node("packages/doeff-core-effects/tests/test_http.hy::test-contract")));
        assert_eq!(contract_test_breach(&waived, || false), None);
        let covered_here = ContractTest::Waived(ContractTestWaiver::CoveredByRepoTest(node("tests/test_main.hy::test-main")));
        assert_eq!(contract_test_breach(&covered_here, || false), None);
    }

    #[test]
    fn none_without_reason_rings_even_when_an_edge_test_exists() {
        // A none without a reason fires — even if an edge test reaches it, it fires as a declaration error (it is not passed silently, #1796).
        assert_eq!(contract_test_breach(&ContractTest::NoneWithoutReason, || false), Some(ContractTestBreach::NoneWithoutReason));
        assert_eq!(contract_test_breach(&ContractTest::NoneWithoutReason, || true), Some(ContractTestBreach::NoneWithoutReason));
    }

    #[test]
    fn required_rings_only_without_an_edge_test() {
        assert_eq!(contract_test_breach(&ContractTest::Required, || false), Some(ContractTestBreach::NoEdgeTest));
        assert_eq!(contract_test_breach(&ContractTest::Required, || true), None);
    }
}
