//! The module granularity: k_mod — the connected components of the module's top-level definitions joined by the names they read of each other — and k_mod*,
//! the components left when each Bag Hub is unpacked.
//!
//! A method belongs to its type's node (an `impl` of a type defined elsewhere is a node of its own). A component of values only (constants nobody here reads)
//! is not counted: like a function that touches no field in LCOM4, it says nothing about how the module's work clusters.
//!
//! A type that implements a trait reads it when the module defines both: the trait and its implementations are one subject. A trait of another module or crate
//! (`Drop`, `Clone`) joins nothing, as types that share only such a trait have nothing to do with each other. An `impl` that holds no item is not seen.
//!
//! A type is counted with its parts (`parts` — the types and values that only its field declarations read): they are one node under the type's name, so a
//! record whose fields are gathered into record types measures as it did before. The parts are named beside the type in its component.
//!
//! A Bag Hub is a type or a value that at least `HUB_SHARE` of the module's other definitions (and at least `HUB_MIN_DEGREE`) read — one wide state record
//! that every function takes. Through it every definition looks joined (k_mod = 1); k_mod* removes the hub and joins two of its readers only when they read a
//! common field of it, so the islands it was hiding are counted. The same rule applies one level down: a field that at least `HUB_SHARE` of the hub's readers
//! read (`plan` of a stage's state) joins nothing, and a reader that touches at least half of the hub's fields (a constructor) joins nothing through them.
//! Calls between the readers still join them: a stage whose entry function calls every step is one island, not a bag.

use std::collections::{BTreeMap, BTreeSet};

use serde::Serialize;

use super::graph::UnionFind;
use super::ir::{Content, Declaration, Def, EntityKind, ModuleIr, TraitOrigin};
use super::parts::{counted_as, Candidate};

const HUB_MIN_DEGREE: usize = 6;
const HUB_SHARE: f64 = 0.25;

/// A Bag Hub of a module.
#[derive(Debug, Clone, Serialize)]
pub struct BagHub {
    pub name: String,
    pub degree: usize,
    pub fields: usize,
    /// The fields that join nothing because too many readers read them (a hub of its own, one level down).
    pub hub_fields: Vec<String>,
    /// The readers that join nothing through the fields because they touch at least half of them (a constructor, a `replace` of every field).
    pub glue_readers: Vec<String>,
}

/// The module granularity of one module.
#[derive(Debug, Clone, Serialize)]
pub struct ModuleGraph {
    pub definitions: usize,
    pub k_mod: usize,
    pub k_mod_star: usize,
    pub hubs: Vec<BagHub>,
    /// The components behind k_mod*, each the sorted names of its definitions, the largest first.
    pub islands: Vec<Vec<String>>,
}

/// One definition of the module with its methods.
struct Definition {
    name: String,
    kind: EntityKind,
    names: BTreeSet<String>,
    members: BTreeSet<String>,
    /// What it says outside its functions (`acts` too when it is a function or has a method).
    declaration: Declaration,
}

/// One node of the module graph: a definition with its parts.
struct Node {
    name: String,
    kind: EntityKind,
    names: BTreeSet<String>,
    members: BTreeSet<String>,
    /// The names of the parts counted as this type.
    parts: Vec<String>,
}

/// The definitions of the module in their order, a method and an item of an `impl` gathered into its type.
fn definitions(ir: &ModuleIr) -> Vec<Definition> {
    let mut out: Vec<Definition> = Vec::new();
    let mut at: BTreeMap<String, usize> = BTreeMap::new();
    let defined: BTreeSet<&str> = ir.defs.iter().filter(|def| def.owner.is_none()).map(|def| def.name.as_str()).collect();
    for def in &ir.defs {
        let name = def.owner.clone().unwrap_or_else(|| def.name.clone());
        let kind = if def.owner.is_some() { EntityKind::Type } else { def.content.kind() };
        let i = *at.entry(name.clone()).or_insert_with(|| {
            out.push(Definition { name, kind, names: BTreeSet::new(), members: BTreeSet::new(), declaration: Declaration::default() });
            out.len() - 1
        });
        out[i].names.extend(def.names.iter().cloned());
        out[i].members.extend(def.members.iter().cloned());
        out[i].names.extend(trait_read(def, &defined).map(str::to_string));
        match (&def.content, &def.owner) {
            (Content::Type(said) | Content::Value(said), None) => {
                out[i].declaration.names.extend(said.names.iter().cloned());
                out[i].declaration.acts |= said.acts;
            }
            // What a method or a constant of an `impl` reads is not read by the fields of its type.
            _ => out[i].declaration.acts = true,
        }
    }
    out
}

/// The trait an item of an `impl` makes its type read: the one the `impl` implements, when the trait and the type are both among `defined`, the module's own
/// definitions.
fn trait_read<'a>(def: &'a Def, defined: &BTreeSet<&str>) -> Option<&'a str> {
    let implemented = def.implements.as_ref().filter(|t| t.origin == TraitOrigin::ThisCrate)?;
    let own = |name: &str| defined.contains(name);
    (own(&implemented.name) && def.owner.as_deref().is_some_and(own)).then_some(implemented.name.as_str())
}

/// The nodes of the module graph: the definitions, each part gathered into the type it belongs to. A part reads nothing outside its type, so only its name
/// is kept.
fn nodes(definitions: Vec<Definition>, ir: &ModuleIr) -> Vec<Node> {
    let with_fields: BTreeSet<&str> = ir.types.iter().filter(|t| !t.fields.is_empty()).map(|t| t.name.as_str()).collect();
    let candidates: Vec<Candidate> = definitions
        .iter()
        .map(|d| Candidate {
            name: &d.name,
            names: &d.names,
            declaration: &d.declaration,
            has_fields: d.kind == EntityKind::Type && with_fields.contains(d.name.as_str()),
        })
        .collect();
    let owners = counted_as(&candidates);
    let mut parts: BTreeMap<usize, Vec<String>> = BTreeMap::new();
    for (i, &owner) in owners.iter().enumerate().filter(|(i, owner)| i != *owner) {
        parts.entry(owner).or_default().push(definitions[i].name.clone());
    }
    let whole = definitions.into_iter().enumerate().filter(|(i, _)| owners[*i] == *i);
    whole.map(|(i, Definition { name, kind, names, members, .. })| Node { name, kind, names, members, parts: parts.remove(&i).unwrap_or_default() }).collect()
}

fn counted(groups: Vec<Vec<usize>>, nodes: &[Node], skip: &BTreeSet<usize>) -> Vec<Vec<String>> {
    let mut out: Vec<Vec<String>> = groups
        .into_iter()
        .filter(|g| g.iter().any(|i| !skip.contains(i) && nodes[*i].kind != EntityKind::Value))
        .map(|g| {
            let held = g.iter().filter(|i| !skip.contains(i)).map(|&i| &nodes[i]);
            let mut names: Vec<String> = held.flat_map(|n| std::iter::once(&n.name).chain(&n.parts)).cloned().collect();
            names.sort();
            names
        })
        .collect();
    out.sort_by(|a, b| b.len().cmp(&a.len()).then_with(|| a.cmp(b)));
    out
}

pub(super) fn module_graph(ir: &ModuleIr) -> ModuleGraph {
    let written = definitions(ir);
    let definitions = written.iter().filter(|d| d.kind != EntityKind::Value).count();
    let nodes = nodes(written, ir);
    let index: BTreeMap<&str, usize> = nodes.iter().enumerate().map(|(i, n)| (n.name.as_str(), i)).collect();
    let mut adjacent: Vec<BTreeSet<usize>> = vec![BTreeSet::new(); nodes.len()];
    for (i, node) in nodes.iter().enumerate() {
        for j in node.names.iter().filter_map(|n| index.get(n.as_str())).filter(|&&j| j != i) {
            adjacent[i].insert(*j);
            adjacent[*j].insert(i);
        }
    }
    let mut plain = UnionFind::new(nodes.len());
    for (i, next) in adjacent.iter().enumerate() {
        next.iter().for_each(|&j| plain.union(i, j));
    }
    let none = BTreeSet::new();
    let k_mod = counted(plain.groups(), &nodes, &none).len();
    let floor = HUB_MIN_DEGREE.max((HUB_SHARE * nodes.len().saturating_sub(1) as f64).ceil() as usize);
    let hub_set: BTreeSet<usize> =
        (0..nodes.len()).filter(|&i| matches!(nodes[i].kind, EntityKind::Type | EntityKind::Value) && adjacent[i].len() >= floor).collect();
    let fields_of = |name: &str| -> Vec<String> {
        ir.types.iter().find(|t| t.name == name).map(|t| t.fields.iter().map(|f| f.replace('-', "_")).collect()).unwrap_or_default()
    };
    let mut unpacked = UnionFind::new(nodes.len());
    for (i, next) in adjacent.iter().enumerate().filter(|(i, _)| !hub_set.contains(i)) {
        next.iter().filter(|j| !hub_set.contains(j)).for_each(|&j| unpacked.union(i, j));
    }
    let mut hubs = Vec::new();
    for &hub in &hub_set {
        let fields = fields_of(&nodes[hub].name);
        let readers: Vec<usize> = adjacent[hub].iter().copied().filter(|r| !hub_set.contains(r)).collect();
        let touched = |r: usize| fields.iter().filter(|f| nodes[r].members.contains(*f)).count();
        let glue: BTreeSet<usize> = readers.iter().copied().filter(|&r| fields.len() >= 3 && touched(r) * 2 >= fields.len()).collect();
        // The same rule one level down: a field nearly every reader reads joins them only as the hub did.
        let field_floor = HUB_MIN_DEGREE.max((HUB_SHARE * readers.len() as f64).ceil() as usize);
        let mut hub_fields = Vec::new();
        for field in &fields {
            let of_field: Vec<usize> = readers.iter().copied().filter(|r| !glue.contains(r) && nodes[*r].members.contains(field)).collect();
            if of_field.len() >= field_floor {
                hub_fields.push(field.clone());
                continue;
            }
            of_field.windows(2).for_each(|w| unpacked.union(w[0], w[1]));
        }
        let mut glue_readers: Vec<String> = glue.iter().map(|&r| nodes[r].name.clone()).collect();
        glue_readers.sort();
        hubs.push(BagHub { name: nodes[hub].name.clone(), degree: adjacent[hub].len(), fields: fields.len(), hub_fields, glue_readers });
    }
    let islands = counted(unpacked.groups(), &nodes, &hub_set);
    ModuleGraph {
        definitions,
        k_mod,
        k_mod_star: if hub_set.is_empty() { k_mod } else { islands.len() },
        hubs,
        islands,
    }
}
