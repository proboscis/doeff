//! The type granularity: LCOM4 (the number DOEFF217 judges), TCC (Bieman & Kang 1995), and k_type* — the groups left when the hub methods are removed.
//!
//! A hub method is one that joins the type's groups only by touching (almost) everything: it touches every field of a type of 3 or more fields, or it is an
//! articulation point of the method graph and touches at least half of the fields (a constructor, a `to_dict`, a `replace` of every field). LCOM4 counts it
//! as the glue and reports 1; k_type* drops it and counts what remains, so one all-field method does not fake cohesion. k_type* also reads a method that
//! touches only fields holding a callable (`callable`) as touching no field: calling the function a field holds is not a use of the type's data.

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
    /// The number of groups left when the hub methods are removed and the methods that only call a callable field are read as touching no field (always
    /// `star_groups.len()`).
    pub k_type_star: usize,
    /// The groups left when the hub methods are removed, each the sorted names of its methods (`groups` when there is no hub).
    pub star_groups: Vec<Vec<String>>,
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

/// The methods as k_type* reads them: a method whose fields all hold a callable (it only calls the function a field holds — a record of functions, a
/// trait's adapter over closures) touches no field, since a call through a field says nothing about how the type's data clusters. A method that also touches
/// a data field keeps all of its fields, so the data fields count as before.
fn data_refs<'a>(shape: &TypeShape, methods: &[MethodRef<'a>]) -> Vec<MethodRef<'a>> {
    let delegates = |m: &MethodRef<'_>| m.fields.iter().all(|f| shape.callable.contains(*f));
    methods.iter().map(|m| MethodRef { name: m.name, fields: if delegates(m) { BTreeSet::new() } else { m.fields.clone() }, calls: m.calls }).collect()
}

pub(super) fn type_cohesion(shape: &TypeShape) -> TypeCohesion {
    let methods = refs(shape);
    let groups = lcom4_groups(&methods);
    let data = data_refs(shape, &methods);
    let hub = hubs(shape, &data);
    let rest: Vec<MethodRef<'_>> = data
        .iter()
        .enumerate()
        .filter(|(i, _)| !hub.contains(i))
        .map(|(_, m)| MethodRef { name: m.name, fields: m.fields.clone(), calls: m.calls })
        .collect();
    let star_groups = if hub.is_empty() && shape.callable.is_empty() { groups.clone() } else { lcom4_groups(&rest) };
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
        k_type_star: star_groups.len(),
        star_groups,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::project::entity_cohesion::ir::Method;

    fn method(name: &str, fields: &[&str]) -> Method {
        Method { name: name.to_string(), fields: fields.iter().map(|f| f.to_string()).collect(), calls: BTreeSet::new() }
    }

    #[test]
    fn the_star_groups_are_the_groups_left_after_the_hub_and_k_type_star_counts_them() {
        let shape = TypeShape {
            name: "FakeTurns".to_string(),
            line: 1,
            fields: vec!["outlooks".to_string(), "paces".to_string(), "asked_outlooks".to_string()],
            methods: vec![
                method("new", &["outlooks", "paces", "asked_outlooks"]),
                method("outlook", &["outlooks", "asked_outlooks"]),
                method("pace", &["paces"]),
            ],
            callable: BTreeSet::new(),
        };
        let t = type_cohesion(&shape);
        assert_eq!(t.lcom4, 1, "{:?}", t);
        assert_eq!(t.hub_methods, vec!["new".to_string()]);
        assert_eq!(t.star_groups, vec![vec!["outlook".to_string()], vec!["pace".to_string()]], "{:?}", t);
        assert_eq!(t.k_type_star, t.star_groups.len());
    }

    #[test]
    fn without_a_hub_the_star_groups_are_the_groups() {
        let shape = TypeShape {
            name: "Pair".to_string(),
            line: 1,
            fields: vec!["a".to_string(), "b".to_string()],
            methods: vec![method("a", &["a"]), method("b", &["b"])],
            callable: BTreeSet::new(),
        };
        let t = type_cohesion(&shape);
        assert!(t.hub_methods.is_empty());
        assert_eq!(t.star_groups, t.groups);
        assert_eq!(t.k_type_star, 2);
    }
}
