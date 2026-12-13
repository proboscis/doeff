//! `--undeclared` on a git repo whose base (branch main) declares no `:design-evidence` (a pyproject.toml without it, or no pyproject.toml at all); each test changes
//! the work tree and runs `doeff-design-gate --base main --undeclared [--format json] --paths <changed>`.
//!   * Without the flag such a base cannot be judged (2), as before.
//!   * With it, DOEFF212 to 214 are not applicable and the JSON says `declaration: absent`; a new type without evidence passes (exit 0) with its facts.
//!   * DOEFF215 and DOEFF216 refuse a seventh field its module does not use, and DOEFF217 refuses an LCOM4 rise (exit 1).
//!   * On a declared base the flag changes nothing but `declaration: present`: the same verdict and hits, and without the flag the JSON has no `declaration`.

use std::path::Path;
use std::process::Command;

use serde_json::Value;

const KEPT: &str = "(defrecord Kept\n  (#^ str card))\n";
const NOTE: &str = "\n(defrecord Note\n  (#^ str card))\n";

const LENDING: &str = "(defrecord LendingState\n  (#^ tuple returning)\n  (#^ tuple unreturned)\n  (#^ tuple extending)\n  (#^ tuple touching)\n  (#^ int last-seq)\n  (#^ tuple leases))\n\n\
                       (deff next-seq [state]\n  (LendingState :returning state.returning :unreturned state.unreturned :extending state.extending\n\
                       :touching state.touching :last-seq (+ 1 state.last-seq) :leases state.leases))\n";

const RS_BASE: &str = "pub struct Lending { holder: String, count: u32, note: String }\n\nimpl Lending {\n    fn bump(&mut self) { self.count += self.holder.len() as u32; }\n}\n";
const RS_SPLIT: &str = "\nfn note_of(l: &Lending) -> &str { &l.note }\n";

const DECLARATION: &str = r#"
(defarchitecture sample
  :root "app"
  :layers [(layer core :roles [judgment] :imports [core])]
  :design-evidence {:files ["app/**/*.hy" "app/**/*.rs"] :review-pattern r"^rv-[0-9]+$"})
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

/// A repo whose main holds `files` and whose work tree is a branch off main.
fn repo(files: &[(&str, &str)]) -> tempfile::TempDir {
    let dir = tempfile::TempDir::new().unwrap();
    let root = dir.path();
    git(root, &["init", "-q", "-b", "main"]);
    git(root, &["config", "user.email", "t@example.com"]);
    git(root, &["config", "user.name", "t"]);
    for (rel, text) in files {
        write(root, rel, text);
    }
    git(root, &["add", "-A"]);
    git(root, &["commit", "-q", "-m", "base"]);
    git(root, &["checkout", "-q", "-b", "work"]);
    dir
}

/// A base with a pyproject.toml whose doeff-linter settings name no declaration that spells `:design-evidence`.
fn undeclared(more: &[(&str, &str)]) -> tempfile::TempDir {
    let mut files = vec![("pyproject.toml", "[tool.doeff-linter]\nenable = [\"DOEFF212\"]\n"), ("app/core/kept.hy", KEPT)];
    files.extend_from_slice(more);
    repo(&files)
}

fn gate(root: &Path, flags: &[&str], paths: &[&str]) -> (i32, String, String) {
    let output = Command::new(env!("CARGO_BIN_EXE_doeff-design-gate"))
        .args(["--base", "main"])
        .args(flags)
        .arg("--paths")
        .args(paths)
        .current_dir(root)
        .output()
        .unwrap();
    (output.status.code().unwrap_or(-1), String::from_utf8_lossy(&output.stdout).into_owned(), String::from_utf8_lossy(&output.stderr).into_owned())
}

fn json(root: &Path, flags: &[&str], paths: &[&str]) -> (i32, Value) {
    let mut all = vec!["--format", "json"];
    all.extend_from_slice(flags);
    let (code, out, err) = gate(root, &all, paths);
    (code, serde_json::from_str(&out).unwrap_or_else(|e| panic!("{}: {} / {}", e, out, err)))
}

fn rules(outcome: &Value) -> Vec<String> {
    outcome["hits"].as_array().unwrap().iter().map(|h| h["rule"].as_str().unwrap().to_string()).collect()
}

fn not_applicable(outcome: &Value) -> Vec<&str> {
    outcome["not_applicable"].as_array().unwrap().iter().map(|r| r.as_str().unwrap()).collect()
}

#[test]
fn without_the_flag_an_undeclared_base_still_cannot_be_judged() {
    let dir = undeclared(&[]);
    let root = dir.path();
    write(root, "app/core/kept.hy", &format!("{}{}", KEPT, NOTE));
    let (code, _, err) = gate(root, &[], &["app/core/kept.hy"]);
    assert_eq!(code, 2, "{}", err);
    assert!(err.contains("no :design-evidence") || err.contains("no declaration file"), "{}", err);
}

#[test]
fn a_new_type_without_evidence_passes_with_its_facts_and_the_declaration_rules_do_not_apply() {
    let dir = undeclared(&[]);
    let root = dir.path();
    write(root, "app/core/kept.hy", &format!("{}{}", KEPT, NOTE));
    let (code, outcome) = json(root, &["--undeclared"], &["app/core/kept.hy"]);
    assert_eq!(code, 0, "{}", outcome);
    assert_eq!(outcome["verdict"], "pass", "{}", outcome);
    assert_eq!(outcome["declaration"], "absent", "{}", outcome);
    assert_eq!(not_applicable(&outcome), ["DOEFF212", "DOEFF213", "DOEFF214"], "{}", outcome);
    let facts = outcome["facts"].as_array().unwrap();
    assert!(facts.iter().any(|f| f["type_name"] == "Note" && f["width_after"] == 1), "{}", outcome);
    let (code, _, err) = gate(root, &["--undeclared"], &["app/core/kept.hy"]);
    assert_eq!(code, 0, "{}", err);
    assert!(err.contains("DOEFF212, DOEFF213, DOEFF214 not applicable"), "{}", err);
}

#[test]
fn a_base_without_a_pyproject_is_undeclared_too() {
    let dir = repo(&[("app/core/kept.hy", KEPT)]);
    let root = dir.path();
    write(root, "app/core/kept.hy", &format!("{}{}", KEPT, NOTE));
    let (code, _, err) = gate(root, &[], &["app/core/kept.hy"]);
    assert_eq!(code, 2, "{}", err);
    let (code, outcome) = json(root, &["--undeclared"], &["app/core/kept.hy"]);
    assert_eq!(code, 0, "{}", outcome);
    assert_eq!(outcome["declaration"], "absent", "{}", outcome);
}

#[test]
fn doeff215_and_doeff216_refuse_a_seventh_field_its_module_does_not_use() {
    let dir = undeclared(&[("app/core/lending.hy", LENDING)]);
    let root = dir.path();
    let grown = LENDING.replace("(#^ tuple leases))", "(#^ tuple leases)\n  (setv #^ frozenset paused-credentials (frozenset)))");
    write(root, "app/core/lending.hy", &grown);
    let (code, outcome) = json(root, &["--undeclared"], &["app/core/lending.hy"]);
    assert_eq!(code, 1, "{}", outcome);
    let found = rules(&outcome);
    assert!(found.contains(&"DOEFF215".to_string()) && found.contains(&"DOEFF216".to_string()), "{}", outcome);
    assert!(!found.iter().any(|r| r == "DOEFF212" || r == "DOEFF213" || r == "DOEFF214"), "{}", outcome);
    assert_eq!(outcome["declaration"], "absent", "{}", outcome);
}

#[test]
fn doeff217_refuses_an_lcom4_rise() {
    let dir = undeclared(&[("app/core/lending.rs", RS_BASE)]);
    let root = dir.path();
    write(root, "app/core/lending.rs", &format!("{}{}", RS_BASE, RS_SPLIT));
    let (code, outcome) = json(root, &["--undeclared"], &["app/core/lending.rs"]);
    assert_eq!(code, 1, "{}", outcome);
    assert_eq!(rules(&outcome), ["DOEFF217"], "{}", outcome);
    let lending = outcome["facts"].as_array().unwrap().iter().find(|f| f["type_name"] == "Lending").cloned().unwrap();
    assert_eq!((lending["lcom4_before"].as_u64(), lending["lcom4_after"].as_u64()), (Some(1), Some(2)), "{}", outcome);
    let (code, outcome) = json(root, &["--undeclared", "--disable", "DOEFF217"], &["app/core/lending.rs"]);
    assert_eq!(code, 0, "{}", outcome);
}

#[test]
fn on_a_declared_base_the_flag_adds_only_declaration_present() {
    let dir = repo(&[("pyproject.toml", "[tool.doeff-linter]\nenable = [\"DOEFF212\"]\n"), ("architecture.hy", DECLARATION), ("app/core/kept.hy", KEPT)]);
    let root = dir.path();
    write(root, "app/core/kept.hy", &format!("{}{}", KEPT, NOTE));
    let (code, plain) = json(root, &[], &["app/core/kept.hy"]);
    assert_eq!(code, 1, "a new type without evidence is refused on a declared base: {}", plain);
    assert!(plain.get("declaration").is_none() && plain.get("not_applicable").is_none(), "without the flag the outcome is as before: {}", plain);
    let (flagged_code, flagged) = json(root, &["--undeclared"], &["app/core/kept.hy"]);
    assert_eq!(flagged_code, code, "{}", flagged);
    assert_eq!(flagged["declaration"], "present", "{}", flagged);
    assert!(not_applicable(&flagged).is_empty(), "{}", flagged);
    assert_eq!((&flagged["verdict"], &flagged["hits"], &flagged["facts"]), (&plain["verdict"], &plain["hits"], &plain["facts"]));
    assert!(rules(&flagged).contains(&"DOEFF212".to_string()), "{}", flagged);
    let (text_plain, text_flagged) = (gate(root, &[], &["app/core/kept.hy"]), gate(root, &["--undeclared"], &["app/core/kept.hy"]));
    assert_eq!(text_plain, text_flagged, "the text outcome of a declared base does not change");
}
