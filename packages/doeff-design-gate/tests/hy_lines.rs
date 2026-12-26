//! `--head <commit> --format json` counts the code lines of the `.hy` files of the whole diff base..head (`hy_lines`):
//!   * an edited, an added, a removed, and a renamed file, whatever `--paths` names, in path order (no file = 0);
//!   * a file that is not read leaves the change without a count, never with a shorter one;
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
    let file = |path: &str, before: usize, after: usize| json!({ "path": path, "before": before, "after": after });
    let files = [
        file("src/edited.hy", 1, 2),
        file("src/other.hy", 0, 3),
        file("src/removed.hy", 2, 0),
        file("src/renamed.hy", 3, 0),
        file("tests/test_new.hy", 0, 1),
    ];
    assert_eq!(outcome(dir.path(), &["--head", "work"])["hy_lines"], json!(files));
}

#[test]
fn a_file_that_is_not_read_leaves_no_count() {
    let dir = change(&[("src/bytes.hy", b"(f \"\xff\")\n")]);
    let got = outcome(dir.path(), &["--head", "work"]);
    assert!(got.get("hy_lines").is_none(), "{}", got);
    assert!(got.get("binary").is_some());
}

#[test]
fn without_head_the_field_is_not_written() {
    let dir = change(&[("src/edited.hy", b"(f)\n(g)\n")]);
    assert!(outcome(dir.path(), &[]).get("hy_lines").is_none());
}
