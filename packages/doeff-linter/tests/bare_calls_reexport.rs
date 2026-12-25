//! DOEFF126 on defks the caller reaches through something else than `(import <defining module> [name])`.
//! Runs the binary and looks at the output of `--output-format editor-json`.
//!
//! The rule used to turn a call head into a name with the text of the import alone and to look that name up among all the defks of the repo by module name. Two mistakes came of it:
//!
//!   * Failure case 1 (missed): a defk imported from a module that only re-exports it (a Hy module, a package `__init__.py`), under an alias, through its module's name, by a star import or by an
//!     import written inside the definition was not known to be a defk. The real case: a window module imported a defk from a module that had itself imported it; the answer was bound with
//!     `val` and compared, and thirty tests failed after the merge.
//!   * Failure case 2 (found by mistake): two packages of one repo that each have `tests/interpreters.hy` share the module name `tests.interpreters`, so a defk of one made the plain function
//!     of the same name in the other look like a defk.
//!   * Failure case 3 (slow): modules that all star-import each other were walked once per path between them, so one name that none of them defines cost more than any run waits for.
//!   * Polarity: a name whose defining file defines it plainly is not found, whatever the way to it, and modules that import from each other do not hang the run.

use serde_json::Value;
use std::collections::BTreeSet;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

const CONFIG: &str = "[tool.doeff-linter]\nenable = [\"DOEFF126\"]\n\n[tool.doeff-linter.definitions]\npaths = [\"app\", \"packages\"]\n";

fn tree(files: &[(&str, &str)]) -> tempfile::TempDir {
    let dir = tempfile::TempDir::new().unwrap();
    for (rel, text) in [("pyproject.toml", CONFIG)].iter().chain(files) {
        let path = dir.path().join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
    dir
}

fn editor(root: &Path, args: &[&str], stdin: &str) -> Value {
    let mut child = Command::new(env!("CARGO_BIN_EXE_doeff-linter"))
        .args(["--output-format", "editor-json", "--no-log"])
        .args(args)
        .current_dir(root)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(stdin.as_bytes()).unwrap();
    let output = child.wait_with_output().unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    serde_json::from_str(&stdout).unwrap_or_else(|error| panic!("not JSON ({}): {}\n{}", error, stdout, String::from_utf8_lossy(&output.stderr)))
}

/// The 1-based lines of the DOEFF126 hits of `report` in the file `rel`.
fn lines(report: &Value, rel: &str) -> Vec<u64> {
    let found: BTreeSet<u64> = report["violations"]
        .as_array()
        .expect("list of violations")
        .iter()
        .filter(|v| v["rule"] == "DOEFF126" && v["path"].as_str().or_else(|| v["file"].as_str()).unwrap_or("").ends_with(rel))
        .map(|v| v["range"]["start"]["line"].as_u64().expect("line") + 1)
        .collect();
    found.into_iter().collect()
}

/// The lines found in `rel` by a whole run, after checking that a single-file run of the same text finds the same.
fn found(files: &[(&str, &str)], rel: &str) -> Vec<u64> {
    let dir = tree(files);
    let whole = lines(&editor(dir.path(), &[], ""), rel);
    let text = files.iter().find(|(name, _)| *name == rel).expect("the judged file").1;
    let single = lines(&editor(dir.path(), &["--stdin", "--path", rel], text), rel);
    assert_eq!(whole, single, "a whole run and a single-file run of {rel} differ");
    whole
}

const GUARDS: &str = "(defk spot-wait [now]\n  {:pre [(: now int)] :post [(: % int)]}\n  now)\n\n(defn plain-wait [now] now)\n";

#[test]
fn a_defk_imported_from_a_hy_module_that_imported_it_is_found() {
    let window = "(import app.premerge [spot-wait plain-wait])\n\n(defk judged [now]\n  {:pre [(: now int)] :post [(: % bool)]}\n  (val wait (spot-wait now))\n  (> wait 1))\n\n(defk plain [now]\n  {:pre [(: now int)] :post [(: % bool)]}\n  (> (plain-wait now) 1))\n\n(defk ran [now]\n  {:pre [(: now int)] :post [(: % bool)]}\n  (<- wait int (spot-wait now))\n  (> wait 1))\n";
    let files = [("app/__init__.py", ""), ("app/guards.hy", GUARDS), ("app/premerge.hy", "(import app.guards [spot-wait plain-wait])\n(defn own [] 1)\n"), ("app/window.hy", window)];
    assert_eq!(found(&files, "app/window.hy"), vec![5]);
}

#[test]
fn a_defk_reached_through_a_package_root_two_modules_and_a_relative_import_is_found() {
    let caller = "(import app.lib [spot-wait])\n(import app.far [spot-wait :as far-wait])\n\n(defn shown [now]\n  (str (spot-wait now)))\n\n(defn far-shown [now]\n  (str (far-wait now)))\n";
    let files = [
        ("app/__init__.py", ""),
        ("app/lib/__init__.py", "from app.lib.guards import spot_wait as spot_wait\n"),
        ("app/lib/guards.hy", GUARDS),
        ("app/near.hy", "(import .lib [spot-wait])\n"),
        ("app/far.hy", "(import .near [spot-wait])\n"),
        ("app/caller.hy", caller),
    ];
    assert_eq!(found(&files, "app/caller.hy"), vec![5, 8]);
}

#[test]
fn a_defk_called_by_an_alias_through_its_module_or_after_a_star_or_local_import_is_found() {
    let caller = "(import app.guards [spot-wait :as waited plain-wait :as spot-wait])\n(import app [guards])\n(import app.guards :as g)\n\n(defn by-alias [now] (str (waited now)))\n(defn by-module [now] (str (guards.spot-wait now)))\n(defn by-module-alias [now] (str (g.spot-wait now)))\n(defn plain-under-the-defk-name [now] (str (spot-wait now)))\n(defn plain-by-module [now] (str (guards.plain-wait now)))\n\n(defn in-string [now] f\"wait {(guards.spot-wait now)}\")\n";
    let files = [
        ("app/__init__.py", ""),
        ("app/guards.hy", GUARDS),
        ("app/caller.hy", caller),
        ("app/star.hy", "(import app.guards *)\n\n(defn starred [now] (str (spot-wait now)))\n(defn plain [now] (str (plain-wait now)))\n"),
        ("app/local.hy", "(defn inner [now]\n  (import app.guards [spot-wait plain-wait])\n  (str (spot-wait now) (plain-wait now)))\n\n(defn other [now spot-wait]\n  (str (spot-wait now)))\n"),
    ];
    assert_eq!(found(&files, "app/caller.hy"), vec![5, 6, 7, 11]);
    assert_eq!(found(&files, "app/star.hy"), vec![3]);
    assert_eq!(found(&files, "app/local.hy"), vec![3]);
}

#[test]
fn modules_that_import_a_name_from_each_other_end_the_search() {
    let files = [
        ("app/__init__.py", ""),
        ("app/a.hy", "(import app.b [lost])\n"),
        ("app/b.hy", "(import app.a [lost])\n"),
        ("app/caller.hy", "(import app.a [lost])\n(defn shown [] (str (lost)))\n"),
    ];
    assert!(found(&files, "app/caller.hy").is_empty());
}

/// Failure case 3: twelve modules that each star-import the eleven others hold more than 10^8 paths of eight steps, and a name none of them defines was looked for along all of them.
#[test]
fn modules_that_all_star_import_each_other_are_looked_at_once_per_name() {
    let names: Vec<String> = (0..12).map(|at| format!("app/m{at}.hy")).collect();
    let texts: Vec<String> = (0..12)
        .map(|at| {
            let stars: String = (0..12).filter(|other| *other != at).map(|other| format!("(import app.m{other} *)\n")).collect();
            if at == 11 { stars + GUARDS } else { stars }
        })
        .collect();
    let caller = "(import app.m0 *)\n(defn shown [now] (str (spot-wait now)))\n(defn plain [now] (str (plain-wait now) (nowhere now)))\n";
    let mut files = vec![("app/__init__.py", ""), ("app/caller.hy", caller)];
    files.extend(names.iter().zip(&texts).map(|(name, text)| (name.as_str(), text.as_str())));
    assert_eq!(found(&files, "app/caller.hy"), vec![2]);
}

#[test]
fn a_defk_of_another_package_with_the_same_module_name_does_not_make_a_plain_function_a_defk() {
    let user = "(import tests.interpreters [handlers-for])\n(defn shown [] (len (handlers-for 1)))\n";
    let files = [
        ("packages/one-a/pyproject.toml", "[project]\nname = \"one-a\"\n"),
        ("packages/one-a/tests/interpreters.hy", "(defk handlers-for [n] {:pre [(: n int)] :post [(: % list)]} [])\n"),
        ("packages/one-a/tests/test_use.hy", user),
        ("packages/one-b/pyproject.toml", "[project]\nname = \"one-b\"\n"),
        ("packages/one-b/tests/interpreters.hy", "(defn handlers-for [n] [])\n(defn own [] (len (handlers-for 2)))\n"),
        ("packages/one-b/tests/test_use.hy", user),
    ];
    assert_eq!(found(&files, "packages/one-a/tests/test_use.hy"), vec![2]);
    assert!(found(&files, "packages/one-b/tests/test_use.hy").is_empty());
    assert!(found(&files, "packages/one-b/tests/interpreters.hy").is_empty());
}

/// Every way to give the bare answer a name, then use the name as a value (one line per definition).
#[test]
fn a_bare_answer_that_is_named_first_is_found_where_the_name_is_used() {
    let caller = "(import app.guards [spot-wait])\n(defk doubled [n] {:pre [(: n int)] :post [(: % int)]} (* n 2))\n\n(defk by-val [now] {:pre [(: now int)] :post [(: % int)]} (val w (spot-wait now)) (+ w 1))\n(defk by-var [now] {:pre [(: now int)] :post [(: % int)]} (var w (spot-wait now)) (+ w 1))\n(defk by-walrus [now] {:pre [(: now int)] :post [(: % int)]} (var w 0) (:= w (spot-wait now)) (+ w 1))\n(defk by-typed [now] {:pre [(: now int)] :post [(: % int)]} (val #^ int w (spot-wait now)) (+ w 1))\n(defk passed-on [now] {:pre [(: now int)] :post [(: % int)]} (val w (spot-wait now)) (<- d int (doubled w)) d)\n(defk passed-by-name [now] {:pre [(: now int)] :post [(: % int)]} (var w (spot-wait now)) (<- d int (doubled :n w)) d)\n(defk run-later [now] {:pre [(: now int)] :post [(: % int)]} (val w (spot-wait now)) (<- d int w) d)\n";
    let files = [("app/__init__.py", ""), ("app/guards.hy", GUARDS), ("app/caller.hy", caller)];
    assert_eq!(found(&files, "app/caller.hy"), vec![4, 5, 6, 7, 8, 9]);
}

/// Failure case 3: names with a character other than `-` that a Python name cannot hold (`kept?`) are spelled one way in the Hy index and another in the kept names of defks; compared as they
/// were, a defk so named was found neither in its own file nor through an import.
#[test]
fn a_defk_whose_name_ends_in_a_question_mark_is_found_in_its_own_file_and_through_imports() {
    let kept = "(defk kept-file? [name]\n  {:pre [(: name str)] :post [(: % bool)]}\n  True)\n\n(defn plain-file? [name] True)\n\n(defn lost [name] (not (kept-file? name)))\n(defn fine [name] (not (plain-file? name)))\n";
    let caller = "(import app.near [kept-file? plain-file?])\n(import app.kept :as k)\n(defn lost [name] (not (kept-file? name)))\n(defn lost-by-module [name] (not (k.kept-file? name)))\n(defn fine [name] (not (plain-file? name)))\n";
    let files = [("app/__init__.py", ""), ("app/kept.hy", kept), ("app/near.hy", "(import app.kept [kept-file? plain-file?])\n"), ("app/caller.hy", caller)];
    assert_eq!(found(&files, "app/kept.hy"), vec![7]);
    assert_eq!(found(&files, "app/caller.hy"), vec![3, 4]);
}
