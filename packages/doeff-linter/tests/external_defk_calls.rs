//! DOEFF126 knows the defks of the packages the repo imports (the index was the repo's own Hy files only).
//!
//! The real case: agora-controllers `f49e758fd8a` — a `:post str` defk returned `doeff_hy._wire`'s `dump-json` bare, and the turn start of production stopped.
//! The material is a project `app` with a sibling path dependency `lib` (`[tool.uv.sources]`), the way agora-controllers reaches `../doeff/packages/doeff-hy`:
//! `lib._wire` defines the defk, and `lib/__init__.py` re-exports it (the `TYPE_CHECKING` import and the `_LAZY_EXPORTS` table of `doeff_hy`).
//!
//!   * Path 1: the defk imported from its defining module (`(import lib._wire [dump-json])`).
//!   * Path 2: the defk imported through the package that re-exports it (`(import lib [dump-json])`).
//!   * Both are found in a whole run and in a single-file run; running the answer first (`<-`), and a plain function of the package, are not found.
//!   * A package the repo declares but whose source cannot be found is a note in the report (not a silent 0).

use serde_json::Value;
use std::collections::BTreeSet;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

const CONFIG: &str = "[project]\nname = \"app\"\ndependencies = [\"lib\"]\n\n[tool.uv.sources]\nlib = { path = \"../lib\", editable = true }\n\n[tool.doeff-linter]\nenable = [\"DOEFF126\"]\n\n[tool.doeff-linter.definitions]\npaths = [\"controllers\"]\n";
const LIB_INIT: &str = "from typing import TYPE_CHECKING\n\nif TYPE_CHECKING:\n    from lib._wire import dump_json as dump_json\n\n_LAZY_EXPORTS = {\"dump_json\": \"lib._wire\"}\n\n\ndef __getattr__(name):\n    raise AttributeError(name)\n";
const LIB_WIRE: &str = "(defk dump-json [value]\n  {:pre [(: value object)] :post [(: % str)]}\n  \"x\")\n\n(defn plain-text [value] \"x\")\n";
/// Line 4 returns the answer's Program where the `:post str` needs a string.
const DIRECT: &str = "(import lib._wire [dump-json])\n(defk record-text [value]\n  {:pre [(: value object)] :post [(: % str)]}\n  (dump-json value))\n";
const REEXPORTED: &str = "(import lib [dump-json])\n(defk record-text [value]\n  {:pre [(: value object)] :post [(: % str)]}\n  (dump-json value))\n";
const RUN_FIRST: &str = "(import lib._wire [dump-json])\n(defk record-text [value]\n  {:pre [(: value object)] :post [(: % str)]}\n  (<- text (dump-json value))\n  text)\n";
const PLAIN: &str = "(import lib._wire [plain-text])\n(defk record-text [value]\n  {:pre [(: value object)] :post [(: % str)]}\n  (plain-text value))\n";

fn project(config: &str, with_lib: bool) -> tempfile::TempDir {
    let dir = tempfile::TempDir::new().unwrap();
    let mut files = vec![
        ("app/pyproject.toml", config),
        ("app/controllers/__init__.py", ""),
        ("app/controllers/direct.hy", DIRECT),
        ("app/controllers/reexported.hy", REEXPORTED),
        ("app/controllers/run_first.hy", RUN_FIRST),
        ("app/controllers/plain.hy", PLAIN),
    ];
    if with_lib {
        files.extend([("lib/src/lib/__init__.py", LIB_INIT), ("lib/src/lib/_wire.hy", LIB_WIRE)]);
    }
    for (rel, text) in files {
        let path = dir.path().join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
    dir
}

fn editor(root: &Path, args: &[&str], stdin: Option<&str>) -> Value {
    let mut child = Command::new(env!("CARGO_BIN_EXE_doeff-linter"))
        .args(["--output-format", "editor-json", "--no-log"])
        .args(args)
        .current_dir(root)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(stdin.unwrap_or("").as_bytes()).unwrap();
    let output = child.wait_with_output().unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    serde_json::from_str(&stdout).unwrap_or_else(|error| panic!("not JSON ({}): {}\n{}", error, stdout, String::from_utf8_lossy(&output.stderr)))
}

fn hits(report: &Value) -> BTreeSet<(String, String, u64)> {
    report["violations"]
        .as_array()
        .expect("list of violations")
        .iter()
        .map(|v| {
            let path = v["path"].as_str().or_else(|| v["file"].as_str()).unwrap_or("").to_string();
            (v["rule"].as_str().unwrap_or("").to_string(), path, v["range"]["start"]["line"].as_u64().expect("line") + 1)
        })
        .collect()
}

fn lines_of(report: &Value, file: &str) -> Vec<u64> {
    hits(report).into_iter().filter(|(rule, path, _)| rule == "DOEFF126" && path.ends_with(file)).map(|(_, _, line)| line).collect()
}

#[test]
fn a_whole_run_finds_a_bare_call_of_a_package_defk_by_both_import_paths() {
    let dir = project(CONFIG, true);
    let report = editor(&dir.path().join("app"), &[], None);
    let all = hits(&report);
    assert_eq!(lines_of(&report, "controllers/direct.hy"), vec![4], "direct import: {all:?}");
    assert_eq!(lines_of(&report, "controllers/reexported.hy"), vec![4], "re-exported import: {all:?}");
    assert!(lines_of(&report, "controllers/run_first.hy").is_empty(), "the answer run first is not a bare call: {all:?}");
    assert!(lines_of(&report, "controllers/plain.hy").is_empty(), "a plain function of the package is not a defk: {all:?}");
}

#[test]
fn a_single_file_run_finds_a_bare_call_of_a_package_defk_by_both_import_paths() {
    let dir = project(CONFIG, true);
    let root = dir.path().join("app");
    let direct = editor(&root, &["--stdin", "--path", "controllers/direct.hy"], Some(DIRECT));
    assert_eq!(lines_of(&direct, "controllers/direct.hy"), vec![4], "{:?}", hits(&direct));
    let reexported = editor(&root, &["--stdin", "--path", "controllers/reexported.hy"], Some(REEXPORTED));
    assert_eq!(lines_of(&reexported, "controllers/reexported.hy"), vec![4], "{:?}", hits(&reexported));
    let run_first = editor(&root, &["--stdin", "--path", "controllers/run_first.hy"], Some(RUN_FIRST));
    assert!(lines_of(&run_first, "controllers/run_first.hy").is_empty(), "{:?}", hits(&run_first));
}

#[test]
fn a_declared_package_whose_source_is_missing_is_a_note_not_a_silent_zero() {
    let dir = project(CONFIG, false);
    let root = dir.path().join("app");
    let output = Command::new(env!("CARGO_BIN_EXE_doeff-linter")).args(["--no-log"]).current_dir(&root).output().unwrap();
    // The text run prints the report's notes on stderr as `doeff-linter: notice -- …` (editor-json does not carry them).
    let notes = String::from_utf8_lossy(&output.stderr).to_string();
    assert!(notes.contains("notice") && notes.contains("`lib`") && notes.contains("DOEFF126"), "the note names the package: {notes}");
    assert!(hits(&editor(&root, &[], None)).iter().all(|(rule, _, _)| rule != "DOEFF126"));
}
