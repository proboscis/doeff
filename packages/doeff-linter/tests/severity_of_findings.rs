//! The severity of the findings of one rule does not depend on the order of the files.

use serde_json::{json, Value};
use std::path::Path;
use std::process::Command;

/// DOEFF011 gives info for an argument that only has the name of a flag, and warning for a bool one.
const INFO: &str = "def show(verbose):\n    return verbose\n";
const WARNING: &str = "def show(use_cache: bool):\n    return use_cache\n";

/// A package whose first file in path order gives the info and whose second gives the warning.
fn package() -> tempfile::TempDir {
    let dir = tempfile::TempDir::new().unwrap();
    std::fs::write(dir.path().join("pyproject.toml"), "[tool.doeff-linter]\nenable = [\"DOEFF011\"]\n").unwrap();
    std::fs::write(dir.path().join("a_info.py"), INFO).unwrap();
    std::fs::write(dir.path().join("b_warning.py"), WARNING).unwrap();
    dir
}

/// The standard output of one run in `dir`.
fn lint(dir: &Path, args: &[&str]) -> String {
    let output = Command::new(env!("CARGO_BIN_EXE_doeff-linter"))
        .arg("--no-log")
        .args(args)
        .current_dir(dir)
        .env("DOEFF_LINTER_NO_CACHE", "1")
        .env("NO_COLOR", "1")
        .output()
        .unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    String::from_utf8(output.stdout).unwrap()
}

const ORDERS: [[&str; 2]; 2] = [["a_info.py", "b_warning.py"], ["b_warning.py", "a_info.py"]];

#[test]
fn the_json_gives_each_finding_its_severity_and_the_rule_the_heaviest() {
    let dir = package();
    for order in ORDERS {
        let report: Value = serde_json::from_str(&lint(dir.path(), &[&["--output-format", "json"][..], &order].concat())).unwrap();
        assert_eq!(report[0]["severity"], "warning", "files given as {order:?}: {report}");
        let each: Vec<Value> = report[0]["violations"].as_array().unwrap().iter().map(|v| json!([v["file"], v["severity"]])).collect();
        assert_eq!(each, [json!(["a_info.py", "info"]), json!(["b_warning.py", "warning"])], "files given as {order:?}");
    }
}

#[test]
fn the_text_heads_the_rule_with_the_heaviest_severity() {
    let dir = package();
    for order in ORDERS {
        let text = lint(dir.path(), &order);
        assert!(text.contains("warning DOEFF011"), "files given as {order:?}: {text}");
    }
}
