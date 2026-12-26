//! `--head <commit> --format json` counts the code lines of the `.hy` files of the whole diff base..head (`hy_lines`):
//!   * an edited, an added, a removed, and a renamed file, whatever `--paths` names, in path order (no file = null);
//!   * a file that is not read makes the whole count unreadable, never a shorter one;
//!   * without `--head` the field is not written (not measured).

use std::path::Path;
use std::process::Command;

use serde_json::{json, Value};

fn git(dir: &Path, args: &[&str]) {
    let output = Command::new("git").args(args).current_dir(dir).output().unwrap();
    assert!(output.status.success(), "git {:?}: {}", args, String::from_utf8_lossy(&output.stderr));
}

fn commit(dir: &Path, files: &[(&str, &[u8])]) {
    for (rel, bytes) in files {
        let path = dir.join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, bytes).unwrap();
    }
    git(dir, &["add", "-A"]);
    git(dir, &["commit", "-q", "-m", "files"]);
}

/// A repo whose main holds three Hy files, on the branch of a change that adds `files` and removes and renames one each.
fn change(files: &[(&str, &[u8])]) -> tempfile::TempDir {
    let dir = tempfile::TempDir::new().unwrap();
    let root = dir.path();
    git(root, &["init", "-q", "-b", "main"]);
    git(root, &["config", "user.email", "t@example.com"]);
    git(root, &["config", "user.name", "t"]);
    commit(root, &[("a.rs", b"fn a() {}\n"), ("src/edited.hy", b"; why\n(f)\n"), ("src/removed.hy", b"(f)\n(g)\n"), ("src/renamed.hy", b"(h)\n(i)\n(j)\n")]);
    git(root, &["checkout", "-q", "-b", "work"]);
    git(root, &["rm", "-q", "src/removed.hy"]);
    git(root, &["mv", "src/renamed.hy", "src/other.hy"]);
    commit(root, files);
    dir
}

fn outcome(root: &Path, extra: &[&str]) -> Value {
    let output = Command::new(env!("CARGO_BIN_EXE_doeff-design-gate"))
        .args(["--base", "main", "--format", "json", "--undeclared"])
        .args(extra)
        .args(["--paths", "a.rs"])
        .current_dir(root)
        .output()
        .unwrap();
    serde_json::from_slice(&output.stdout).unwrap_or_else(|e| panic!("{}: {}", e, String::from_utf8_lossy(&output.stdout)))
}

#[test]
fn every_hy_file_of_the_diff_is_counted_at_both_ends() {
    let dir = change(&[("src/edited.hy", b"; why\n\n(f)\n(g)\n"), ("tests/test_new.hy", b"(t)\n"), ("b.py", b"b = 1\n")]);
    let file = |path: &str, before: Value, after: Value| json!({ "path": path, "before": before, "after": after });
    let files = [
        file("src/edited.hy", json!(1), json!(2)),
        file("src/other.hy", Value::Null, json!(3)),
        file("src/removed.hy", json!(2), Value::Null),
        file("src/renamed.hy", json!(3), Value::Null),
        file("tests/test_new.hy", Value::Null, json!(1)),
    ];
    assert_eq!(outcome(dir.path(), &["--head", "work"])["hy_lines"], json!({ "state": "counted", "files": files }));
}

#[test]
fn a_file_that_is_not_read_leaves_no_count() {
    let dir = change(&[("src/bytes.hy", b"(f \"\xff\")\n")]);
    let lines = &outcome(dir.path(), &["--head", "work"])["hy_lines"];
    assert_eq!(lines["state"], "unreadable");
    assert!(lines["why"].as_str().unwrap().contains("src/bytes.hy"), "{}", lines);
    assert!(lines.get("files").is_none());
}

#[test]
fn without_head_the_field_is_not_written() {
    let dir = change(&[("src/edited.hy", b"(f)\n(g)\n")]);
    assert!(outcome(dir.path(), &[]).get("hy_lines").is_none());
}
