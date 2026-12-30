//! What `seda` says about Python of the current grammar (PEP 701 f-strings) and about an imported file that is not Python.

use std::process::{Command, Output};

/// Two calls into the module `labels`, and an f-string that Python reads since 3.12.
const MAIN: &str = r#"
from doeff import Ask, do
from labels import label, title

@do
def main():
    name = yield Ask("name")
    first = yield label(name)
    second = yield title(name)
    return f"{f"{first}"} {"\n".join([second])}"
"#;

const LABELS: &str = r#"
from doeff import do
from weights import weight

@do
def label(name):
    found = yield weight()
    return f'{" font-weight=\"700\"" if found else ""} {f'{name}'}'

@do
def title(name):
    return (yield weight())
"#;

const WEIGHTS: &str = r#"
from doeff import Ask, do

@do
def weight():
    return (yield Ask("weight"))
"#;

/// The report on `main.main` with the given text in `labels.py`.
fn analyzed(labels: &str) -> Output {
    let dir = tempfile::tempdir().expect("tempdir");
    for (name, text) in [("main.py", MAIN), ("labels.py", labels), ("weights.py", WEIGHTS)] {
        std::fs::write(dir.path().join(name), text).expect("write source");
    }
    Command::new(env!("CARGO_BIN_EXE_seda")).args(["analyze", "main.main"]).current_dir(dir.path()).output().expect("run")
}

fn effects(output: &Output) -> Vec<String> {
    let report: serde_json::Value = serde_json::from_slice(&output.stdout)
        .unwrap_or_else(|error| panic!("{error}: {}", String::from_utf8_lossy(&output.stderr)));
    let effects = report["summary"]["effects"].as_array().expect("effects");
    effects.iter().map(|effect| effect["key"].as_str().expect("key").to_string()).collect()
}

#[test]
fn symbols_and_imports_are_followed_through_nested_f_strings() {
    let output = analyzed(LABELS);
    let found = effects(&output);
    assert!(found.iter().any(|key| key.contains("name")), "{found:?}");
    assert_eq!(found.iter().filter(|key| key.contains("weight")).count(), 2, "{found:?}");
    assert_eq!(String::from_utf8_lossy(&output.stderr), "");
}

#[test]
fn an_imported_file_that_is_not_python_is_told_once_with_the_reason() {
    let output = analyzed(&format!("{LABELS}\ndef broken(:\n    pass\n"));
    assert!(output.status.success());
    assert!(effects(&output).iter().any(|key| key.contains("name")));
    let told = String::from_utf8_lossy(&output.stderr);
    assert_eq!(told.matches("labels.py: cannot read the Python syntax tree: ").count(), 1, "{told}");
}
