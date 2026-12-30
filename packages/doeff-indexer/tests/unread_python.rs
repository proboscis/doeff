//! What the commands say about Python of the current grammar (PEP 701 f-strings) and about a file that is not Python.

use std::path::Path;
use std::process::{Command, Output};

/// An f-string with its own quotes and a backslash inside a replacement field, which Python reads since 3.12.
const NESTED_QUOTES: &str = r#"
from doeff import Ask, do

@do
def label(name: str):
    weight = yield Ask("weight")
    return f'{" font-weight=\"700\"" if weight else ""} {f'{name}'}'
"#;

/// A visible directory (the walk passes over names that start with a dot) with the given files.
fn tree(files: &[(&str, &str)]) -> tempfile::TempDir {
    let dir = tempfile::Builder::new().prefix("unread").tempdir().expect("tempdir");
    for (name, text) in files {
        std::fs::write(dir.path().join(name), text).expect("write source");
    }
    dir
}

fn indexed(root: &Path) -> Output {
    Command::new(env!("CARGO_BIN_EXE_doeff-indexer")).arg("--root").arg(root).arg("index").output().expect("run")
}

fn names(output: &Output) -> Vec<String> {
    let index: serde_json::Value = serde_json::from_slice(&output.stdout).expect("json on stdout");
    let entries = index["entries"].as_array().expect("entries");
    entries.iter().map(|entry| entry["qualified_name"].as_str().expect("name").to_string()).collect()
}

#[test]
fn a_file_with_a_nested_f_string_is_in_the_index() {
    let dir = tree(&[("labels.py", NESTED_QUOTES)]);
    let output = indexed(dir.path());
    assert_eq!(names(&output), vec!["labels.label"]);
    assert_eq!(String::from_utf8_lossy(&output.stderr), "");
}

#[test]
fn a_file_with_a_nested_f_string_has_its_dependencies() {
    let dir = tree(&[("labels.py", NESTED_QUOTES)]);
    let found = doeff_indexer::analyze_dependencies(dir.path()).expect("dependencies");
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].direct_ask_keys, vec!["weight"]);
}

#[test]
fn a_file_that_is_not_python_is_told_with_the_reason() {
    let dir = tree(&[("labels.py", NESTED_QUOTES), ("broken.py", "def broken(:\n    pass\n")]);
    let output = indexed(dir.path());
    assert!(output.status.success());
    assert_eq!(names(&output), vec!["labels.label"]);
    let told = String::from_utf8_lossy(&output.stderr);
    assert_eq!(told.lines().count(), 1, "{told}");
    assert!(told.contains("broken.py: cannot read the Python syntax tree: "), "{told}");
}
