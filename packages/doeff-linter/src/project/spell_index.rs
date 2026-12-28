//! The files of one tree that spell a name, kept in the base's counts file so that the gate does not read the repo to find the callers of a definition.
//!
//! The second form of DOEFF126 looks up, for a definition that calls its own argument bare, the callers that pass it a Program (`spelled_callers`). A caller's file always spells the definition's name
//! (see `spelling`), so the lookup reads the repo's Hy once to pick the files that do — 6 CPU seconds in a cold tree of agora-controllers' 9908 files, 0.5 in a warm one. The base tree is read once by
//! `count`, which keeps here, for every name the base tree defines, the files that spell it; the gate then reads only those files and the files the change touched.
//!
//! The names are those of the top-level definitions as the second form of DOEFF126 reads them (`param_calls::definition_names_in`, from the Hy reader), so a definition it looks callers up for is always among them.
//! A name that no definition of the base tree has is not kept: the callers of a definition the change adds are all in the changed files, which the gate reads from its own tree. A name that mangle escaped
//! (`ok?`) is kept under each way a source spells it (`spelled_forms`). What is no mangled name (`Spelling::folded_forms` is None) is answered by None — the caller reads the repo.

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};

use rayon::prelude::*;
use serde::{Deserialize, Serialize};

use super::blob_spell::symbol_tails;
use super::facts_cache::{self, Reach};
use super::param_calls::definition_names_in;
use super::spelling::{spelled_forms, Spelling};
use super::bulk_read;

/// The files of a tree that spell each name a definition of the tree has (the `(defk` files are listed too, for the check that a repo defines a defk at all).
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpellIndex {
    /// The files read (paths from the root, in walk order); the numbers below are positions in this list.
    files: Vec<String>,
    /// One line per spelling of a defined name, in order, each as `"\n<spelling>\t<step>,<step>,…"`: the spelling is the last segment with `-` folded to `_`, the steps are the positions of the files that spell it,
    /// each as the step from the one before. One string rather than a map of 100 thousand entries: reading it is a copy, and a name is found by looking for its line.
    spelled_by: String,
    /// The positions of the files that contain `(defk`, each as the step from the one before.
    defk_files: Vec<u32>,
}

/// The ids of the spellings in `defined` that `source` has, each once and in order.
fn spelled_in(source: &str, defined: &HashMap<String, u32>) -> Vec<u32> {
    let mut found: Vec<u32> = symbol_tails(source).filter_map(|tail| defined.get(fold(tail).as_ref()).copied()).collect();
    found.sort_unstable();
    found.dedup();
    found
}

/// The name as the index keys it: `-` is `_` (a name may be spelled either way). Borrowed when there is no `-` to fold.
fn fold(word: &str) -> Cow<'_, str> {
    if word.contains('-') {
        Cow::Owned(word.replace('-', "_"))
    } else {
        Cow::Borrowed(word)
    }
}

/// Positions as steps from the one before (sorted positions turn into small numbers).
fn steps(positions: &[u32]) -> Vec<u32> {
    positions.iter().scan(0, |before, &at| Some(std::mem::replace(before, at))).zip(positions).map(|(before, &at)| at - before).collect()
}

/// The positions the steps lead to.
fn positions(steps: &[u32]) -> impl Iterator<Item = u32> + '_ {
    steps.iter().scan(0, |at, &step| {
        *at += step;
        Some(*at)
    })
}

impl SpellIndex {
    /// The index of the files `files` (each with its path from `root`), reading each once — the names the files define (`definition_names_in`, kept in the fact cache per file) are collected before the files that spell them are listed.
    pub fn build(root: &Path, files: &[(String, PathBuf)]) -> SpellIndex {
        let defined_by_file: Vec<Vec<String>> = facts_cache::per_file_in(Reach::Whole, root, "definition-names", "", files, |_, path| {
            let source = std::fs::read_to_string(path).ok()?;
            source.contains("(def").then(|| definition_names_in(&source))
        });
        let defined: HashMap<String, u32> = defined_by_file.iter().flatten().flat_map(|name| spelled_forms(name)).collect::<BTreeSet<String>>().into_iter().zip(0u32..).collect();
        let read: Vec<Option<(String, String)>> = bulk_read::fan_out_wide(files, |(rel, path)| Some((rel.clone(), std::fs::read_to_string(path).ok()?)));
        let read: Vec<(String, String)> = read.into_iter().flatten().collect();
        let spelling: Vec<Vec<u32>> = read.par_iter().map(|(_, source)| spelled_in(source, &defined)).collect();
        let mut spelled_by: Vec<Vec<u32>> = vec![Vec::new(); defined.len()];
        for (at, names) in (0u32..).zip(&spelling) {
            names.iter().for_each(|&name| spelled_by[name as usize].push(at));
        }
        let by_id: BTreeMap<&str, u32> = defined.iter().map(|(name, &id)| (name.as_str(), id)).collect();
        let lines = by_id.into_iter().filter(|(_, id)| !spelled_by[*id as usize].is_empty()).map(|(name, id)| format!("\n{name}\t{}", steps(&spelled_by[id as usize]).iter().map(u32::to_string).collect::<Vec<_>>().join(",")));
        SpellIndex {
            spelled_by: lines.collect(),
            defk_files: steps(&(0u32..).zip(&read).filter(|(_, (_, source))| source.contains("(defk")).map(|(at, _)| at).collect::<Vec<_>>()),
            files: read.into_iter().map(|(rel, _)| rel).collect(),
        }
    }

    /// The positions of the files that have the spelling `form` (folded) of a name, or none when no definition of the tree has the name.
    fn spellers_of(&self, form: &str) -> Vec<u32> {
        let key = format!("\n{form}\t");
        let Some(at) = self.spelled_by.find(&key) else { return Vec::new() };
        let line = self.spelled_by[at + key.len()..].split('\n').next().unwrap_or("");
        let steps: Vec<u32> = line.split(',').filter_map(|step| step.parse().ok()).collect();
        positions(&steps).collect()
    }

    /// The files (paths from the root) that may spell one of `spellings` — None when one is of no mangled name, so the caller reads the repo instead.
    pub fn spelling_any(&self, spellings: &[Spelling]) -> Option<BTreeSet<&str>> {
        let mut found: BTreeSet<&str> = BTreeSet::new();
        for spelling in spellings {
            let spellers = spelling.folded_forms()?.iter().flat_map(|form| self.spellers_of(form));
            found.extend(spellers.map(|at| self.files[at as usize].as_str()));
        }
        Some(found)
    }

    /// The files (paths from the root) that contain `(defk`.
    pub fn defk_files(&self) -> impl Iterator<Item = &str> {
        positions(&self.defk_files).map(|at| self.files[at as usize].as_str())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tree(files: &[(&str, &str)]) -> (tempfile::TempDir, Vec<(String, PathBuf)>) {
        let dir = tempfile::TempDir::new().unwrap();
        let paths: Vec<(String, PathBuf)> = files
            .iter()
            .map(|(rel, text)| {
                let path = dir.path().join(rel);
                std::fs::create_dir_all(path.parent().unwrap()).unwrap();
                std::fs::write(&path, text).unwrap();
                (rel.to_string(), path)
            })
            .collect();
        (dir, paths)
    }

    #[test]
    fn the_files_that_spell_a_defined_name_are_kept_and_a_name_nothing_defines_is_not() {
        let (dir, paths) = tree(&[
            ("app/hof.hy", "(defk rows-by-text [rows pick-of] (pick-of rows))\n(defn plain [x] x)\n"),
            ("app/user.hy", "(import app.hof [rows-by-text])\n(defk a [t] (! (rows-by-text t payload-of)))\n"),
            ("app/other.hy", "(defk b [x] (helper x))\n"),
        ]);
        let index = SpellIndex::build(dir.path(), &paths);
        let spellers = index.spelling_any(&[Spelling::of("rows_by_text")]).unwrap();
        assert_eq!(spellers, BTreeSet::from(["app/hof.hy", "app/user.hy"]));
        // `payload-of` and `helper` are defined nowhere in the tree, so nothing is kept for them.
        assert_eq!(index.spelling_any(&[Spelling::of("payload_of")]).unwrap(), BTreeSet::new());
        assert_eq!(index.defk_files().collect::<Vec<_>>(), vec!["app/hof.hy", "app/user.hy", "app/other.hy"]);
    }

    #[test]
    fn a_name_spelled_with_dashes_or_underscores_and_through_a_module_is_found() {
        let (dir, paths) = tree(&[("app/hof.hy", "(defk rows-by-text [r] r)\n"), ("app/user.hy", "(defk a [t] (! (h.rows_by_text t)))\n(defk b [t] (! (app.hof.rows-by-text t)))\n")]);
        let index = SpellIndex::build(dir.path(), &paths);
        assert_eq!(index.spelling_any(&[Spelling::of("rows_by_text")]).unwrap(), BTreeSet::from(["app/hof.hy", "app/user.hy"]));
    }

    /// The names are those the second form of DOEFF126 looks callers up for: also a decorated definition, `defn/a`, a typed name and a definition inside `do`.
    #[test]
    fn every_form_the_reader_takes_as_a_definition_is_indexed() {
        let (dir, paths) = tree(&[
            ("app/hof.hy", "(defn/a fetch-it [f] (f 1))\n(defk [retry] with-decorator [f] f)\n(defn #^ str typed-one [f] (f))\n(do (defk inside-do [f] f))\n"),
            ("app/user.hy", "(defk a [t] (! (fetch-it t)))\n(defk b [t] (! (with-decorator t)))\n(defk c [t] (! (typed-one t)))\n(defk d [t] (! (inside-do t)))\n"),
        ]);
        let index = SpellIndex::build(dir.path(), &paths);
        for name in ["fetch_it", "with_decorator", "typed_one", "inside_do"] {
            assert_eq!(index.spelling_any(&[Spelling::of(name)]).unwrap(), BTreeSet::from(["app/hof.hy", "app/user.hy"]), "{name}");
        }
    }

    /// A name that mangle escapes names its files like any other, whichever way they spell it.
    #[test]
    fn an_escaped_name_names_only_the_files_that_spell_it() {
        let (dir, paths) = tree(&[
            ("app/hof.hy", "(defk is-ok? [r f] (f r))\n"),
            ("app/user.hy", "(defk a [t] (! (h.is_ok? t)))\n"),
            ("app/escaped.hy", "(defk b [t] (! (hyx_is_okXquestion_markX t)))\n"),
            ("app/other.hy", "(defk is-ok [x] x)\n"),
        ]);
        let index = SpellIndex::build(dir.path(), &paths);
        let named = |name: &str| index.spelling_any(&[Spelling::of(name)]);
        assert_eq!(named("hyx_is_okXquestion_markX").unwrap(), BTreeSet::from(["app/hof.hy", "app/user.hy", "app/escaped.hy"]));
        assert_eq!(named("is_ok").unwrap(), BTreeSet::from(["app/other.hy"]));
        assert!(named("is-ok?").is_none(), "what is no mangled name is not answered");
    }

    #[test]
    fn the_index_survives_json_and_every_file_the_regex_scan_picks_is_in_it() {
        let (dir, paths) = tree(&[("a.hy", "(defk f-one [x] x)\n"), ("b.hy", "(defk g [] (! (f-one 1)))\n"), ("c.hy", "(defn h [] (f_one 2))\n")]);
        let index = SpellIndex::build(dir.path(), &paths);
        let again: SpellIndex = serde_json::from_str(&serde_json::to_string(&index).unwrap()).unwrap();
        assert_eq!(again, index);
        let spelling = Spelling::of("f_one");
        let by_text: BTreeSet<&str> = ["a.hy", "b.hy", "c.hy"].into_iter().filter(|rel| spelling.in_source(&std::fs::read_to_string(dir.path().join(rel)).unwrap())).collect();
        assert!(by_text.is_subset(&again.spelling_any(&[Spelling::of("f_one")]).unwrap()));
    }

    #[test]
    fn steps_and_positions_are_inverse() {
        let at = [0u32, 3, 4, 10, 11];
        assert_eq!(positions(&steps(&at)).collect::<Vec<_>>(), at);
    }
}
