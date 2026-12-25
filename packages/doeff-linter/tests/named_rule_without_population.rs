//! DOEFF126 named in `enable` while no file would be judged by it is a config error (exit code 2), not 0 findings.
//!
//!   * Failure case 1: a repo named DOEFF126 and declared no `[tool.doeff-linter.definitions]`; a bare defk call in it passed with exit code 0.
//!   * Failure case 2: the declared places are gone (a moved dir), which is the same silence.
//!   * Polarity: a repo that never named the rule is not asked for places, a rule taken out by `disable` neither, and declared places judge as before.

use std::path::Path;
use std::process::{Command, Output};

const BARE: &str = "(defk rows-of [n]\n  {:pre [(: n int)] :post [(: % list)]}\n  [n])\n\n(defn count-rows [n] (len (rows-of n)))\n";
const PLACES: &str = "\n[tool.doeff-linter.definitions]\npaths = [\"app\"]\n";
const GONE: &str = "\n[tool.doeff-linter.definitions]\npaths = [\"moved\"]\n";

fn run(config: &str, args: &[&str]) -> (i32, String) {
    let dir = tempfile::TempDir::new().unwrap();
    std::fs::create_dir_all(dir.path().join("app")).unwrap();
    std::fs::write(dir.path().join("pyproject.toml"), config).unwrap();
    std::fs::write(dir.path().join("app/rows.hy"), BARE).unwrap();
    told(dir.path(), args)
}

fn told(root: &Path, args: &[&str]) -> (i32, String) {
    let output: Output = Command::new(env!("CARGO_BIN_EXE_doeff-linter")).args(["--no-log"]).args(args).current_dir(root).output().unwrap();
    (output.status.code().unwrap_or(-1), format!("{}{}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr)))
}

fn enabling(rules: &str, rest: &str) -> String {
    format!("[tool.doeff-linter]\n{rules}\n{rest}")
}

#[test]
fn a_named_rule_without_declared_places_is_a_config_error() {
    let (code, said) = run(&enabling("enable = [\"DOEFF126\"]", ""), &[]);
    assert_eq!(code, 2, "{said}");
    for part in ["DOEFF126 is named in `enable`", "`[tool.doeff-linter.definitions]` is not declared", "would judge no file"] {
        assert!(said.contains(part), "{part:?} is missing: {said}");
    }
    let (code, said) = run(&enabling("", ""), &["--enable", "DOEFF126"]);
    assert_eq!(code, 2, "named on the command line: {said}");
}

#[test]
fn a_named_rule_whose_declared_places_are_gone_is_a_config_error() {
    let (code, said) = run(&enabling("enable = [\"DOEFF126\"]", GONE), &[]);
    assert_eq!(code, 2, "{said}");
    assert!(said.contains("none of its declared places exists") && said.contains("(moved)"), "{said}");
}

#[test]
fn a_named_rule_with_a_declared_place_judges_as_before() {
    let (code, said) = run(&enabling("enable = [\"DOEFF126\"]", PLACES), &[]);
    assert_eq!(code, 1, "{said}");
    assert!(said.contains("rows-of"), "{said}");
}

#[test]
fn a_repo_that_does_not_name_the_rule_or_disables_it_is_not_asked_for_places() {
    for (rules, args) in [("", vec![]), ("enable = [\"ALL\"]", vec![]), ("enable = [\"DOEFF016\"]", vec![]), ("enable = [\"DOEFF126\"]", vec!["--disable", "DOEFF126"])] {
        let (code, said) = run(&enabling(rules, ""), &args);
        assert_ne!(code, 2, "{rules:?} {args:?}: {said}");
    }
}
