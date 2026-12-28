//! The function granularity: k_fn, and the branches on untransformed carriers and mode parameters.
//!
//! k_fn is the number of connected components of the bipartite graph between a function's outputs (its returned values — a returned tuple or dict literal is one
//! output per element — its effects, and its refusals) and the names they read, through the bindings that produced those names and the conditions they run
//! under (a slice graph after Weiser 1981; slice-based cohesion after Ott & Thuss 1993). Two standard steps come first, so that k = 1 cannot be faked:
//! - Bag Unpacking: a read of a field of a bag — an untransformed carrier (`argparse.Namespace`, a plain dict, the environment), `self`, or a record wider than
//!   `WIDE_FIELDS` — is a node of its own (`args.dry_run`), so two outputs that only share the bag are not joined by it;
//! - Helper Folding: a call to a private function of the module called from exactly one place is replaced by what the helper does with each argument (its
//!   returned parts feed the call's value, its effects become the caller's outputs), so cutting a function into single-use helpers does not lower k_fn.
//! A constant output (it reads no name) says nothing about which inputs it serves and is not counted; nor is one that reads only the exception its handler
//! caught (the log of a failure).
//!
//! A boundary parser is a function that reads a carrier and only returns or refuses, with a non-carrier declared result (`parse_cli(ns) -> RunMode`): it is
//! where branching on the carrier belongs. Outside it, a branch whose condition reads a carrier's field is an untransformed-carrier branch, and a branch on a
//! `bool` or optional parameter is a mode parameter — the local patch that adds a case without a type.

use std::collections::{BTreeMap, BTreeSet};

use serde::Serialize;

use super::graph::UnionFind;
use super::ir::{Access, CallSite, Content, Def, DefaultValue, EntityKind, ModuleIr, TraitOrigin, UnitKind};

/// A record wider than this many fields is a bag (its fields are read as nodes of their own).
pub(super) const WIDE_FIELDS: usize = 5;
/// The roots every program reads the environment through.
const ENVIRONMENT: &[&str] = &["os.environ", "env"];
/// The spellings of an annotation that make a parameter an untransformed carrier.
const CARRIER_TYPES: &[&str] = &[
    "Namespace", "dict", "Dict", "Mapping", "MutableMapping", "HashMap", "BTreeMap", "ArgMatches", "serde_json::Value", "Value", "Environ", "_Environ",
];

/// A branch on a carrier's field outside a boundary parser.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CarrierBranch {
    pub line: usize,
    pub read: String,
}

/// What kind of mode a parameter is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum ModeKind {
    Bool,
    Optional,
}

/// A `bool` or optional parameter a branch of the function reads.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ModeParam {
    pub name: String,
    pub kind: ModeKind,
    pub line: usize,
}

/// The function granularity of one function.
#[derive(Debug, Clone, Serialize)]
pub struct FunctionCohesion {
    pub name: String,
    pub line: usize,
    pub k_fn: usize,
    /// The lines of the outputs of each component (sorted).
    pub slices: Vec<Vec<usize>>,
    /// The single-use helpers folded into this function.
    pub folded_helpers: Vec<String>,
    /// The function this one is folded into (it is then judged as part of it).
    pub folded_into: Option<String>,
    pub boundary: bool,
    pub carrier_branches: Vec<CarrierBranch>,
    pub mode_params: Vec<ModeParam>,
    /// Whether another non-MainGuard definition in the same file reads this function's name.
    pub read_by_other: bool,
}

/// What a helper does with its parameters: per component of its outputs, the parameter slots it reads and whether it returns or causes an effect.
#[derive(Debug, Clone)]
struct Part {
    slots: BTreeSet<(Slot, Option<String>)>,
    returns: bool,
    effects: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum Slot {
    /// The helper's own `self` (the caller's `self` when both are methods of one type).
    Receiver,
    Param(usize),
}

/// The module context the functions are measured in.
pub(super) struct Context<'a> {
    ir: &'a ModuleIr,
    wide: BTreeSet<String>,
    values: BTreeSet<String>,
    helpers: BTreeMap<String, usize>,
    caller_of: BTreeMap<String, String>,
    readers: BTreeMap<String, BTreeSet<usize>>,
}

fn is_word_in(text: &str, word: &str) -> bool {
    let part = |c: char| c.is_alphanumeric() || c == '_';
    text.match_indices(word)
        .any(|(at, _)| !text[..at].chars().next_back().is_some_and(part) && !text[at + word.len()..].chars().next().is_some_and(part))
}

pub(super) fn is_carrier_type(annotation: &str) -> bool {
    CARRIER_TYPES.iter().any(|t| is_word_in(annotation, t))
}

fn is_optional(annotation: &str) -> bool {
    annotation.starts_with("Optional") || annotation.contains("| None") || annotation.contains("None |") || annotation.starts_with("Option<")
        || (annotation.starts_with("(|") && is_word_in(annotation, "None"))
}

impl<'a> Context<'a> {
    pub(super) fn new(ir: &'a ModuleIr) -> Context<'a> {
        let wide = ir.types.iter().filter(|t| t.fields.len() > WIDE_FIELDS).map(|t| t.name.clone()).collect();
        let values = ir.defs.iter().filter(|d| d.content.kind() == EntityKind::Value).map(|d| d.name.clone()).collect();
        // A helper is a private function called from exactly one place in the module (and not by itself).
        let mut calls: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
        for def in &ir.defs {
            for unit in def.content.body().iter().flat_map(|b| &b.units) {
                for call in &unit.calls {
                    calls.entry(call.callee.as_str()).or_default().push(def.name.as_str());
                }
            }
        }
        let mut named: BTreeMap<&str, Vec<usize>> = BTreeMap::new();
        for (i, def) in ir.defs.iter().enumerate().filter(|(_, d)| matches!(d.content.kind(), EntityKind::Function | EntityKind::MainGuard)) {
            named.entry(def.name.as_str()).or_default().push(i);
        }
        let (mut helpers, mut caller_of) = (BTreeMap::new(), BTreeMap::new());
        for (name, indexes) in named {
            let def = &ir.defs[indexes[0]];
            match calls.get(name).map(Vec::as_slice) {
                Some([caller]) if indexes.len() == 1 && def.private && *caller != name => {
                    helpers.insert(name.to_string(), indexes[0]);
                    caller_of.insert(name.to_string(), caller.to_string());
                }
                _ => {}
            }
        }
        let readers = other_readers(ir);
        Context { ir, wide, values, helpers, caller_of, readers }
    }

    /// Whether another non-MainGuard definition in the module reads this definition's name.
    fn is_read_by_other(&self, idx: usize, def: &Def) -> bool {
        self.readers.get(&def.name).is_some_and(|set| set.iter().any(|&other| other != idx))
    }

    /// The bags of a function: its carriers, `self`, and its parameters of a wide record.
    fn bags(&self, def: &Def) -> BTreeSet<String> {
        let mut out = self.carriers(def);
        out.insert("self".to_string());
        if let Some(body) = def.content.body() {
            for param in &body.params {
                if param.annotation.as_deref().is_some_and(|a| self.wide.iter().any(|w| is_word_in(a, w))) {
                    out.insert(param.name.clone());
                }
            }
        }
        out
    }

    /// The untransformed carriers of a function: its parameters of a carrier type, its locals bound from a carrier source, and the environment.
    fn carriers(&self, def: &Def) -> BTreeSet<String> {
        let mut out: BTreeSet<String> = ENVIRONMENT.iter().map(|s| s.to_string()).collect();
        if let Some(body) = def.content.body() {
            out.extend(body.carriers.iter().cloned());
            out.extend(body.params.iter().filter(|p| p.annotation.as_deref().is_some_and(is_carrier_type)).map(|p| p.name.clone()));
        }
        out
    }
}

/// The function graph of one function, built once and read by k_fn and the helper summary.
struct Slices {
    /// For each output (node `i` of the groups): its line and its kind.
    outputs: Vec<(usize, UnitKind)>,
    /// The groups of nodes that hold an output: outputs are `0..outputs.len()`, binding units follow up to `unit_count`, keys are `unit_count + key`.
    groups: Vec<Vec<usize>>,
    keys: BTreeMap<String, usize>,
    unit_count: usize,
}

fn key_of(access: &Access, allowed: &BTreeSet<String>, bags: &BTreeSet<String>) -> Option<String> {
    if !allowed.contains(&access.root) {
        return None;
    }
    match &access.field {
        Some(field) if bags.contains(&access.root) => Some(format!("{}.{}", access.root, field)),
        _ => Some(access.root.clone()),
    }
}

fn parse_spelled(spelled: &str) -> Access {
    match spelled.split_once('.') {
        Some((root, field)) => Access::field(root, field.split('.').next().unwrap_or(field)),
        None => Access::name(spelled),
    }
}

/// The reads a call contributes in the caller: the arguments flattened, or — for a folded helper — what the helper does with each argument.
fn mapped(call: &CallSite, parts: &[Part], helper: &Def) -> (Vec<Access>, Vec<Vec<Access>>) {
    let params = helper.content.body().map(|b| b.params.as_slice()).unwrap_or(&[]);
    let skip = usize::from(helper.owner.is_some() && params.first().is_some_and(|p| p.name == "self" || p.name == "cls"));
    let positional: Vec<&Vec<Access>> = call.args.iter().filter(|(k, _)| k.is_none()).map(|(_, r)| r).collect();
    let arg_of = |index: usize| -> Vec<Access> {
        let name = params.get(index).map(|p| p.name.as_str()).unwrap_or("");
        if let Some((_, reads)) = call.args.iter().find(|(k, _)| k.as_deref() == Some(name)) {
            return reads.clone();
        }
        index.checked_sub(skip).and_then(|p| positional.get(p)).map(|r| (*r).clone()).unwrap_or_default()
    };
    let (mut value, mut effects) = (Vec::new(), Vec::new());
    for part in parts {
        let mut reads = Vec::new();
        for (slot, field) in &part.slots {
            match slot {
                // The helper's own `self` is the call's receiver: the caller's `self` for `self.f(x)`, the field or the local it is called on for
                // `self.inner.f(x)` and `conn.f()` — not the caller's `self`, which the other type's helper does not read.
                Slot::Receiver => match &call.receiver {
                    Some(receiver) => {
                        for access in receiver {
                            reads.push(match (&access.field, field) {
                                (None, Some(f)) => Access::field(&access.root, f),
                                _ => access.clone(),
                            });
                        }
                    }
                    None => reads.push(Access { root: "self".to_string(), field: field.clone() }),
                },
                Slot::Param(index) => {
                    for access in arg_of(*index) {
                        reads.push(match (&access.field, field) {
                            (None, Some(f)) => Access::field(&access.root, f),
                            _ => access,
                        });
                    }
                }
            }
        }
        if part.returns {
            value.extend(reads);
        } else if part.effects {
            effects.push(reads);
        }
    }
    (value, effects)
}

struct Measurer<'a, 'c> {
    ctx: &'a Context<'c>,
    summaries: BTreeMap<String, Option<Vec<Part>>>,
}

impl Measurer<'_, '_> {
    fn summary(&mut self, name: &str) -> Option<Vec<Part>> {
        if let Some(known) = self.summaries.get(name) {
            return known.clone();
        }
        self.summaries.insert(name.to_string(), None);
        let ctx = self.ctx;
        let def = &ctx.ir.defs[*ctx.helpers.get(name)?];
        let (slices, _) = self.slices(def);
        let params: Vec<&str> = def.content.body().iter().flat_map(|b| b.params.iter().map(|p| p.name.as_str())).collect();
        let parts = slices
            .groups
            .iter()
            .filter_map(|group| {
                let outputs: Vec<UnitKind> = group.iter().filter(|&&n| n < slices.outputs.len()).map(|&n| slices.outputs[n].1).collect();
                if outputs.is_empty() {
                    return None;
                }
                let mut slots = BTreeSet::new();
                for (key, &index) in &slices.keys {
                    if !group.contains(&(slices.unit_count + index)) {
                        continue;
                    }
                    let access = parse_spelled(key);
                    if access.root == "self" {
                        slots.insert((Slot::Receiver, access.field.clone()));
                    } else if let Some(p) = params.iter().position(|p| *p == access.root) {
                        slots.insert((Slot::Param(p), access.field.clone()));
                    }
                }
                Some(Part {
                    slots,
                    returns: outputs.iter().any(|k| matches!(k, UnitKind::Return | UnitKind::Raise)),
                    effects: outputs.contains(&UnitKind::Effect),
                })
            })
            .collect::<Vec<_>>();
        self.summaries.insert(name.to_string(), Some(parts.clone()));
        Some(parts)
    }

    /// The slice graph of a function: node `i < unit_count` is an output (a unit or a folded effect), the rest are name keys. Also the helpers folded in.
    fn slices(&mut self, def: &Def) -> (Slices, Vec<String>) {
        let Some(body) = def.content.body() else {
            return (Slices { outputs: Vec::new(), groups: Vec::new(), keys: BTreeMap::new(), unit_count: 0 }, Vec::new());
        };
        // These units only give a value its name: they are no outputs.
        let is_binding = |kind: UnitKind| matches!(kind, UnitKind::Bind | UnitKind::Caught);
        let bags = self.ctx.bags(def);
        let mut allowed: BTreeSet<String> = body.params.iter().map(|p| p.name.clone()).collect();
        allowed.extend(body.units.iter().filter(|u| is_binding(u.kind)).flat_map(|u| u.binds.iter().cloned()));
        allowed.extend(body.carriers.iter().cloned());
        allowed.extend(self.ctx.values.iter().cloned());
        allowed.extend(ENVIRONMENT.iter().map(|s| s.to_string()));
        allowed.insert("self".to_string());
        // (node, the reads it joins, the keys it binds) for each unit and each folded effect.
        let mut nodes: Vec<(usize, UnitKind, Vec<Access>, Vec<String>)> = Vec::new();
        let mut folded = Vec::new();
        for unit in &body.units {
            let mut reads: Vec<Access> = unit.uses.iter().chain(&unit.conds).cloned().collect();
            for call in &unit.calls {
                let foldable = self.ctx.helpers.get(&call.callee).filter(|_| call.callee != def.name).copied();
                match foldable.and_then(|i| self.summary(&call.callee).map(|parts| (i, parts))) {
                    Some((i, parts)) => {
                        let (value, effects) = mapped(call, &parts, &self.ctx.ir.defs[i]);
                        reads.extend(value);
                        for effect in effects {
                            nodes.push((unit.line, UnitKind::Effect, effect.into_iter().chain(unit.conds.iter().cloned()).collect(), Vec::new()));
                        }
                        folded.push(call.callee.clone());
                    }
                    None => reads.extend(call.args.iter().flat_map(|(_, r)| r.iter().cloned())),
                }
            }
            let binds = match unit.kind {
                kind if is_binding(kind) => unit.binds.clone(),
                _ => unit.binds.iter().filter_map(|b| key_of(&parse_spelled(b), &allowed, &bags)).collect(),
            };
            nodes.push((unit.line, unit.kind, reads, binds));
        }
        let analyzed: Vec<(usize, UnitKind, BTreeSet<String>, Vec<String>)> = nodes
            .into_iter()
            .map(|(line, kind, reads, binds)| (line, kind, reads.iter().filter_map(|a| key_of(a, &allowed, &bags)).collect(), binds))
            .collect();
        let caught: BTreeSet<&String> = body.units.iter().filter(|u| u.kind == UnitKind::Caught).flat_map(|u| &u.binds).collect();
        let is_output = |kind: UnitKind, reads: &BTreeSet<String>| !is_binding(kind) && reads.iter().any(|read| !caught.contains(read));
        // Nodes: the outputs first, then the binding units, then the keys (offset by unit_count).
        let out_count = analyzed.iter().filter(|(_, kind, reads, _)| is_output(*kind, reads)).count();
        let (mut next_output, mut next_binder) = (0, out_count);
        let mut keys: BTreeMap<String, usize> = BTreeMap::new();
        let mut edges: Vec<(usize, usize)> = Vec::new();
        let mut outputs = Vec::new();
        for (line, kind, reads, binds) in &analyzed {
            let index = if is_output(*kind, reads) {
                outputs.push((*line, *kind));
                next_output += 1;
                next_output - 1
            } else {
                next_binder += 1;
                next_binder - 1
            };
            for key in reads.iter().chain(binds.iter()) {
                let next = keys.len();
                edges.push((index, *keys.entry(key.clone()).or_insert(next)));
            }
        }
        let unit_count = next_binder;
        let mut sets = UnionFind::new(unit_count + keys.len());
        for (node, key) in edges {
            sets.union(node, unit_count + key);
        }
        let groups = sets.groups().into_iter().filter(|g| g.iter().any(|&n| n < out_count)).collect();
        (Slices { outputs, groups, keys, unit_count }, folded)
    }

    fn measure(&mut self, idx: usize, def: &Def) -> FunctionCohesion {
        let (slices, mut folded) = self.slices(def);
        folded.sort();
        folded.dedup();
        let out_count = slices.outputs.len();
        let mut lines: Vec<Vec<usize>> = slices
            .groups
            .iter()
            .map(|g| {
                let mut l: Vec<usize> = g.iter().filter(|&&n| n < out_count).map(|&n| slices.outputs[n].0).collect();
                l.sort();
                l.dedup();
                l
            })
            .collect();
        lines.sort();
        let carriers = self.ctx.carriers(def);
        let boundary = is_boundary(def, &carriers, &slices);
        let (carrier_branches, mode_params) = if boundary { (Vec::new(), Vec::new()) } else { (carrier_branches(def, &carriers), mode_params(def)) };
        FunctionCohesion {
            name: qualified(def),
            line: def.line,
            k_fn: lines.len(),
            slices: lines,
            folded_helpers: folded,
            folded_into: self.ctx.caller_of.get(&def.name).cloned(),
            boundary,
            carrier_branches,
            mode_params,
            read_by_other: self.ctx.is_read_by_other(idx, def),
        }
    }
}

/// Maps each referenced name or member name to the indices of non-MainGuard definitions that read it.
fn other_readers(ir: &ModuleIr) -> BTreeMap<String, BTreeSet<usize>> {
    let mut readers = BTreeMap::<String, BTreeSet<usize>>::new();
    for (idx, def) in ir.defs.iter().enumerate() {
        match &def.content {
            Content::MainGuard(_) => {}
            Content::Type(decl) => {
                for name in &decl.names {
                    readers.entry(name.clone()).or_default().insert(idx);
                }
            }
            Content::Function(_) | Content::Value(_) => {
                for name in def.names.iter().chain(&def.members) {
                    readers.entry(name.clone()).or_default().insert(idx);
                }
            }
        }
    }
    readers
}

pub(super) fn qualified(def: &Def) -> String {
    match &def.owner {
        Some(owner) => format!("{}.{}", owner, def.name),
        None => def.name.clone(),
    }
}

/// The reads the arguments of `calls` hand over.
fn handed(calls: &[CallSite]) -> impl Iterator<Item = &Access> {
    calls.iter().flat_map(|call| call.args.iter().flat_map(|(_, reads)| reads))
}

/// Whether the function is a boundary parser: it reads a carrier, only returns or refuses, and declares a non-carrier result (or is named `parse…`).
fn is_boundary(def: &Def, carriers: &BTreeSet<String>, slices: &Slices) -> bool {
    let Some(body) = def.content.body() else { return false };
    let reads_carrier = body.units.iter().any(|u| {
        u.uses.iter().chain(&u.conds).chain(handed(&u.calls)).any(|a| carriers.contains(&a.root))
    });
    let pure = slices.outputs.iter().all(|(_, kind)| *kind != UnitKind::Effect);
    let typed = match body.returns.as_deref() {
        Some(returns) => !is_carrier_type(returns) && returns != "None",
        None => def.name.starts_with("parse"),
    };
    reads_carrier && pure && typed
}

fn carrier_branches(def: &Def, carriers: &BTreeSet<String>) -> Vec<CarrierBranch> {
    let mut out: Vec<CarrierBranch> = Vec::new();
    for branch in def.content.body().iter().flat_map(|b| &b.branches) {
        for access in branch.uses.iter().chain(handed(&branch.calls)).filter(|a| a.field.is_some() && carriers.contains(&a.root)) {
            let found = CarrierBranch { line: branch.line, read: access.spelled() };
            if !out.contains(&found) {
                out.push(found);
            }
        }
    }
    out
}

/// The bool and optional parameters the conditions of the body read themselves. One only handed to a function whose answer a condition tests is not: the
/// callee decides on it. A method of another crate's trait is not judged: the trait decides its signature (as Clippy's
/// `fn_params_excessive_bools` skips trait impls); a trait of the same crate is the author's to change, so its implementations still are.
fn mode_params(def: &Def) -> Vec<ModeParam> {
    let Some(body) = def.content.body() else { return Vec::new() };
    if def.implements.as_ref().is_some_and(|t| t.origin == TraitOrigin::Foreign) {
        return Vec::new();
    }
    let mut out = Vec::new();
    for param in body.params.iter().filter(|p| p.name != "self" && p.name != "cls") {
        let annotation = param.annotation.as_deref().unwrap_or("");
        let kind = if annotation == "bool" || param.default == Some(DefaultValue::Bool) {
            ModeKind::Bool
        } else if is_optional(annotation) || param.default == Some(DefaultValue::None) {
            ModeKind::Optional
        } else {
            continue;
        };
        if let Some(branch) = body.branches.iter().find(|b| b.uses.iter().any(|a| a.root == param.name)) {
            out.push(ModeParam { name: param.name.clone(), kind, line: branch.line });
        }
    }
    out
}

/// The function granularity of every function of the module (methods named `Type.method`).
pub(super) fn functions(ctx: &Context<'_>) -> Vec<FunctionCohesion> {
    let mut measurer = Measurer { ctx, summaries: BTreeMap::new() };
    ctx.ir
        .defs
        .iter()
        .enumerate()
        .filter(|(_, d)| matches!(d.content.kind(), EntityKind::Function | EntityKind::MainGuard))
        .map(|(i, d)| measurer.measure(i, d))
        .collect()
}
