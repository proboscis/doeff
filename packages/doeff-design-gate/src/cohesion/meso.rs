//! `cohesion --include-meso` — the meso measures (doeff-linter's `entity_cohesion::meso`) of each crate a change touches, at the base and after the change,
//! and the findings the base did not have, added to the `new_findings` of the changed paths:
//! - `meso-split-impl` (on `type:<name>`): a type whose inherent `impl` blocks are in two or more files, in a file the base did not have them in;
//! - `meso-use-super-glob` (on `module:<path>`): a changed file holding `use super::*;` outside its inline modules, which it did not at the base;
//! - `meso-depth-degraded` (on `module:<path>`): a changed module exposing `MIN_EXPOSED` definitions or more whose effective depth is under `SHALLOW_DEPTH`,
//!   and lower than at the base (or the module is new) — a small module, or a shallow one the change did not make shallower, is not a finding; nor is a
//!   declaration table, a module whose every exposed definition is a value (`const` or `static` — doeff-linter's `EntityKind::Value`): the depth measures
//!   a boundary hiding behaviour, and a table of values hides none, so each row it gains would lower its depth by construction. Nor is a module that
//!   only lost code: it exposes no more definitions than at the base, and no changed file outside it and the modules under it (of any crate) has more code
//!   lines than at the base (a new file had none). Its boundary has the shape it had, with less behind it. Where such a file did grow, the lines may
//!   have moved there and left a thin shell, which the counts cannot tell from an unrelated addition, so the finding stays.
//!
//! A crate is the `.rs` files under the first `src/` of a changed `.rs` path; test files (`tests.rs`, `test.rs`, `*_tests.rs`, `*_test.rs`, under a `tests/`
//! dir) are not read. The files the change does not name are read once, at the base, for both sides; a file no reader can parse is left out of its side.

use std::collections::{BTreeMap, BTreeSet};

use doeff_linter::project::entity_cohesion::{self, measure_meso, EntityKind, MesoCohesion, ModuleBoundaryDepth, ModuleIr};

use super::{Change, Finding};
use crate::git::{BaseTree, FileRead};

/// A module exposing fewer definitions than this is too small for its depth to say anything.
const MIN_EXPOSED: usize = 10;
/// The effective depth (code lines per exposed definition) under which a module boundary is shallow.
const SHALLOW_DEPTH: f64 = 25.0;

/// The meso findings of the change that the base did not have, by the changed path they are added to.
pub(super) fn new_findings(tree: &BaseTree, changes: &[Change]) -> Result<BTreeMap<String, Vec<Finding>>, String> {
    let mut out: BTreeMap<String, Vec<Finding>> = BTreeMap::new();
    let roots: BTreeSet<&str> = changes.iter().filter_map(|c| crate_root(&c.rel)).collect();
    if roots.is_empty() {
        return Ok(out);
    }
    let base_paths = tree.paths()?;
    let sides: BTreeMap<&str, Sides> = changes.iter().filter(|c| is_code(&c.rel)).map(|c| (c.rel.as_str(), Sides::of(c))).collect();
    let growth = Growth::of(sides.values());
    for root in roots {
        let changed: BTreeMap<&str, &Change> = changes.iter().filter(|c| crate_root(&c.rel) == Some(root)).map(|c| (c.rel.as_str(), c)).collect();
        let (mut before, mut after) = (Vec::new(), Vec::new());
        for rel in base_paths.iter().filter(|rel| crate_root(rel) == Some(root) && !changed.contains_key(rel.as_str())) {
            if let FileRead::Present(text) = tree.read(rel) {
                if let Ok(ir) = entity_cohesion::read(rel, &text) {
                    before.push(ir.clone());
                    after.push(ir);
                }
            }
        }
        for side in changed.keys().filter_map(|rel| sides.get(rel)) {
            before.extend(side.was.clone());
            after.extend(side.now.clone());
        }
        let tables = declaration_tables(&after);
        for (rel, finding) in compare(&measure_meso(&before), &measure_meso(&after), &changed, &tables, &growth) {
            out.entry(rel).or_default().push(finding);
        }
    }
    Ok(out)
}

/// The readings of one changed file at the base and after the change (None = not there, or no reader can parse it).
struct Sides {
    was: Option<ModuleIr>,
    now: Option<ModuleIr>,
}

impl Sides {
    /// Returns the readings of `change.was` and `change.now`, each None where that side has no text or no reader can parse it.
    fn of(change: &Change) -> Sides {
        let read = |text: Option<&str>| text.and_then(|text| entity_cohesion::read(&change.rel, text).ok());
        Sides { was: read(change.was.as_deref()), now: read(change.now.text()) }
    }
}

/// The code lines the change added, file by file: where the lines a module lost may have gone.
struct Growth {
    total: usize,
    /// By changed module: the lines added to it and to the modules under it.
    within: BTreeMap<String, usize>,
}

impl Growth {
    /// The changed files with the lines each gained as their code lines, measured as a module tree — so "under a module" is what the depth reads.
    fn of<'a>(sides: impl Iterator<Item = &'a Sides>) -> Growth {
        let gained: Vec<ModuleIr> = sides
            .filter_map(|side| {
                let mut gained = side.now.clone()?;
                gained.meso.impl_lines = gained.meso.impl_lines.saturating_sub(side.was.as_ref().map_or(0, |was| was.meso.impl_lines));
                Some(gained)
            })
            .collect();
        Growth {
            total: gained.iter().map(|m| m.meso.impl_lines).sum(),
            within: measure_meso(&gained).boundaries.into_iter().map(|b| (b.path, b.subtree_impl_lines)).collect(),
        }
    }

    /// Whether a changed file outside the changed module `path` and the modules under it gained code lines.
    fn outside(&self, path: &str) -> bool {
        self.within.get(path).is_none_or(|within| *within < self.total)
    }
}

/// The modules whose every exposed definition is a value (`const`, `static`): tables of declarations, which expose no behaviour for a depth to hide.
fn declaration_tables(modules: &[ModuleIr]) -> BTreeSet<String> {
    let table = |m: &ModuleIr| {
        let mut exposed = m.defs.iter().filter(|d| d.visibility.exposed()).peekable();
        exposed.peek().is_some() && exposed.all(|d| d.content.kind() == EntityKind::Value)
    };
    modules.iter().filter(|m| table(m)).map(|m| m.rel.clone()).collect()
}

/// The findings of `now` that `was` did not have, each with the changed path it is added to (`tables` = the declaration tables after the change, whose
/// depth is not judged; `growth` = where the whole change added code lines).
fn compare(was: &MesoCohesion, now: &MesoCohesion, changed: &BTreeMap<&str, &Change>, tables: &BTreeSet<String>, growth: &Growth) -> Vec<(String, Finding)> {
    let mut out = Vec::new();
    for split in &now.split_impl_types {
        // Matched by the type's name alone, so a change moving the definition between the files of an old split is not a new one.
        let old: BTreeSet<&String> = was.split_impl_types.iter().filter(|s| s.type_name == split.type_name).flat_map(|s| &s.files).collect();
        if split.files.iter().all(|f| old.contains(f)) {
            continue;
        }
        let mut on: Vec<&str> = split.files.iter().map(String::as_str).filter(|f| changed.contains_key(f)).collect();
        if on.is_empty() {
            on.extend(changed.keys().next());
        }
        let detail = format!("inherent impls in {}", split.files.join(", "));
        out.extend(on.into_iter().map(|rel| (rel.to_string(), Finding { entity: format!("type:{}", split.type_name), kind: "meso-split-impl", detail: detail.clone() })));
    }
    for rel in now.use_super_glob_files.iter().filter(|f| changed.contains_key(f.as_str()) && !was.use_super_glob_files.contains(f)) {
        out.push((rel.clone(), Finding { entity: format!("module:{}", rel), kind: "meso-use-super-glob", detail: "use super::*;".to_string() }));
    }
    let shallow = now.boundaries.iter().filter(|b| {
        changed.contains_key(b.path.as_str()) && !tables.contains(&b.path) && b.exposed_items >= MIN_EXPOSED && b.effective_depth < SHALLOW_DEPTH
    });
    for b in shallow {
        let old = was.boundaries.iter().find(|o| o.path == b.path);
        let only_lost_code = |o: &ModuleBoundaryDepth| b.exposed_items <= o.exposed_items && !growth.outside(&b.path);
        if old.is_some_and(|o| o.effective_depth <= b.effective_depth || only_lost_code(o)) {
            continue;
        }
        let detail = depth_detail(old, b);
        out.push((b.path.clone(), Finding { entity: format!("module:{}", b.path), kind: "meso-depth-degraded", detail }));
    }
    out
}

/// The detail of a `meso-depth-degraded` finding: the base and the changed module side by side, each as `depth (exposed_items=…, subtree_impl_lines=…)`.
/// The depths get the fewest decimals (1 to 6) at which the two read differently, so a drop is never shown as `7.2 → 7.2`.
fn depth_detail(old: Option<&ModuleBoundaryDepth>, now: &ModuleBoundaryDepth) -> String {
    let Some(o) = old else {
        return format!("effective_depth new → {:.1} (exposed_items={}, subtree_impl_lines={})", now.effective_depth, now.exposed_items, now.subtree_impl_lines);
    };
    let places = (1..=6usize).find(|p| format!("{:.*}", p, o.effective_depth) != format!("{:.*}", p, now.effective_depth)).unwrap_or(6);
    format!(
        "effective_depth {:.*} (exposed_items={}, subtree_impl_lines={}) → {:.*} (exposed_items={}, subtree_impl_lines={})",
        places, o.effective_depth, o.exposed_items, o.subtree_impl_lines, places, now.effective_depth, now.exposed_items, now.subtree_impl_lines
    )
}

/// The `src` dir a non-test `.rs` path is under (`packages/a/src/x/y.rs` → `packages/a/src`; None for a test file or a path under no `src/`).
fn crate_root(rel: &str) -> Option<&str> {
    if !is_code(rel) {
        return None;
    }
    let mut at = 0;
    for part in rel.split('/') {
        let end = at + part.len();
        if part == "src" && end < rel.len() {
            return Some(&rel[..end]);
        }
        at = end + 1;
    }
    None
}

/// Whether the path is a `.rs` file that is not a test file.
fn is_code(rel: &str) -> bool {
    rel.ends_with(".rs") && !is_test(rel)
}

fn is_test(rel: &str) -> bool {
    let mut parts = rel.rsplit('/');
    let file = parts.next().unwrap_or(rel);
    let name = file.strip_suffix(".rs").unwrap_or(file);
    matches!(name, "tests" | "test") || name.ends_with("_tests") || name.ends_with("_test") || parts.any(|dir| dir == "tests")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn boundary(exposed_items: usize, subtree_impl_lines: usize) -> ModuleBoundaryDepth {
        ModuleBoundaryDepth { path: "p.rs".into(), exposed_items, subtree_impl_lines, effective_depth: subtree_impl_lines as f64 / exposed_items as f64 }
    }

    #[test]
    fn a_drop_that_one_decimal_hides_is_shown_with_both_sides_values() {
        // 7.2 and 7.2 at one decimal (7.2469 → 7.1728; two decimals tell them apart).
        let detail = depth_detail(Some(&boundary(81, 587)), &boundary(81, 581));
        assert_eq!(detail, "effective_depth 7.25 (exposed_items=81, subtree_impl_lines=587) → 7.17 (exposed_items=81, subtree_impl_lines=581)");
    }

    #[test]
    fn a_visible_drop_keeps_one_decimal_and_a_new_module_has_no_base() {
        assert_eq!(depth_detail(Some(&boundary(10, 200)), &boundary(10, 100)), "effective_depth 20.0 (exposed_items=10, subtree_impl_lines=200) → 10.0 (exposed_items=10, subtree_impl_lines=100)");
        assert_eq!(depth_detail(None, &boundary(10, 100)), "effective_depth new → 10.0 (exposed_items=10, subtree_impl_lines=100)");
    }
}
