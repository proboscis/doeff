//! The type granularity: LCOM4 (the number DOEFF217 judges), TCC (Bieman & Kang 1995), and k_type* — the groups left when the hub methods are removed.
//!
//! A hub method is one that joins the type's groups only by touching (almost) everything: it touches every field of a type of 3 or more fields, or it is an
//! articulation point of the method graph and touches at least half of the fields (a constructor, a `to_dict`, a `replace` of every field). LCOM4 counts it
//! as the glue and reports 1; k_type* drops it and counts what remains, so one all-field method does not fake cohesion.

use std::collections::BTreeSet;

use serde::Serialize;

use super::graph::{articulation_points, lcom4_groups, MethodRef};
use super::ir::TypeShape;

/// The type granularity of one type.
#[derive(Debug, Clone, Serialize)]
pub struct TypeCohesion {
    pub name: String,
    pub line: usize,
    pub fields: usize,
    pub lcom4: usize,
    pub groups: Vec<Vec<String>>,
    /// The share of method pairs that touch a common field (1.0 with fewer than 2 methods), to 3 decimals.
    pub tcc: f64,
    pub hub_methods: Vec<String>,
    pub k_type_star: usize,
}

fn refs(shape: &TypeShape) -> Vec<MethodRef<'_>> {
    shape.methods.iter().map(|m| MethodRef { name: &m.name, fields: m.fields.iter().map(String::as_str).collect(), calls: &m.calls }).collect()
}

fn tcc(methods: &[MethodRef<'_>]) -> f64 {
    let n = methods.len();
    if n < 2 {
        return 1.0;
    }
    let mut joined = 0usize;
    for i in 0..n {
        for j in i + 1..n {
            if !methods[i].fields.is_disjoint(&methods[j].fields) {
                joined += 1;
            }
        }
    }
    let ratio = joined as f64 / (n * (n - 1) / 2) as f64;
    (ratio * 1000.0).round() / 1000.0
}

fn hubs(shape: &TypeShape, methods: &[MethodRef<'_>]) -> BTreeSet<usize> {
    let width = shape.fields.len();
    if width < 3 {
        return BTreeSet::new();
    }
    let touching: Vec<usize> = (0..methods.len()).filter(|&i| !methods[i].fields.is_empty()).collect();
    let mut adjacent = vec![BTreeSet::new(); touching.len()];
    for (a, &i) in touching.iter().enumerate() {
        for (b, &j) in touching.iter().enumerate().skip(a + 1) {
            let calls = methods[i].calls.contains(methods[j].name) || methods[j].calls.contains(methods[i].name);
            if calls || !methods[i].fields.is_disjoint(&methods[j].fields) {
                adjacent[a].insert(b);
                adjacent[b].insert(a);
            }
        }
    }
    let cut = articulation_points(&adjacent);
    touching
        .iter()
        .enumerate()
        .filter(|(a, &i)| {
            let share = methods[i].fields.len();
            share == width || (cut.contains(a) && share * 2 >= width)
        })
        .map(|(_, &i)| i)
        .collect()
}

pub(super) fn type_cohesion(shape: &TypeShape) -> TypeCohesion {
    let methods = refs(shape);
    let groups = lcom4_groups(&methods);
    let hub = hubs(shape, &methods);
    let rest: Vec<MethodRef<'_>> = methods
        .iter()
        .enumerate()
        .filter(|(i, _)| !hub.contains(i))
        .map(|(_, m)| MethodRef { name: m.name, fields: m.fields.clone(), calls: m.calls })
        .collect();
    let k_type_star = if hub.is_empty() { groups.len() } else { lcom4_groups(&rest).len() };
    let mut hub_methods: Vec<String> = hub.iter().map(|&i| methods[i].name.to_string()).collect();
    hub_methods.sort();
    hub_methods.dedup();
    TypeCohesion {
        name: shape.name.clone(),
        line: shape.line,
        fields: shape.fields.len(),
        lcom4: groups.len(),
        tcc: tcc(&methods),
        groups,
        hub_methods,
        k_type_star,
    }
}
