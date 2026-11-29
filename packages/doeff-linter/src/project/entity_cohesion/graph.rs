//! The graph operations every granularity shares: union-find, connected components, articulation points, and the LCOM4 groups of a type's functions (also the
//! one algorithm behind DOEFF217 in srp_metrics).

use std::collections::{BTreeMap, BTreeSet};

/// Union-find over `0..n` with path halving.
pub(crate) struct UnionFind {
    parent: Vec<usize>,
}

impl UnionFind {
    pub(crate) fn new(n: usize) -> UnionFind {
        UnionFind { parent: (0..n).collect() }
    }

    pub(crate) fn find(&mut self, mut i: usize) -> usize {
        while self.parent[i] != i {
            self.parent[i] = self.parent[self.parent[i]];
            i = self.parent[i];
        }
        i
    }

    pub(crate) fn union(&mut self, a: usize, b: usize) {
        let (a, b) = (self.find(a), self.find(b));
        self.parent[a] = b;
    }

    /// The groups of `0..n`, each sorted, ordered by their first member.
    pub(crate) fn groups(&mut self) -> Vec<Vec<usize>> {
        let mut by_root: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
        for i in 0..self.parent.len() {
            let root = self.find(i);
            by_root.entry(root).or_default().push(i);
        }
        let mut groups: Vec<Vec<usize>> = by_root.into_values().collect();
        groups.sort();
        groups
    }
}

/// The articulation points of an undirected graph given as adjacency lists (a vertex whose removal leaves more connected components).
pub(crate) fn articulation_points(adjacent: &[BTreeSet<usize>]) -> BTreeSet<usize> {
    let n = adjacent.len();
    let (mut order, mut low) = (vec![usize::MAX; n], vec![0usize; n]);
    let mut points = BTreeSet::new();
    let mut clock = 0;
    for start in 0..n {
        if order[start] != usize::MAX {
            continue;
        }
        // An explicit stack of (vertex, parent, the neighbours still to visit) — modules reach thousands of definitions.
        let mut stack: Vec<(usize, usize, Vec<usize>)> = vec![(start, usize::MAX, adjacent[start].iter().copied().collect())];
        order[start] = clock;
        low[start] = clock;
        clock += 1;
        let mut root_children = 0;
        while let Some((v, parent, rest)) = stack.last_mut() {
            let (v, parent) = (*v, *parent);
            match rest.pop() {
                Some(w) if w == parent => {}
                Some(w) if order[w] == usize::MAX => {
                    order[w] = clock;
                    low[w] = clock;
                    clock += 1;
                    if v == start {
                        root_children += 1;
                    }
                    stack.push((w, v, adjacent[w].iter().copied().collect()));
                }
                Some(w) => low[v] = low[v].min(order[w]),
                None => {
                    stack.pop();
                    if parent != usize::MAX {
                        low[parent] = low[parent].min(low[v]);
                        if parent != start && low[v] >= order[parent] {
                            points.insert(parent);
                        }
                    }
                }
            }
        }
        if root_children > 1 {
            points.insert(start);
        }
    }
    points
}

/// One function of a type as LCOM4 reads it: its name, the fields of the type it touches, and the names it calls.
pub(crate) struct MethodRef<'a> {
    pub(crate) name: &'a str,
    pub(crate) fields: BTreeSet<&'a str>,
    pub(crate) calls: &'a BTreeSet<String>,
}

/// The LCOM4 groups (Hitz & Montazeri 1995): two functions are joined when they touch a common field or one calls the other by name; a group that touches no
/// field says nothing about how the fields cluster and is dropped. Each group is the sorted, deduplicated names of its functions; the groups are sorted.
pub(crate) fn lcom4_groups(methods: &[MethodRef<'_>]) -> Vec<Vec<String>> {
    let mut sets = UnionFind::new(methods.len());
    let mut owner: BTreeMap<&str, usize> = BTreeMap::new();
    for (i, method) in methods.iter().enumerate() {
        for field in &method.fields {
            match owner.get(field) {
                Some(&j) => sets.union(i, j),
                None => {
                    owner.insert(field, i);
                }
            }
        }
    }
    let index: BTreeMap<&str, usize> = methods.iter().enumerate().map(|(i, m)| (m.name, i)).collect();
    for (i, method) in methods.iter().enumerate() {
        for j in method.calls.iter().filter_map(|c| index.get(c.as_str())) {
            sets.union(i, *j);
        }
    }
    let mut groups: Vec<Vec<String>> = sets
        .groups()
        .into_iter()
        .filter(|group| group.iter().any(|&i| !methods[i].fields.is_empty()))
        .map(|group| {
            let mut names: Vec<String> = group.iter().map(|&i| methods[i].name.to_string()).collect();
            names.sort();
            names.dedup();
            names
        })
        .collect();
    groups.sort();
    groups
}

#[cfg(test)]
mod tests {
    use super::*;

    fn graph(n: usize, edges: &[(usize, usize)]) -> Vec<BTreeSet<usize>> {
        let mut adjacent = vec![BTreeSet::new(); n];
        for &(a, b) in edges {
            adjacent[a].insert(b);
            adjacent[b].insert(a);
        }
        adjacent
    }

    #[test]
    fn a_star_has_its_centre_as_the_only_articulation_point_and_a_cycle_has_none() {
        assert_eq!(articulation_points(&graph(4, &[(0, 1), (0, 2), (0, 3)])), BTreeSet::from([0]));
        assert!(articulation_points(&graph(3, &[(0, 1), (1, 2), (2, 0)])).is_empty());
        assert_eq!(articulation_points(&graph(4, &[(0, 1), (1, 2), (2, 3)])), BTreeSet::from([1, 2]));
    }
}
