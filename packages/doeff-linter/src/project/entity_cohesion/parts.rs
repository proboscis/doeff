//! The parts of a type: the types and values that exist only to write down the fields of one type of the module. The module granularity (`module`) counts
//! them as that type, the way a method is counted as its type, so gathering the fields of a wide record into record types of the same file changes neither
//! its degree nor the number of components.
//!
//! The parts of an owner are the largest group of definitions where
//! - each is a type or a value that holds no function (`Declaration::acts` — a class with a method, a trait, an effect, and a value made by a `lambda` act);
//! - the owner is a type with fields of its own (a parent class without fields, a union's alias, and a value that lists definitions own nothing);
//! - each is reached from the owner's declaration — the types and the defaults of its fields — through the group (what only a method reads is not reached);
//! - outside the group only the owner reads them;
//! - they read no definition of the module outside the group.
//!
//! So without the owner no read joins the group to the rest of the module: the group is made of whole components of the module without its owner, and each
//! component either is parts or holds none. The search of one owner reads every definition and every read at most once.

use std::collections::{BTreeMap, BTreeSet};

use super::ir::Declaration;

/// What decides whether a definition of the module is a part of a type, or is a type with parts.
pub(super) struct Candidate<'a> {
    pub name: &'a str,
    /// Every name its text reads.
    pub names: &'a BTreeSet<String>,
    pub declaration: &'a Declaration,
    /// It is a type with fields of its own.
    pub has_fields: bool,
}

/// The candidates each candidate reads and is read by, as indices (never itself).
struct Links {
    reads: Vec<BTreeSet<usize>>,
    readers: Vec<BTreeSet<usize>>,
    /// What each declaration reads.
    declared: Vec<BTreeSet<usize>>,
}

impl Links {
    /// The links among `defs`, each name read as the candidate that has it.
    fn among(defs: &[Candidate<'_>]) -> Links {
        let index: BTreeMap<&str, usize> = defs.iter().enumerate().map(|(i, d)| (d.name, i)).collect();
        let indexed = |names: &BTreeSet<String>, own: usize| -> BTreeSet<usize> { names.iter().filter_map(|n| index.get(n.as_str()).copied()).filter(|&i| i != own).collect() };
        let reads: Vec<BTreeSet<usize>> = defs.iter().enumerate().map(|(i, d)| indexed(d.names, i)).collect();
        let declared = defs.iter().enumerate().map(|(i, d)| indexed(&d.declaration.names, i)).collect();
        let mut readers = vec![BTreeSet::new(); defs.len()];
        for (i, read) in reads.iter().enumerate() {
            for &j in read {
                readers[j].insert(i);
            }
        }
        Links { reads, readers, declared }
    }
}

/// The definition each definition is counted as: itself, or the outermost type it is a part of.
pub(super) fn counted_as(defs: &[Candidate<'_>]) -> Vec<usize> {
    let links = Links::among(defs);
    let mut owner_of: Vec<usize> = (0..defs.len()).collect();
    for (owner, _) in defs.iter().enumerate().filter(|(_, d)| d.has_fields) {
        for part in parts_of(owner, defs, &links) {
            owner_of[part] = owner;
        }
    }
    // A part reads nothing outside its group, so two types are never parts of each other and the way up ends.
    (0..defs.len())
        .map(|mut i| {
            while owner_of[i] != i {
                i = owner_of[i];
            }
            i
        })
        .collect()
}

/// The parts of the type `owner`: the components of the module without it that its declaration reads and that hold nothing but parts.
fn parts_of(owner: usize, defs: &[Candidate<'_>], links: &Links) -> Vec<usize> {
    let mut reached = vec![false; defs.len()];
    reached[owner] = true;
    let mut joined = reached.clone();
    spread(links.declared[owner].iter().copied().collect(), &[&links.reads], &mut reached);
    let mut parts = Vec::new();
    for &first in &links.declared[owner] {
        let component = spread(vec![first], &[&links.reads, &links.readers], &mut joined);
        if component.iter().all(|&i| reached[i] && !defs[i].declaration.acts && !links.reads[i].contains(&owner)) {
            parts.extend(component);
        }
    }
    parts
}

/// The definitions not yet `seen` that `ahead` leads to along the edges of `along`, `ahead` included, now marked in `seen`.
fn spread(mut ahead: Vec<usize>, along: &[&[BTreeSet<usize>]], seen: &mut [bool]) -> Vec<usize> {
    let mut found = Vec::new();
    while let Some(i) = ahead.pop() {
        if !std::mem::replace(&mut seen[i], true) {
            found.push(i);
            along.iter().for_each(|edges| ahead.extend(&edges[i]));
        }
    }
    found
}
