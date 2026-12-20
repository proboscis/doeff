//! `doeff-design-gate cohesion --base` on a change whose paths include git links: a symlink (mode 120000 — its blob is the
//! path it points at, `../../tools/backend.py`) and a submodule (mode 160000) hold no source, so they are not parsed as one. Each is written with `link`
//! (`symlink` | `submodule`), the measure of an empty module as `after`, nothing touched, no finding and no `error`, and the other paths of the same change
//! are measured as before — at a commit (`--head`, with `--include-meso --include-evidence` as the SRP review runs it), in the index (`--index`), and in
//! the work tree. Before the fix the symlink was read as Python and its entry was the error "invalid syntax … at byte offset 0", which made the review's
//! facts unavailable.

use std::path::Path;
use std::process::Command;

use serde_json::Value;

const BACKEND: &str = "def build(target):\n    \"\"\"Build the target.\"\"\"\n    return target\n";
const BACKEND_AFTER: &str = "def build(target):\n    \"\"\"Build the target.\"\"\"\n    return target\n\n\ndef clean(target):\n    \"\"\"Remove the built target.\"\"\"\n    return None\n";
const LINK: &str = "packages/reader/backend.py";
const LINK_TARGET: &str = "../../tools/backend.py";
const SUBMODULE: &str = "packages/vendored.py";

fn git(dir: &Path, args: &[&str]) -> String {
    let output = Command::new("git").args(args).current_dir(dir).output().unwrap();
    assert!(output.status.success(), "git {:?}: {}", args, String::from_utf8_lossy(&output.stderr));
    String::from_utf8_lossy(&output.stdout).trim().to_string()
}

/// A repo whose branch `base` holds tools/backend.py, with the change (the file grown, a symlink to it, a submodule entry) left in the work tree and the
/// index — and committed as `HEAD` when `commit` is set.
fn repo(commit: bool) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    git(root, &["init", "-q", "-b", "main"]);
    git(root, &["config", "user.email", "t@example.com"]);
    git(root, &["config", "user.name", "t"]);
    std::fs::create_dir_all(root.join("tools")).unwrap();
    std::fs::write(root.join("tools/backend.py"), BACKEND).unwrap();
    git(root, &["add", "-A"]);
    git(root, &["commit", "-q", "-m", "base"]);
    git(root, &["branch", "base"]);
    std::fs::write(root.join("tools/backend.py"), BACKEND_AFTER).unwrap();
    std::fs::create_dir_all(root.join("packages/reader")).unwrap();
    std::os::unix::fs::symlink(LINK_TARGET, root.join(LINK)).unwrap();
    git(root, &["add", "-A"]);
    let base = git(root, &["rev-parse", "base"]);
    git(root, &["update-index", "--add", "--cacheinfo", &format!("160000,{},{}", base, SUBMODULE)]);
    if commit {
        git(root, &["commit", "-q", "-m", "head"]);
    }
    dir
}

/// The outcome of `cohesion --base base <how> --paths <paths>`.
fn measure(root: &Path, how: &[&str], paths: &[&str]) -> Value {
    let output = Command::new(env!("CARGO_BIN_EXE_doeff-design-gate"))
        .args(["cohesion", "--base", "base"])
        .args(how)
        .arg("--paths")
        .args(paths)
        .current_dir(root)
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(0), "stderr: {}", String::from_utf8_lossy(&output.stderr));
    serde_json::from_slice(&output.stdout).unwrap()
}

fn entry<'a>(outcome: &'a Value, path: &str) -> &'a Value {
    let found = outcome["modules"].as_array().unwrap().iter().find(|m| m["path"] == path).unwrap_or_else(|| panic!("no {} in {}", path, outcome));
    assert!(found["error"].is_null(), "{}: {}", path, found["error"]);
    found
}

/// The link entry: `link` names its kind, `after` is an empty module, nothing is touched and nothing found.
fn assert_left_out(outcome: &Value, path: &str, kind: &str) {
    let link = entry(outcome, path);
    assert_eq!(link["link"], kind, "{}", link);
    assert!(link["after"].is_object(), "{}", link);
    assert_eq!(link["after"]["functions"], serde_json::json!([]), "{}", link);
    assert_eq!(link["touched"], serde_json::json!([]), "{}", link);
    assert_eq!(link["new_findings"], serde_json::json!([]), "{}", link);
    assert!(link["evidence"].is_null(), "{}", link);
}

/// The file the symlink points at is measured under its own path: the change added `clean`.
fn assert_target_measured(outcome: &Value) {
    let target = entry(outcome, "tools/backend.py");
    assert!(target["link"].is_null(), "{}", target);
    assert!(target["touched"].as_array().unwrap().iter().any(|t| t == "function:clean"), "{}", target);
}

#[test]
fn a_symlink_and_a_submodule_at_head_are_left_out_and_the_rest_is_measured() {
    let dir = repo(true);
    let outcome = measure(dir.path(), &["--head", "HEAD", "--include-meso", "--include-evidence"], &[LINK, SUBMODULE, "tools/backend.py"]);
    assert_left_out(&outcome, LINK, "symlink");
    assert_left_out(&outcome, SUBMODULE, "submodule");
    assert_target_measured(&outcome);
}

#[test]
fn a_symlink_at_head_is_not_parsed_as_python() {
    // The shape of the failing review: the symlink and the file it points at, with no submodule (before the fix: "invalid syntax … at byte offset 0").
    let dir = repo(true);
    let outcome = measure(dir.path(), &["--head", "HEAD", "--include-meso", "--include-evidence"], &[LINK, "tools/backend.py"]);
    assert_left_out(&outcome, LINK, "symlink");
    assert_target_measured(&outcome);
}

#[test]
fn a_symlink_and_a_submodule_in_the_index_are_left_out() {
    let dir = repo(false);
    let outcome = measure(dir.path(), &["--index"], &[LINK, SUBMODULE, "tools/backend.py"]);
    assert_left_out(&outcome, LINK, "symlink");
    assert_left_out(&outcome, SUBMODULE, "submodule");
    assert_target_measured(&outcome);
}

#[test]
fn a_symlink_in_the_work_tree_is_left_out() {
    let dir = repo(false);
    let outcome = measure(dir.path(), &[], &[LINK, "tools/backend.py"]);
    assert_left_out(&outcome, LINK, "symlink");
    assert_target_measured(&outcome);
}

#[test]
fn a_symlink_at_the_base_is_no_base() {
    let dir = repo(true);
    let root = dir.path();
    // The symlink becomes a file: its base is no source, so the file is measured as added (every entity touched), not against the link's text.
    git(root, &["branch", "-f", "base", "HEAD"]);
    std::fs::remove_file(root.join(LINK)).unwrap();
    std::fs::write(root.join(LINK), BACKEND).unwrap();
    git(root, &["add", "-A"]);
    git(root, &["commit", "-q", "-m", "file"]);
    let outcome = measure(root, &["--head", "HEAD"], &[LINK]);
    let file = entry(&outcome, LINK);
    assert!(file["link"].is_null(), "{}", file);
    assert!(file["before"].is_null(), "{}", file);
    assert!(file["touched"].as_array().unwrap().iter().any(|t| t == "function:build"), "{}", file);
}
