//! `--undeclared` on a git repo whose base (branch main) declares no `:design-evidence` (a pyproject.toml without it, or no pyproject.toml at all); each test changes
//! the work tree and runs `doeff-design-gate --base main --undeclared [--format json] --paths <changed>`.
//!   * Without the flag such a base cannot be judged (2), as before.
//!   * With it, DOEFF212 to 214 are not applicable and the JSON says `declaration: absent`; a new type without evidence passes (exit 0) with its facts.
//!   * DOEFF215 and DOEFF216 refuse a seventh field its module does not use, and DOEFF217 refuses an LCOM4 rise (exit 1).
//!   * On a declared base the flag changes nothing but `declaration: present`: the same verdict and hits, and without the flag the JSON has no `declaration`.
//!   * Fallbacks: with the flag a pyproject.toml or a declaration that cannot be parsed, a source that cannot be parsed, a path that cannot be read, a base that is
//!     not a commit, and no git still cannot be judged (2); a removed module and a path outside .hy and .rs are judged with no fact.
//!   * 265 changed paths (and 120 removed) take under a second with one git process (`cat-file --batch`), each object asked once, no ledger and no removed base read.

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

/// Removes only JSON object lines whose sole key is `otel_span` (emitted with a fresh trace id and timestamps per call), leaving every other stderr byte intact.
fn without_otel_span(stderr: &str) -> String {
    stderr
        .split_inclusive('\n')
        .filter(|line| {
            let trimmed = line.trim_end_matches(['\r', '\n']);
            !serde_json::from_str::<Value>(trimmed)
                .ok()
                .and_then(|value| value.as_object().map(|map| map.len() == 1 && map.contains_key("otel_span")))
                .unwrap_or(false)
        })
        .collect()
}

#[test]
fn without_otel_span_keeps_every_other_stderr_line() {
    let span = "{\"otel_span\":{\"trace_id\":\"abc\",\"span_id\":\"def\"}}\n";
    let other_json = "{\"other\":1,\"otel_span\":2}\n";
    let warning = "warning: otel_span text in a plain line\n";
    let stderr = format!("{}{}{}", warning, span, other_json);
    assert_eq!(without_otel_span(&stderr), format!("{}{}", warning, other_json));
    assert_ne!(without_otel_span(&format!("diff\n{}", span)), without_otel_span(span));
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
    assert_eq!(
        (text_plain.0, text_plain.1, without_otel_span(&text_plain.2)),
        (text_flagged.0, text_flagged.1, without_otel_span(&text_flagged.2)),
        "the text outcome of a declared base does not change"
    );
}

fn gate_env(root: &Path, flags: &[&str], env: &[(&str, &Path)], paths: &[&str]) -> (i32, String) {
    let mut command = Command::new(env!("CARGO_BIN_EXE_doeff-design-gate"));
    command.args(["--base", "main"]).args(flags).arg("--paths").args(paths).current_dir(root);
    for (name, value) in env {
        command.env(name, value);
    }
    let output = command.output().unwrap();
    (output.status.code().unwrap_or(-1), format!("{}{}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr)))
}

/// A `git` first on PATH that logs each process it starts (its first argument) to `<dir>/started` and what `cat-file --batch` is asked to `<dir>/asked`.
fn counting_git(dir: &Path) -> std::path::PathBuf {
    let real = Command::new("sh").args(["-c", "command -v git"]).output().unwrap();
    let real = String::from_utf8_lossy(&real.stdout).trim().to_string();
    let bin = dir.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let script = format!(
        "#!/bin/sh\necho \"$1\" >> '{log}/started'\nif [ \"$1\" = cat-file ]; then tee -a '{log}/asked' | '{real}' \"$@\"; else exec '{real}' \"$@\"; fi\n",
        log = dir.display(),
        real = real
    );
    std::fs::write(bin.join("git"), script).unwrap();
    Command::new("chmod").args(["755"]).arg(bin.join("git")).status().unwrap();
    bin
}

fn timings_of(out: &str) -> Value {
    let line = out.lines().find(|l| l.starts_with("{\"stages_ms\"")).unwrap_or_else(|| panic!("no timings line: {}", out));
    serde_json::from_str(line).unwrap()
}

/// An undeclared base of 265 modules (and 120 more the change removes) whose 265 modules the change touches, committed on the work branch.
fn many_paths() -> (tempfile::TempDir, Vec<String>, Vec<String>) {
    let files: Vec<(String, String)> =
        (0..265).map(|i| (format!("app/m{}/kept_{}.hy", i % 13, i), format!("(defrecord Kept{}\n  (#^ str card))\n", i))).collect();
    let gone: Vec<(String, String)> =
        (0..120).map(|i| (format!("app/gone/m{}/gone_{}.hy", i % 7, i), format!("(defrecord Gone{}\n  (#^ str card))\n", i))).collect();
    let mut refs: Vec<(&str, &str)> = vec![("pyproject.toml", "[tool.doeff-linter]\nenable = [\"DOEFF212\"]\n")];
    refs.extend(files.iter().chain(gone.iter()).map(|(r, t)| (r.as_str(), t.as_str())));
    let dir = repo(&refs);
    let root = dir.path();
    for (rel, text) in &files {
        write(root, rel, &format!(";; touched\n{}", text));
    }
    for (rel, _) in &gone {
        std::fs::remove_file(root.join(rel)).unwrap();
    }
    git(root, &["add", "-A"]);
    git(root, &["commit", "-q", "-m", "touch and remove"]);
    (dir, files.into_iter().map(|(r, _)| r).collect(), gone.into_iter().map(|(r, _)| r).collect())
}

#[test]
fn one_change_and_265_paths_are_judged_in_under_a_second_with_timings() {
    let (dir, touched, _) = many_paths();
    let root = dir.path();
    let one = [touched[0].as_str()];
    let all: Vec<&str> = touched.iter().map(String::as_str).collect();
    for (name, paths) in [("one change", &one[..]), ("265 paths", &all[..])] {
        let (code, out) = gate_env(root, &["--undeclared", "--head", "HEAD", "--timings"], &[], paths);
        assert_eq!(code, 0, "{}", out);
        let timings = timings_of(&out);
        let total = timings["total_ms"].as_f64().unwrap_or_else(|| panic!("no total_ms: {}", timings));
        eprintln!("doeff-design-gate --undeclared --timings, {} ({} paths): {}", name, paths.len(), timings);
        assert!(total <= 1000.0, "{} took {} ms", name, total);
    }
}

#[test]
fn one_judgment_starts_one_git_reads_each_object_once_and_reads_no_ledger_and_no_removed_base() {
    let (dir, touched, gone) = many_paths();
    let root = dir.path();
    let paths: Vec<&str> = touched.iter().chain(gone.iter()).map(String::as_str).collect();
    let logs = tempfile::TempDir::new().unwrap();
    let bin = counting_git(logs.path());
    let path = format!("{}:{}", bin.display(), std::env::var("PATH").unwrap());
    let (code, out) = gate_env(root, &["--undeclared", "--head", "HEAD", "--timings"], &[("PATH", Path::new(&path))], &paths);
    assert_eq!(code, 0, "{}", out);
    let started = std::fs::read_to_string(logs.path().join("started")).unwrap();
    let asked = std::fs::read_to_string(logs.path().join("asked")).unwrap();
    let names: Vec<&str> = asked.lines().collect();
    let distinct: std::collections::BTreeSet<&str> = names.iter().copied().collect();
    let timings = timings_of(&out);
    eprintln!(
        "doeff-design-gate --undeclared over {} paths ({} removed): git processes {:?}, {} objects asked ({} distinct), reads {}",
        paths.len(),
        gone.len(),
        started.lines().collect::<Vec<_>>(),
        names.len(),
        distinct.len(),
        timings["reads"]
    );
    assert_eq!(started.lines().collect::<Vec<_>>(), ["cat-file"], "more than the one cat-file was started");
    assert_eq!(names.len(), distinct.len(), "an object was asked twice");
    let main = Command::new("git").args(["rev-parse", "main"]).current_dir(root).output().unwrap();
    let at_base = format!("{}:", String::from_utf8_lossy(&main.stdout).trim());
    assert!(names.iter().any(|n| n.starts_with(&at_base)), "the base is asked by its commit id: {}", asked);
    // The removed paths are asked of the tree after the change (to find them absent), never of the base.
    assert!(!names.iter().any(|n| n.starts_with(&at_base) && n.contains("app/gone/")), "the base of a removed module was read: {}", asked);
    assert!(!names.iter().any(|n| n.ends_with(".toml") && !n.ends_with("pyproject.toml")), "a ledger or approvals file was read: {}", asked);
    assert_eq!(timings["reads"]["removed_modules_skipped"], 120, "{}", timings);
}

#[test]
fn with_the_flag_what_cannot_be_read_still_cannot_be_judged() {
    let broken_pyproject = repo(&[("pyproject.toml", "[tool.doeff-linter\n"), ("app/core/kept.hy", KEPT)]);
    let (code, out) = gate_env(broken_pyproject.path(), &["--undeclared"], &[], &["app/core/kept.hy"]);
    assert_eq!(code, 2, "a pyproject.toml that cannot be parsed: {}", out);

    let stray = "(defarchitecture-lists :words [])\n(setv x {:design-evidence {:files []}})\n";
    let broken_declaration = undeclared(&[("architecture.hy", stray)]);
    for flags in [&[][..], &["--undeclared"][..]] {
        let (code, out) = gate_env(broken_declaration.path(), flags, &[], &["app/core/kept.hy"]);
        assert_eq!(code, 2, "{:?}: a declaration spelled outside a defarchitecture is broken, not absent: {}", flags, out);
    }

    let dir = undeclared(&[]);
    let root = dir.path();
    write(root, "app/core/kept.hy", "(defrecord Broken\n  (#^ str card)\n");
    let (code, out) = gate_env(root, &["--undeclared"], &[], &["app/core/kept.hy"]);
    assert_eq!(code, 2, "a source that cannot be parsed: {}", out);
    write(root, "app/core/kept.hy", KEPT);

    std::fs::create_dir_all(root.join("app/core/dir.hy")).unwrap();
    let (code, out) = gate_env(root, &["--undeclared"], &[], &["app/core/dir.hy"]);
    assert_eq!(code, 2, "a changed path that cannot be read: {}", out);

    let (code, out) = gate_env(root, &["--undeclared", "--format", "json"], &[], &["README.md"]);
    let _ = std::fs::remove_dir(root.join("app/core/dir.hy"));
    assert_eq!(code, 0, "a path outside .hy and .rs is judged with no fact: {}", out);
    assert!(out.contains("\"facts\":[]") && out.contains("\"declaration\":\"absent\""), "{}", out);

    let empty = tempfile::TempDir::new().unwrap();
    let (code, out) = gate_env(root, &["--undeclared", "--index"], &[("PATH", empty.path())], &["app/core/kept.hy"]);
    assert_eq!(code, 2, "without git: {}", out);
    let output = Command::new(env!("CARGO_BIN_EXE_doeff-design-gate"))
        .args(["--base", "no-such-ref", "--undeclared", "--paths", "app/core/kept.hy"])
        .current_dir(root)
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2), "a base that is not a commit: {}", String::from_utf8_lossy(&output.stderr));
}

#[test]
fn a_removed_module_is_skipped_without_reading_its_base() {
    let dir = undeclared(&[("app/core/lending.hy", LENDING)]);
    let root = dir.path();
    std::fs::remove_file(root.join("app/core/lending.hy")).unwrap();
    let (code, out) = gate_env(root, &["--undeclared", "--timings"], &[], &["app/core/lending.hy"]);
    assert_eq!(code, 0, "{}", out);
    assert_eq!(timings_of(&out)["reads"]["removed_modules_skipped"], 1, "{}", out);
}
