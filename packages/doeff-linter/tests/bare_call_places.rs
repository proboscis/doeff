//! Test for `[tool.doeff-linter.bare_calls]` — places where only DOEFF126 (a bare defk call) judges, on top of the population of `definitions`.
//! Runs the binary and looks at the output of `--output-format editor-json`.
//!
//! The material is the shape of a client CLI package kept in a nested dir with its own pyproject.toml (`agent-env/cli`, wheel package `agora_cli`): its files import
//! each other as `agora_cli.…`, and its definitions are not written in the repo's definition style (plain `defn`).
//!
//!   * Failure case 1 (population): adding the CLI to `definitions.paths` would apply DOEFF110-112 and 119 to every `defn` there. With `bare_calls.paths` only DOEFF126 judges it —
//!     the defn in the CLI gets no DOEFF110, while the definitions population still does. Without the section nothing in the CLI is judged (polarity).
//!   * Failure case 2 (module names): before the fix, a CLI file's module was its path from the repo root (`agent-env.cli.agora_cli.until`), which no import spells, so a defk
//!     called bare from another module of the CLI (`(import agora_cli.until [inline-until-of])`) was not found. It is found in a whole run and in a single-file run.
//!   * Failure case 3 (f-string): a bare call inside an f-string's replacement field is found.

use serde_json::Value;
use std::collections::BTreeSet;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

const DEFINITIONS: &str = "[tool.doeff-linter]\nenable = [\"DOEFF110\", \"DOEFF126\"]\n\n[tool.doeff-linter.definitions]\npaths = [\"controllers\"]\n";
const BARE_CALLS: &str = "\n[tool.doeff-linter.bare_calls]\npaths = [\"agent-env/cli\"]\nexclude_parts = [\"__pycache__\"]\n";

const CLI_PYPROJECT: &str = "[project]\nname = \"agora-cli\"\n\n[tool.hatch.build.targets.wheel]\npackages = [\"agora_cli\"]\n";
const UNTIL: &str = "(defk inline-until-of [text]\n  {:pre [(: text str)] :post [(: % str)]}\n  text)\n\n(defn plain-helper [x] x)\n";
/// Lines 4 and 8 call the defk of another module of the CLI bare (8 inside an f-string); line 5 runs it (not a bare call).
const EXEC_MAIN: &str = "(import agora_cli.until [inline-until-of])\n\n(defn main [argv]\n  (print (len (inline-until-of (get argv 0))))\n  (run (inline-until-of \"y\")))\n\n(defn banner []\n  (print f\"until {(inline-until-of \"x\")}\"))\n";

fn repo(config: &str) -> tempfile::TempDir {
    let dir = tempfile::TempDir::new().unwrap();
    let files = [
        ("pyproject.toml", config),
        ("agent-env/cli/pyproject.toml", CLI_PYPROJECT),
        ("agent-env/cli/agora_cli/__init__.py", ""),
        ("agent-env/cli/agora_cli/until.hy", UNTIL),
        ("agent-env/cli/agora_cli/exec_main.hy", EXEC_MAIN),
        ("controllers/__init__.py", ""),
        ("controllers/app.hy", "(defn ctrl [] 1)\n"),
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

/// (rule, path, 1-based line) of every violation.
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

/// The lines of `rule` in files whose path ends with `file`.
fn lines_of(report: &Value, rule: &str, file: &str) -> Vec<u64> {
    hits(report).into_iter().filter(|(r, p, _)| r == rule && p.ends_with(file)).map(|(_, _, line)| line).collect()
}

#[test]
fn bare_call_places_are_judged_by_doeff126_alone_with_source_root_module_names() {
    let dir = repo(&format!("{DEFINITIONS}{BARE_CALLS}"));
    let report = editor(dir.path(), &[], None);
    let all = hits(&report);
    // Module-crossing bare calls (line 4) and the one inside the f-string (line 8) are found; the run on line 5 is not.
    assert_eq!(lines_of(&report, "DOEFF126", "agora_cli/exec_main.hy"), vec![4, 8], "{all:?}");
    // The definition-style rules do not reach the CLI (its defns get no DOEFF110) — they still judge the definitions population.
    assert!(all.iter().all(|(rule, path, _)| rule == "DOEFF126" || !path.contains("agent-env/")), "{all:?}");
    assert_eq!(lines_of(&report, "DOEFF110", "controllers/app.hy"), vec![1], "{all:?}");
}

#[test]
fn without_the_section_the_cli_is_not_judged() {
    let dir = repo(DEFINITIONS);
    let report = editor(dir.path(), &[], None);
    let all = hits(&report);
    assert!(all.iter().all(|(_, path, _)| !path.contains("agent-env/")), "{all:?}");
    assert_eq!(lines_of(&report, "DOEFF110", "controllers/app.hy"), vec![1], "{all:?}");
}

#[test]
fn a_single_file_run_finds_the_module_crossing_bare_call() {
    let dir = repo(&format!("{DEFINITIONS}{BARE_CALLS}"));
    let report = editor(dir.path(), &["--stdin", "--path", "agent-env/cli/agora_cli/exec_main.hy"], Some(EXEC_MAIN));
    assert_eq!(lines_of(&report, "DOEFF126", "agora_cli/exec_main.hy"), vec![4, 8], "{:?}", hits(&report));
    assert!(lines_of(&report, "DOEFF110", "agora_cli/exec_main.hy").is_empty(), "{:?}", hits(&report));
}

#[test]
fn bare_calls_without_definitions_is_a_configuration_error() {
    let dir = repo(&format!("[tool.doeff-linter]\nenable = [\"DOEFF126\"]\n{BARE_CALLS}"));
    let output = Command::new(env!("CARGO_BIN_EXE_doeff-linter")).args(["--output-format", "editor-json", "--no-log"]).current_dir(dir.path()).output().unwrap();
    let text = format!("{}{}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));
    assert!(text.contains("bare_calls"), "the problem names the section: {text}");
}
