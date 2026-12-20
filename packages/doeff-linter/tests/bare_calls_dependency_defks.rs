//! DOEFF126 on defks defined outside the repo — in a path dependency's Hy files (doeff_hy's `dump-json`, `parse` …).
//! Runs the binary and looks at the output of `--output-format editor-json`.
//!
//! The real case: agora-controllers f49e758fd8a1 ended `context-gate-record-text` (`:post` str) with `(dump-json (ContextGateFile …))`, a defk of `doeff_hy._wire`, called
//! bare. A Call came back in place of the text, the `:post` type check failed, and every turn on three turn hosts failed to start (2026-12-20). The rule knew only the repo's
//! own defks, so it was silent.
//!
//!   * Failure case 1: returning a dependency's defk bare from a defk whose `:post` refuses a Program is found — imported from its defining module (line 5), and through the
//!     package root that re-exports it with a `TYPE_CHECKING` import and a `_LAZY_EXPORTS` table, the shape of doeff_hy's `__init__.py` (line 9). Whole run and single-file run.
//!   * Failure case 2 (polarity): binding the answer with `<-` and returning the name (the shape of the fix e9ff60f4 — line 12) is not found, and a dependency's plain `defn`
//!     returned the same way (line 16) is not found.

use serde_json::Value;
use std::collections::BTreeSet;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

const PROJECT_PYPROJECT: &str = "[tool.doeff-linter]\nenable = [\"DOEFF126\"]\n\n[tool.doeff-linter.definitions]\npaths = [\"controllers\"]\n\n[tool.uv.sources]\nwirelib = { path = \"../wirelib\", editable = true }\n";

const WIRE_INIT: &str = "from typing import TYPE_CHECKING\n\nif TYPE_CHECKING:\n    from wirelib._wire import dump_json as dump_json\n    from wirelib._wire import plain_text as plain_text\n\n_LAZY_EXPORTS = {\"dump_json\": \"wirelib._wire\", \"plain_text\": \"wirelib._wire\"}\n";
const WIRE: &str = "(defk dump-json [value]\n  value)\n\n(defn plain-text [value]\n  (str value))\n";

const RECORDS: &str = r#"(import wirelib._wire [dump-json plain-text])
(import wirelib :as wire)

(defk record-text [value] {:post [(: % str)]}
  (dump-json value))

(defk record-text-via-root [value]
  {:post [(: % str)]}
  (wire.dump-json value))

(defk record-text-bound [value] {:post [(: % str)]}
  (<- text str (dump-json value))
  text)

(defk record-plain [value] {:post [(: % str)]}
  (plain-text value))
"#;

fn tree() -> tempfile::TempDir {
    let dir = tempfile::TempDir::new().unwrap();
    let files = [
        ("project/pyproject.toml", PROJECT_PYPROJECT),
        ("project/controllers/__init__.py", ""),
        ("project/controllers/records.hy", RECORDS),
        ("wirelib/src/wirelib/__init__.py", WIRE_INIT),
        ("wirelib/src/wirelib/_wire.hy", WIRE),
    ];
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

/// The 1-based lines of the DOEFF126 hits in controllers/records.hy, and every hit as (rule, path, line) for the failure message.
fn records_lines(report: &Value) -> (Vec<u64>, BTreeSet<(String, String, u64)>) {
    let all: BTreeSet<(String, String, u64)> = report["violations"]
        .as_array()
        .expect("list of violations")
        .iter()
        .map(|v| {
            let path = v["path"].as_str().or_else(|| v["file"].as_str()).unwrap_or("").to_string();
            (v["rule"].as_str().unwrap_or("").to_string(), path, v["range"]["start"]["line"].as_u64().expect("line") + 1)
        })
        .collect();
    let lines = all.iter().filter(|(rule, path, _)| rule == "DOEFF126" && path.ends_with("controllers/records.hy")).map(|(_, _, line)| *line).collect();
    (lines, all)
}

#[test]
fn a_dependency_defk_returned_bare_is_found_in_a_whole_run() {
    let dir = tree();
    let (lines, all) = records_lines(&editor(&dir.path().join("project"), &[], None));
    assert_eq!(lines, vec![5, 9], "{all:?}");
}

#[test]
fn a_dependency_defk_returned_bare_is_found_in_a_single_file_run() {
    let dir = tree();
    let (lines, all) = records_lines(&editor(&dir.path().join("project"), &["--stdin", "--path", "controllers/records.hy"], Some(RECORDS)));
    assert_eq!(lines, vec![5, 9], "{all:?}");
}
