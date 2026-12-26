//! Which environment roots a worker's sweep removes.
//!
//! A root stays while something pins it (a declared or running job, a preparation, another worker, a process outside the worker) and while it is one of
//! the [`KEEP_PER_PROJECT`] last used of its project: the version that runs and the one to go back to. The others go, the longest unused first, when the
//! roots together are over their limit or the shared disk is short of space.

use std::collections::{HashMap, HashSet};

use pyo3::prelude::*;
use pyo3::types::PyTuple;

use crate::root_info::{owned_bytes, Root};

/// How many of the last used roots of a project always stay.
const KEEP_PER_PROJECT: usize = 2;
/// The share of the limit a sweep goes down to: stopping at the limit itself, the next completed root started another sweep.
const SWEEP_TARGET_RATIO: f64 = 0.95;

/// The last used [`KEEP_PER_PROJECT`] of one project's roots.
fn newest(mut roots: Vec<&Root>) -> Vec<&Root> {
    roots.sort_by(|a, b| (b.last_used_ms, b.made_ms).cmp(&(a.last_used_ms, a.made_ms)).then_with(|| a.key.cmp(&b.key)));
    roots.truncate(KEEP_PER_PROJECT);
    roots
}

/// The keys of the last used roots of every project.
pub(crate) fn recent(roots: &[Root]) -> HashSet<&str> {
    let mut of_project: HashMap<&str, Vec<&Root>> = HashMap::new();
    for root in roots.iter().filter(|root| root.owned) {
        of_project.entry(&root.project).or_default().push(root);
    }
    of_project.into_values().flat_map(newest).map(|root| root.key.as_str()).collect()
}

/// The roots a sweep may remove, the longest unused first.
fn candidates<'a>(roots: &'a [Root], pinned: &HashSet<String>) -> Vec<&'a Root> {
    let recent = recent(roots);
    let mut free: Vec<&Root> = roots.iter().filter(|r| r.owned && !pinned.contains(&r.key) && !recent.contains(r.key.as_str())).collect();
    free.sort_by(|a, b| (a.last_used_ms, &a.key).cmp(&(b.last_used_ms, &b.key)));
    free
}

/// The bytes a sweep over the limit `cap` goes down to.
#[pyfunction]
#[allow(clippy::cast_possible_truncation, clippy::cast_precision_loss)]
pub fn sweep_target(cap: i64) -> i64 {
    (cap as f64 * SWEEP_TARGET_RATIO) as i64
}

/// The keys that go, in the order they go: none while the roots are within `cap` on a disk with `min_free` bytes left.
fn choice(roots: &[Root], pinned: &HashSet<String>, cap: i64, free: i64, min_free: i64) -> Vec<String> {
    let total = owned_bytes(roots);
    if total <= cap && free >= min_free {
        return Vec::new();
    }
    let target = if total > cap { sweep_target(cap) } else { cap };
    let (mut left, mut room) = (total, free);
    let mut going = Vec::new();
    for root in candidates(roots, pinned) {
        if left <= target && room >= min_free {
            break;
        }
        left -= root.bytes;
        room += root.bytes;
        going.push(root.key.clone());
    }
    going
}

/// The keys of the roots a sweep may remove, the longest unused first.
#[pyfunction]
#[allow(clippy::needless_pass_by_value)]
pub fn sweep_candidates(py: Python<'_>, roots: Vec<Root>, pinned: HashSet<String>) -> PyResult<Bound<'_, PyTuple>> {
    PyTuple::new(py, candidates(&roots, &pinned).into_iter().map(|root| &root.key))
}

/// The keys of the roots a sweep removes, in the order they go.
#[pyfunction]
#[allow(clippy::needless_pass_by_value)]
pub fn sweep_choice(py: Python<'_>, roots: Vec<Root>, pinned: HashSet<String>, cap: i64, free: i64, min_free: i64) -> PyResult<Bound<'_, PyTuple>> {
    PyTuple::new(py, choice(&roots, &pinned, cap, free, min_free))
}

/// The bytes a sweep could free: those of every root it may remove.
#[pyfunction]
#[allow(clippy::needless_pass_by_value)]
pub fn reclaimable_bytes(roots: Vec<Root>, pinned: HashSet<String>) -> i64 {
    candidates(&roots, &pinned).iter().map(|root| root.bytes).sum()
}

/// Adds the functions of this module to the Python module.
pub fn add_to(m: &Bound<'_, PyModule>) -> PyResult<()> {
    m.add_function(wrap_pyfunction!(sweep_target, m)?)?;
    m.add_function(wrap_pyfunction!(sweep_candidates, m)?)?;
    m.add_function(wrap_pyfunction!(sweep_choice, m)?)?;
    m.add_function(wrap_pyfunction!(reclaimable_bytes, m)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn root(key: &str, project: &str, last_used_ms: i64, bytes: i64) -> Root {
        Root { key: key.into(), project: project.into(), made_ms: 1, last_used_ms, bytes, owned: true, build_memory_bytes: None }
    }

    #[test]
    fn the_longest_unused_go_until_the_target_and_the_last_two_of_a_project_stay() {
        let roots = [root("a", "p", 1, 100), root("b", "p", 2, 100), root("c", "p", 3, 100), root("d", "p", 4, 100), root("e", "q", 0, 100)];
        let none = HashSet::new();
        assert!(choice(&roots, &none, 500, 0, 0).is_empty());
        assert_eq!(choice(&roots, &none, 450, 0, 0), ["a"]);
        assert_eq!(choice(&roots, &none, 0, 0, 0), ["a", "b"]);
        assert_eq!(choice(&roots, &HashSet::from(["a".to_string()]), 0, 0, 0), ["b"]);
    }

    #[test]
    fn a_disk_short_of_space_frees_only_what_it_lacks() {
        let roots = [root("a", "p", 1, 100), root("b", "p", 2, 100), root("c", "p", 3, 100), root("d", "p", 4, 100)];
        let none = HashSet::new();
        assert_eq!(choice(&roots, &none, 1000, 50, 100), ["a"]);
        assert_eq!(choice(&roots, &none, 1000, 0, 150), ["a", "b"]);
    }

    #[test]
    fn a_dir_the_worker_did_not_make_is_neither_counted_nor_removed() {
        let stranger = Root { owned: false, ..root("x", "p", 0, 1000) };
        let roots = [stranger, root("a", "p", 1, 100), root("b", "p", 2, 100), root("c", "p", 3, 100)];
        assert!(choice(&roots, &HashSet::new(), 300, 0, 0).is_empty());
        assert_eq!(choice(&roots, &HashSet::new(), 299, 0, 0), ["a"]);
    }
}
