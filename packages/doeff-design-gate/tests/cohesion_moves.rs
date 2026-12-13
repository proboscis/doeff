//! `doeff-design-gate cohesion --base <commit> --head <commit>` on a file moved inside its dir: a path the base does not have that is the
//! same blob as one file the change removed from the same dir, with the same standing in the declaration, carries `moved_from` (the old path, the blob, and the
//! findings the old body already had); `new_findings` stays whole. A copy, two candidates, a changed body, another dir, a declaration that names either file, a
//! glob that matches only one of them, no declaration, and the index (no `--head`) carry none, and a finding added to another file is still new.

use std::path::Path;
use std::process::Command;

use serde_json::Value;

/// The moved module: dispatch_rules.hy has unrelated rule groups (k_mod* = 5), so its measures give findings at any path.
fn rules() -> String {
    std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/cohesion/dispatch_rules.hy")).unwrap()
}

const PYPROJECT: &str = "[tool.doeff-linter]\narchitecture = \"architecture.hy\"\n";
const DECLARATION: &str = "(defarchitecture demo\n  :root \"pkg\"\n  :exclude [\"pkg/legacy/*.hy\"])\n";

fn git(dir: &Path, args: &[&str]) -> String {
    let output = Command::new("git").args(args).current_dir(dir).output().unwrap();
    assert!(output.status.success(), "git {:?}: {}", args, String::from_utf8_lossy(&output.stderr));
    String::from_utf8_lossy(&output.stdout).trim().to_string()
}

/// A repo whose `main` holds `base` and whose `HEAD` holds `head` (a file is written when its text is Some and removed when None).
fn repo(base: &[(&str, Option<&str>)], head: &[(&str, Option<&str>)]) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    git(root, &["init", "-q", "-b", "main"]);
    git(root, &["config", "user.email", "t@example.com"]);
    git(root, &["config", "user.name", "t"]);
    for (step, files) in [("base", base), ("head", head)] {
        for (rel, text) in files {
            let path = root.join(rel);
            match text {
                Some(text) => {
                    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
                    std::fs::write(&path, text).unwrap();
                }
                None => std::fs::remove_file(&path).unwrap(),
            }
        }
        git(root, &["add", "-A"]);
        git(root, &["commit", "-q", "-m", step]);
        if step == "base" {
            git(root, &["branch", "base"]);
        }
    }
    dir
}

/// The outcome of `cohesion --base base --head HEAD --paths <paths>` and its stderr.
fn measure(root: &Path, paths: &[&str]) -> (Value, String) {
    let output = Command::new(env!("CARGO_BIN_EXE_doeff-design-gate"))
        .args(["cohesion", "--base", "base", "--head", "HEAD", "--paths"])
        .args(paths)
        .current_dir(root)
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    assert_eq!(output.status.code(), Some(0), "stderr: {}", stderr);
    (serde_json::from_slice(&output.stdout).unwrap(), stderr)
}

fn entry<'a>(outcome: &'a Value, path: &str) -> &'a Value {
    let found = outcome["modules"].as_array().unwrap().iter().find(|m| m["path"] == path).unwrap_or_else(|| panic!("no {} in {}", path, outcome));
    assert!(found["error"].is_null(), "{}", found["error"]);
    found
}

fn kinds(findings: &Value) -> Vec<String> {
    findings.as_array().unwrap().iter().map(|f| f["kind"].as_str().unwrap().to_string()).collect()
}

/// The `moved_from` of `new` after the change `head` from `base` (null = no move held).
fn moved_from(base: &[(&str, Option<&str>)], head: &[(&str, Option<&str>)], new: &str) -> Value {
    let dir = repo(base, head);
    let (outcome, _) = measure(dir.path(), &[new]);
    entry(&outcome, new)["moved_from"].clone()
}

#[test]
fn a_file_moved_whole_inside_its_dir_names_the_old_path_the_blob_and_the_findings_it_had() {
    let body = rules();
    let dir = repo(
        &[("pyproject.toml", Some(PYPROJECT)), ("architecture.hy", Some(DECLARATION)), ("pkg/core/rules.hy", Some(&body))],
        &[("pkg/core/rules.hy", None), ("pkg/core/rules_entries.hy", Some(&body))],
    );
    let (outcome, stderr) = measure(dir.path(), &["pkg/core/rules_entries.hy"]);
    let moved = entry(&outcome, "pkg/core/rules_entries.hy");
    assert!(kinds(&moved["new_findings"]).contains(&"module-islands".to_string()), "{}", moved["new_findings"]);
    assert_eq!(moved["moved_from"]["path"], "pkg/core/rules.hy");
    assert_eq!(moved["moved_from"]["oid"], git(dir.path(), &["rev-parse", "HEAD:pkg/core/rules_entries.hy"]));
    assert_eq!(moved["moved_from"]["existing"], moved["new_findings"], "every finding of the same body is one the old file had");
    assert!(stderr.contains("1 moved of 1 added, 1 dirs listed at each commit"), "one listing of the dir at each commit: {}", stderr);
}

/// `moved_from` of `new` with the declaration at the base and `old` before the change `head`.
fn declared_move(old: &[(&str, Option<&str>)], head: &[(&str, Option<&str>)], new: &str) -> Value {
    let mut base = vec![("pyproject.toml", Some(PYPROJECT)), ("architecture.hy", Some(DECLARATION))];
    base.extend_from_slice(old);
    moved_from(&base, head, new)
}

#[test]
fn a_copy_two_candidates_a_changed_body_or_another_dir_is_no_move() {
    let body = rules();
    let old = [("pkg/core/rules.hy", Some(body.as_str()))];
    let new = "pkg/core/rules_entries.hy";
    assert!(!declared_move(&old, &[("pkg/core/rules.hy", None), (new, Some(&body))], new).is_null(), "the move itself holds");
    assert!(declared_move(&old, &[(new, Some(&body))], new).is_null(), "a copy: the old file stays");
    let twins = [("pkg/core/rules.hy", Some(body.as_str())), ("pkg/core/rules_twin.hy", Some(body.as_str()))];
    let both_gone = [("pkg/core/rules.hy", None), ("pkg/core/rules_twin.hy", None), (new, Some(body.as_str()))];
    assert!(declared_move(&twins, &both_gone, new).is_null(), "two old files of the same body");
    let split = [("pkg/core/rules.hy", None), ("pkg/core/rules_a.hy", Some(body.as_str())), ("pkg/core/rules_b.hy", Some(body.as_str()))];
    assert!(declared_move(&old, &split, "pkg/core/rules_a.hy").is_null(), "two new files of the same body");
    let changed = body.replace("\"Reads the text of a path.\"", "\"Reads the whole text of a path.\"");
    assert_ne!(changed, body);
    assert!(declared_move(&old, &[("pkg/core/rules.hy", None), (new, Some(&changed))], new).is_null(), "a changed body");
    let other = "pkg/entry/rules.hy";
    assert!(declared_move(&old, &[("pkg/core/rules.hy", None), (other, Some(&body))], other).is_null(), "another dir");
}

#[test]
fn a_declaration_that_names_either_file_or_a_glob_on_only_one_holds_no_move_and_a_comment_is_not_read() {
    let body = rules();
    let check = |base_declaration: &str, head_declaration: &str| -> Value {
        moved_from(
            &[("pyproject.toml", Some(PYPROJECT)), ("architecture.hy", Some(base_declaration)), ("pkg/core/rules.hy", Some(&body))],
            &[("architecture.hy", Some(head_declaration)), ("pkg/core/rules.hy", None), ("pkg/core/rules_entries.hy", Some(&body))],
            "pkg/core/rules_entries.hy",
        )
    };
    let naming_old = "(defarchitecture demo\n  :root \"pkg\"\n  :exclude [\"pkg/core/rules.hy\"])\n";
    assert!(check(naming_old, DECLARATION).is_null(), "the base names the old path");
    let naming_new = "(defarchitecture demo\n  :root \"pkg\"\n  :modules [\"pkg.core.rules_entries\"])\n";
    assert!(check(DECLARATION, naming_new).is_null(), "the head names the new module");
    let glob_on_both = "(defarchitecture demo\n  :root \"pkg\"\n  :exclude [\"pkg/core/rules*.hy\"])\n";
    assert!(!check(glob_on_both, glob_on_both).is_null(), "a glob on both files is the same standing");
    let glob_on_old = "(defarchitecture demo\n  :root \"pkg\"\n  :exclude [\"pkg/core/rules.*\"])\n";
    assert!(check(glob_on_old, glob_on_old).is_null(), "a glob on the old file only");
    let comment = "(defarchitecture demo\n  ;; pkg/core/rules.hy holds the rule groups\n  :root \"pkg\")\n";
    assert!(!check(comment, comment).is_null(), "a comment is not a declaration");
    let similar = "(defarchitecture demo\n  :root \"pkg\"\n  :modules [\"pkg.core.rules_old\"])\n";
    assert!(!check(similar, similar).is_null(), "pkg.core.rules is not read in pkg.core.rules_old");
}

#[test]
fn no_declaration_or_the_index_holds_no_move_and_a_finding_added_elsewhere_stays_new() {
    let body = rules();
    let undeclared = moved_from(&[("pkg/core/rules.hy", Some(&body))], &[("pkg/core/rules.hy", None), ("pkg/core/rules_entries.hy", Some(&body))], "pkg/core/rules_entries.hy");
    assert!(undeclared.is_null(), "no declaration: the convention is unknown");

    let dir = repo(
        &[("pyproject.toml", Some(PYPROJECT)), ("architecture.hy", Some(DECLARATION)), ("pkg/core/rules.hy", Some(&body))],
        &[("pkg/core/rules.hy", None), ("pkg/core/rules_entries.hy", Some(&body)), ("pkg/core/fresh.hy", Some(&body.replace("load-text", "load-bytes")))],
    );
    let (outcome, _) = measure(dir.path(), &["pkg/core/rules_entries.hy", "pkg/core/fresh.hy"]);
    let fresh = entry(&outcome, "pkg/core/fresh.hy");
    assert!(fresh["moved_from"].is_null());
    assert!(kinds(&fresh["new_findings"]).contains(&"module-islands".to_string()), "{}", fresh["new_findings"]);
    assert!(!entry(&outcome, "pkg/core/rules_entries.hy")["moved_from"].is_null());

    let index = Command::new(env!("CARGO_BIN_EXE_doeff-design-gate"))
        .args(["cohesion", "--base", "base", "--index", "--paths", "pkg/core/rules_entries.hy"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    let outcome: Value = serde_json::from_slice(&index.stdout).unwrap();
    assert!(entry(&outcome, "pkg/core/rules_entries.hy")["moved_from"].is_null(), "the index is not compared as a move");
}
