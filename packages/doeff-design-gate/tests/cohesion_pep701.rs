//! `cohesion` on Python that writes f-strings of Python 3.12 and later (PEP 701). A base that holds one was unreadable, so the review of any change of that file stopped, even of a change
//! that removed the string; a file that is not Python still is an `error` of its entry.

use std::path::Path;
use std::process::Command;

use serde_json::Value;

/// Line 1352 of agent-commons `build_page.py` (d005d64) inside a function.
const PAGE: &str = r#"import html


def legend(chip, k):
    return f'{" font-weight=\"700\"" if k == 0 else ""} fill="var(--kit-fig-text)">{html.escape(chip.text)}</text>'
"#;

fn git(dir: &Path, args: &[&str]) {
    let output = Command::new("git").args(args).current_dir(dir).output().unwrap();
    assert!(output.status.success(), "git {:?}: {}", args, String::from_utf8_lossy(&output.stderr));
}

/// The entry `cohesion --base` writes for `page.py` changed from `base` to `after`.
fn changed(base: &str, after: &str) -> Value {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    git(root, &["init", "-q", "-b", "main"]);
    git(root, &["config", "user.email", "t@example.com"]);
    git(root, &["config", "user.name", "t"]);
    std::fs::write(root.join("page.py"), base).unwrap();
    git(root, &["add", "-A"]);
    git(root, &["commit", "-q", "-m", "base"]);
    std::fs::write(root.join("page.py"), after).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_doeff-design-gate")).args(["cohesion", "--repo"]).arg(root).args(["--base", "main", "--paths", "page.py"]).output().unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    let outcome: Value = serde_json::from_slice(&output.stdout).unwrap();
    outcome["modules"][0].clone()
}

#[test]
fn a_base_and_a_change_that_hold_such_strings_are_both_measured() {
    let entry = changed(PAGE, &format!("{}\n\ndef title(chip):\n    return f\"{{chip[\"title\"]}}\"\n", PAGE));
    assert!(entry["error"].is_null(), "{}", entry["error"]);
    assert!(entry["before"].is_object() && entry["after"].is_object(), "{}", entry);
}

#[test]
fn a_file_that_is_not_python_is_an_error_of_its_entry() {
    let entry = changed(PAGE, "def legend(:\n    pass\n");
    assert!(entry["error"].as_str().is_some_and(|reason| reason.contains("does not form a syntax tree")), "{}", entry);
}
