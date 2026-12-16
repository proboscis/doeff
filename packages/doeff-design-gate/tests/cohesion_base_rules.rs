//! `cohesion --base <commit> --include-base-rules <watched> --paths …` on a git repo whose base declares :design-evidence with a guard:
//!   * `base_rules.declared` holds every type of the shapes ledger in the dirs of the changed paths (a type the change does not touch too, not one of another
//!     dir) with the fields an approval at the base lets it grow, and the watched file at the base as it is.
//!   * An approval with a problem (a review not of the declared spelling, no why) lets no field grow, so its field is not in `approved`.
//!   * A base without :design-evidence is `undeclared`, and the rest of the outcome is what it is without the flag.
//!   * More types than `MAX_BASE_SHAPES` over the dirs of the changed paths (each dir under it alone), and a watched file larger than `MAX_WATCHED_BYTES`, are
//!     `over-limit` with the reason, and nothing of the rules is written.
//!   * Without the flag the outcome has no `base_rules`.

use std::path::Path;
use std::process::Command;

use serde_json::{json, Value};

const DECLARATION: &str = r#"
(defarchitecture sample
  :root "app"
  :layers [(layer core :roles [judgment] :imports [core])]
  :design-evidence {:files ["app/**/*.hy"] :existing "design-existing.toml" :review-pattern r"^rv-[0-9]+$"
                    :guard {:base "main" :approvals "design/approvals.toml" :approval-pattern r"^req-[0-9]+$"}})
"#;

const UNDECLARED: &str = r#"
(defarchitecture sample
  :root "app"
  :layers [(layer core :roles [judgment] :imports [core])])
"#;

const WATCHED: &str = "[[set]]\nname = \"LOOP-FILES\"\nkind = \"glob\"\nglobs = [\"server.hy\"]\n";

/// Approvals at the base: `note` on Kept (spelled), `tag` on Kept (a review not of the spelling), `owner` on Kept (no why), `when` on Other (spelled).
const APPROVALS: &str = r#"
[[approval]]
ledger = "fields"
key = "app/core/kept.hy::Kept"
value = "note"
review = "req-1"
why = "a kept card carries its note"

[[approval]]
ledger = "fields"
key = "app/core/kept.hy::Kept"
value = "tag"
review = "rv-9"
why = "not of the spelling"

[[approval]]
ledger = "fields"
key = "app/core/kept.hy::Kept"
value = "owner"
review = "req-2"
why = ""

[[approval]]
ledger = "fields"
key = "app/other/other.hy::Other"
value = "when"
review = "req-3"
why = "another dir"
"#;

fn git(dir: &Path, args: &[&str]) {
    let output = Command::new("git").args(args).current_dir(dir).output().unwrap();
    assert!(output.status.success(), "git {:?}: {}", args, String::from_utf8_lossy(&output.stderr));
}

fn write(dir: &Path, rel: &str, text: &str) {
    let path = dir.join(rel);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

/// A shapes ledger holding `keys` (the fingerprints are not read by the base rules).
fn ledger(keys: &[String]) -> String {
    let lines: Vec<String> = keys.iter().map(|key| format!("{:?} = \"0000000000000000\"", key)).collect();
    format!("[shapes]\n{}\n", lines.join("\n"))
}

/// A repo whose main holds `declaration`, the ledger of `keys`, the approvals, `watched` (if any) and app/core/{kept,debt}.hy, app/other/other.hy, and whose
/// work tree changes app/core/kept.hy.
fn repo(declaration: &str, keys: &[String], watched: Option<&str>) -> tempfile::TempDir {
    let dir = tempfile::TempDir::new().unwrap();
    let root = dir.path();
    git(root, &["init", "-q", "-b", "main"]);
    git(root, &["config", "user.email", "t@example.com"]);
    git(root, &["config", "user.name", "t"]);
    write(root, "pyproject.toml", "[tool.doeff-linter]\nenable = [\"DOEFF212\", \"DOEFF214\"]\n");
    write(root, "architecture.hy", declaration);
    write(root, "app/core/kept.hy", "(defrecord Kept\n  (#^ str card))\n");
    write(root, "app/core/debt.hy", "(defrecord Debt\n  (#^ str card))\n");
    write(root, "app/other/other.hy", "(defrecord Other\n  (#^ str card))\n");
    write(root, "design-existing.toml", &ledger(keys));
    write(root, "design/approvals.toml", APPROVALS);
    if let Some(text) = watched {
        write(root, "architecture/watched.toml", text);
    }
    git(root, &["add", "-A"]);
    git(root, &["commit", "-q", "-m", "base"]);
    write(root, "app/core/kept.hy", "(defrecord Kept\n  (#^ str card)\n  (#^ str note))\n");
    dir
}

fn keys(names: &[&str]) -> Vec<String> {
    names.iter().map(|name| name.to_string()).collect()
}

fn measure(root: &Path, flag: bool, paths: &[&str]) -> Value {
    let mut command = Command::new(env!("CARGO_BIN_EXE_doeff-design-gate"));
    command.arg("cohesion").arg("--repo").arg(root).args(["--base", "main"]);
    if flag {
        command.args(["--include-base-rules", "architecture/watched.toml"]);
    }
    let output = command.arg("--paths").args(paths).output().unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    serde_json::from_slice(&output.stdout).unwrap()
}

const BASE_KEYS: [&str; 3] = ["app/core/kept.hy::Kept", "app/core/debt.hy::Debt", "app/other/other.hy::Other"];

#[test]
fn the_base_rules_hold_the_types_of_the_changed_dirs_with_their_approved_fields_and_the_watched_file() {
    let dir = repo(DECLARATION, &keys(&BASE_KEYS), Some(WATCHED));
    let outcome = measure(dir.path(), true, &["app/core/kept.hy"]);
    assert_eq!(
        outcome["base_rules"],
        json!({"declared": {
            "shapes": [{"site": "app/core/debt.hy::Debt", "approved": []}, {"site": "app/core/kept.hy::Kept", "approved": ["note"]}],
            "watched": {"present": WATCHED}
        }}),
        "{outcome}"
    );
    // A base without the watched file says so, and the shapes are still given.
    let dir = repo(DECLARATION, &keys(&BASE_KEYS), None);
    let outcome = measure(dir.path(), true, &["app/core/kept.hy"]);
    assert_eq!(outcome["base_rules"]["declared"]["watched"], json!({"absent": "architecture/watched.toml is not at the base"}));
}

#[test]
fn an_approval_with_a_problem_lets_no_field_grow_and_an_undeclared_base_says_so() {
    let dir = repo(DECLARATION, &keys(&BASE_KEYS), Some(WATCHED));
    let outcome = measure(dir.path(), true, &["app/core/kept.hy"]);
    let kept = &outcome["base_rules"]["declared"]["shapes"][1];
    assert_eq!(kept["site"], "app/core/kept.hy::Kept");
    for field in ["tag", "owner"] {
        assert!(!kept["approved"].as_array().unwrap().contains(&json!(field)), "{field}: {kept}");
    }
    let dir = repo(UNDECLARED, &keys(&BASE_KEYS), Some(WATCHED));
    let mut outcome = measure(dir.path(), true, &["app/core/kept.hy"]);
    assert!(outcome["base_rules"]["undeclared"].is_string(), "{outcome}");
    let without = measure(dir.path(), false, &["app/core/kept.hy"]);
    outcome.as_object_mut().unwrap().remove("base_rules");
    assert_eq!(outcome, without);
}

#[test]
fn more_types_over_the_changed_dirs_or_a_larger_watched_file_is_over_the_limit() {
    // 1,400 types in each of two dirs: each dir alone is under the bound (2,600), the two together are over it.
    let mut many: Vec<String> = (0..1_400).map(|n| format!("app/core/kept.hy::T{n}")).collect();
    many.extend((0..1_400).map(|n| format!("app/other/other.hy::U{n}")));
    let dir = repo(DECLARATION, &many, Some(WATCHED));
    let alone = measure(dir.path(), true, &["app/core/kept.hy"]);
    assert!(alone["base_rules"]["declared"].is_object(), "one dir is under the bound");
    let outcome = measure(dir.path(), true, &["app/core/kept.hy", "app/other/other.hy"]);
    let reason = outcome["base_rules"]["over-limit"].as_str().unwrap_or_else(|| panic!("{}", outcome["base_rules"]));
    assert!(reason.contains("2800 types"), "{reason}");
    assert!(outcome["base_rules"].get("declared").is_none());
    // A watched file larger than 65,536 bytes.
    let large = format!("{}# {}\n", WATCHED, "x".repeat(65_536));
    let dir = repo(DECLARATION, &keys(&BASE_KEYS), Some(&large));
    let outcome = measure(dir.path(), true, &["app/core/kept.hy"]);
    let reason = outcome["base_rules"]["over-limit"].as_str().unwrap_or_else(|| panic!("{}", outcome["base_rules"]));
    assert!(reason.contains("the watched file is"), "{reason}");
}

#[test]
fn without_the_flag_the_outcome_has_no_base_rules() {
    let dir = repo(DECLARATION, &keys(&BASE_KEYS), Some(WATCHED));
    let outcome = measure(dir.path(), false, &["app/core/kept.hy"]);
    assert!(outcome.get("base_rules").is_none(), "{outcome}");
}
