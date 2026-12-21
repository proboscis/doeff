//! `--head <commit> --format json` lists the paths of the whole diff base..head that git judges binary (`binary`), by the attributes of the base:
//!   * a binary file the change adds (a .3mf zip) is listed, and a source file it edits is not;
//!   * a `.gitattributes` the change brings (`*.rs binary`) does not make its own source binary;
//!   * the list does not depend on `--paths` (the gate is given only the paths of the languages it measures);
//!   * without `--head` the field is not written (not measured).

use std::path::Path;
use std::process::Command;

use serde_json::Value;

fn git(dir: &Path, args: &[&str]) {
    let output = Command::new("git").args(args).current_dir(dir).output().unwrap();
    assert!(output.status.success(), "git {:?}: {}", args, String::from_utf8_lossy(&output.stderr));
}

fn write(dir: &Path, rel: &str, bytes: &[u8]) {
    let path = dir.join(rel);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, bytes).unwrap();
}

const DECLARATION: &str = "(defarchitecture sample\n  :root \"app\"\n  :layers [(layer core :roles [judgment] :imports [core])])\n";
const ZIP: &[u8] = b"PK\x03\x04\x00\x00\x00\x08\x00\x00\xff\x00";

/// A repo whose main holds a.rs; the change (branch work) edits a.rs, adds `extra` files, and is committed.
fn change(extra: &[(&str, &[u8])]) -> tempfile::TempDir {
    let dir = tempfile::TempDir::new().unwrap();
    let root = dir.path();
    git(root, &["init", "-q", "-b", "main"]);
    git(root, &["config", "user.email", "t@example.com"]);
    git(root, &["config", "user.name", "t"]);
    write(root, "architecture.hy", DECLARATION.as_bytes());
    write(root, "a.rs", b"fn a() {}\n");
    git(root, &["add", "-A"]);
    git(root, &["commit", "-q", "-m", "base"]);
    git(root, &["checkout", "-q", "-b", "work"]);
    write(root, "a.rs", b"fn a() { let _x = 1; }\n");
    for (rel, bytes) in extra {
        write(root, rel, bytes);
    }
    git(root, &["add", "-A"]);
    git(root, &["commit", "-q", "-m", "change"]);
    dir
}

fn outcome(root: &Path, extra: &[&str], paths: &[&str]) -> Value {
    let output = Command::new(env!("CARGO_BIN_EXE_doeff-design-gate"))
        .args(["--base", "main", "--format", "json", "--undeclared"])
        .args(extra)
        .arg("--paths")
        .args(paths)
        .current_dir(root)
        .output()
        .unwrap();
    serde_json::from_slice(&output.stdout).unwrap_or_else(|e| panic!("{}: {}", e, String::from_utf8_lossy(&output.stdout)))
}

fn binary(outcome: &Value) -> Vec<&str> {
    outcome["binary"].as_array().unwrap().iter().map(|p| p.as_str().unwrap()).collect()
}

#[test]
fn a_binary_file_the_change_adds_is_listed_and_an_edited_source_is_not() {
    let dir = change(&[("tests/fixture/m.3mf", ZIP)]);
    let got = outcome(dir.path(), &["--head", "work"], &["a.rs"]);
    assert_eq!(binary(&got), vec!["tests/fixture/m.3mf"]);
}

#[test]
fn a_gitattributes_the_change_brings_does_not_make_its_own_source_binary() {
    let dir = change(&[(".gitattributes", b"*.rs binary\n")]);
    let got = outcome(dir.path(), &["--head", "work"], &["a.rs"]);
    assert_eq!(binary(&got), Vec::<&str>::new());
}

#[test]
fn the_list_does_not_depend_on_the_paths_the_gate_is_given() {
    let dir = change(&[("tests/fixture/m.3mf", ZIP)]);
    let only_rs = outcome(dir.path(), &["--head", "work"], &["a.rs"]);
    assert!(binary(&only_rs).contains(&"tests/fixture/m.3mf"));
}

#[test]
fn without_head_the_field_is_not_written() {
    let dir = change(&[("tests/fixture/m.3mf", ZIP)]);
    let got = outcome(dir.path(), &[], &["a.rs"]);
    assert!(got.get("binary").is_none());
}

#[test]
fn the_json_keys_and_their_order_are_those_of_each_option() {
    let dir = change(&[]);
    let keys = |extra: &[&str]| -> Vec<String> { outcome(dir.path(), extra, &["a.rs"]).as_object().unwrap().keys().cloned().collect() };
    // `Value` keeps keys sorted, so the order is read from the text of the outcome instead.
    let text = |extra: &[&str]| -> String {
        let output = Command::new(env!("CARGO_BIN_EXE_doeff-design-gate"))
            .args(["--base", "main", "--format", "json", "--undeclared"])
            .args(extra)
            .args(["--paths", "a.rs"])
            .current_dir(dir.path())
            .output()
            .unwrap();
        String::from_utf8(output.stdout).unwrap()
    };
    let order = |text: &str, names: &[&str]| -> bool {
        let at: Vec<usize> = names.iter().map(|n| text.find(&format!("\"{}\":", n)).unwrap_or_else(|| panic!("{} missing in {}", n, text))).collect();
        at.windows(2).all(|w| w[0] < w[1])
    };
    assert!(order(&text(&["--classify-trigger", "--head", "work"]), &["verdict", "hits", "facts", "srp_review_required", "triggers", "declaration", "not_applicable", "binary"]));
    assert!(order(&text(&[]), &["verdict", "hits", "facts", "declaration", "not_applicable"]));
    assert!(!text(&[]).contains("srp_review_required"));
    assert!(!keys(&["--head", "work"]).contains(&"srp_review_required".to_string()));
}
