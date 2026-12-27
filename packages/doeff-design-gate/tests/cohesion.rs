//! `doeff-design-gate cohesion` on the corpus of tests/fixtures/cohesion (shapes of the modules the EntityCohesionIR was designed against):
//!   * argparse Before: two branches on the untransformed `args` and a `dry_run` mode parameter; argparse After (`parse_cli(ns) -> DryRun | Deploy` and a
//!     `match` over the variants): no finding at all — every k is 1 and every spec is one clause;
//!   * a single-use helper is folded: its effect and its returned part read different keys of the dict, so the caller's k_fn is 2;
//!   * cleanup_share.hy: 4 definitions, one island; dispatch_rules.hy: unrelated rule groups, k_mod = 5;
//!   * standing_stage.hy: every function takes the wide `StandingState` (a Bag Hub), so k_mod = 1, and k_mod* = 4 once it is unpacked;
//!   * split.rs: one all-field method glues the type (LCOM4 1, k_type* 3), and a function with two unrelated outputs has k_fn = 2;
//!   * `--base` names the entities a change touched and only the findings the base did not have;
//!   * the whole corpus is measured in under a second.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Instant;

use serde_json::Value;

const CORPUS: &[&str] = &[
    "argparse_before.py",
    "argparse_after.py",
    "folded_helper.py",
    "cleanup_share.hy",
    "dispatch_rules.hy",
    "standing_stage.hy",
    "split.rs",
];

fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/cohesion")
}

fn measure(root: &Path, args: &[&str]) -> Value {
    let output = Command::new(env!("CARGO_BIN_EXE_doeff-design-gate")).arg("cohesion").args(args).current_dir(root).output().unwrap();
    assert_eq!(output.status.code(), Some(0), "stderr: {}", String::from_utf8_lossy(&output.stderr));
    serde_json::from_slice(&output.stdout).unwrap()
}

fn corpus() -> Value {
    let mut args = vec!["--files"];
    args.extend(CORPUS);
    measure(&fixtures(), &args)
}

fn module<'a>(outcome: &'a Value, path: &str) -> &'a Value {
    let entry = outcome["modules"].as_array().unwrap().iter().find(|m| m["path"] == path).unwrap();
    assert!(entry["error"].is_null(), "{}: {}", path, entry["error"]);
    &entry["measures"]
}

fn function<'a>(m: &'a Value, name: &str) -> &'a Value {
    m["functions"].as_array().unwrap().iter().find(|f| f["name"] == name).unwrap_or_else(|| panic!("no function {} in {}", name, m["functions"]))
}

fn count(m: &Value, key: &str) -> u64 {
    m["counts"][key].as_u64().unwrap()
}

#[test]
fn argparse_before_branches_on_the_carrier_and_after_has_no_finding() {
    let outcome = corpus();
    let before = module(&outcome, "argparse_before.py");
    let branches: Vec<&str> = function(before, "main")["carrier_branches"].as_array().unwrap().iter().map(|b| b["read"].as_str().unwrap()).collect();
    assert_eq!(branches, vec!["args.dry_run", "args.notify"]);
    assert_eq!(function(before, "deploy")["mode_params"][0]["name"], "dry_run");
    assert_eq!((count(before, "carrier_branches"), count(before, "mode_params")), (2, 1));

    let after = module(&outcome, "argparse_after.py");
    assert_eq!(function(after, "parse_cli")["boundary"], true);
    for f in after["functions"].as_array().unwrap() {
        assert_eq!(f["k_fn"], 1, "{}", f);
    }
    assert_eq!(after["module"]["k_mod"], 1);
    assert_eq!(after["module"]["k_mod_star"], 1);
    let zero = serde_json::json!({"split_functions": 0, "carrier_branches": 0, "mode_params": 0, "split_types": 0, "module_islands": 0,
        "missing_specs": 0, "compound_specs": 0, "vague_specs": 0});
    assert_eq!(after["counts"], zero, "{}", after);
}

#[test]
fn a_single_use_helper_is_folded_into_its_caller() {
    let outcome = corpus();
    let m = module(&outcome, "folded_helper.py");
    let record = function(m, "record");
    assert_eq!(record["folded_helpers"], serde_json::json!(["_priced"]));
    assert_eq!(record["k_fn"], 2, "{}", record);
    assert_eq!(function(m, "_priced")["folded_into"], "record");
    assert_eq!(count(m, "split_functions"), 1);
}

#[test]
fn module_islands_are_counted_and_a_bag_hub_is_unpacked() {
    let outcome = corpus();
    let share = module(&outcome, "cleanup_share.hy");
    assert_eq!((share["module"]["definitions"].as_u64(), share["module"]["k_mod"].as_u64()), (Some(4), Some(1)));
    assert_eq!(count(share, "missing_specs"), 0);

    let rules = module(&outcome, "dispatch_rules.hy");
    assert_eq!(rules["module"]["k_mod"], 5, "{}", rules["module"]);
    assert_eq!(count(rules, "module_islands"), 4);

    let stage = module(&outcome, "standing_stage.hy");
    assert_eq!(stage["module"]["k_mod"], 1);
    assert_eq!(stage["module"]["hubs"][0]["name"], "StandingState");
    assert_eq!(stage["module"]["k_mod_star"], 4, "{}", stage["module"]);
    assert_eq!(stage["types"][0]["lcom4"], 4);
}

#[test]
fn an_all_field_method_does_not_glue_a_type_and_two_unrelated_outputs_split_a_function() {
    let outcome = corpus();
    let m = module(&outcome, "split.rs");
    let lending = &m["types"][0];
    assert_eq!((lending["lcom4"].as_u64(), lending["k_type_star"].as_u64()), (Some(1), Some(3)), "{}", lending);
    assert_eq!(lending["hub_methods"], serde_json::json!(["copied"]));
    assert_eq!(lending["star_groups"].as_array().map(Vec::len), Some(3), "{}", lending);
    assert_eq!(lending["tcc"], 0.5);
    assert_eq!(function(m, "report")["k_fn"], 2);
    assert_eq!(function(m, "Lending.bump")["k_fn"], 1);
}

#[test]
fn the_corpus_is_measured_in_under_a_second() {
    let started = Instant::now();
    corpus();
    assert!(started.elapsed().as_secs_f64() < 1.0, "{:?}", started.elapsed());
}

fn git(dir: &Path, args: &[&str]) {
    let output = Command::new("git").args(args).current_dir(dir).output().unwrap();
    assert!(output.status.success(), "git {:?}: {}", args, String::from_utf8_lossy(&output.stderr));
}

#[test]
fn a_change_names_what_it_touched_and_only_the_findings_it_added() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    git(root, &["init", "-q", "-b", "main"]);
    git(root, &["config", "user.email", "t@example.com"]);
    git(root, &["config", "user.name", "t"]);
    let base = std::fs::read_to_string(fixtures().join("argparse_after.py")).unwrap();
    std::fs::write(root.join("cli.py"), &base).unwrap();
    git(root, &["add", "-A"]);
    git(root, &["commit", "-q", "-m", "base"]);
    // The local patch: a flag read straight from the Namespace inside the variant handler.
    let patched = base.replace("def push(mode: Deploy) -> str:\n    \"\"\"Pushes the target of a deployment to its region.\"\"\"\n",
        "def push(mode: Deploy, ns: argparse.Namespace) -> str:\n    \"\"\"Pushes the target of a deployment to its region.\"\"\"\n    if ns.force:\n        print(mode.target)\n");
    assert_ne!(patched, base);
    std::fs::write(root.join("cli.py"), patched).unwrap();
    let outcome = measure(root, &["--base", "main", "--paths", "cli.py"]);
    let entry = &outcome["modules"][0];
    let touched: Vec<&str> = entry["touched"].as_array().unwrap().iter().map(|t| t.as_str().unwrap()).collect();
    assert_eq!(touched, vec!["function:push", "module:cli.py"]);
    let kinds: Vec<&str> = entry["new_findings"].as_array().unwrap().iter().map(|f| f["kind"].as_str().unwrap()).collect();
    assert_eq!(kinds, vec!["carrier-branch"], "{}", entry["new_findings"]);
    assert_eq!(entry["before"]["counts"]["carrier_branches"], 0);
}

/// The kinds of the `new_findings` of one path changed from `base` (None = the base has no such file) to `after`.
fn new_kinds(rel: &str, base: Option<&str>, after: &str) -> Vec<String> {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    git(root, &["init", "-q", "-b", "main"]);
    git(root, &["config", "user.email", "t@example.com"]);
    git(root, &["config", "user.name", "t"]);
    std::fs::write(root.join("keep.txt"), "").unwrap();
    if let Some(base) = base {
        std::fs::write(root.join(rel), base).unwrap();
    }
    git(root, &["add", "-A"]);
    git(root, &["commit", "-q", "-m", "base"]);
    std::fs::write(root.join(rel), after).unwrap();
    let outcome = measure(root, &["--base", "main", "--paths", rel]);
    let entry = &outcome["modules"][0];
    assert!(entry["error"].is_null(), "{}", entry["error"]);
    entry["new_findings"].as_array().unwrap().iter().map(|f| f["kind"].as_str().unwrap().to_string()).collect()
}

/// A Python module with the type `State` and, for the field `f<i>` of it, `counts[i]` functions that read that field alone.
fn readers(counts: &[usize]) -> String {
    let fields: String = (0..counts.len()).map(|i| format!("    f{i}: int\n")).collect();
    let read = |i: usize, n: usize| format!("\n\ndef read_{i}_{n}(state: State) -> int:\n    \"\"\"Reads one field.\"\"\"\n    return state.f{i}\n");
    let functions: String = counts.iter().enumerate().flat_map(|(i, &count)| (0..count).map(move |n| read(i, n))).collect();
    format!("\"\"\"The state and its readers.\"\"\"\n\n\nclass State:\n    \"\"\"The state.\"\"\"\n{fields}{functions}")
}

/// `count` Python functions that call each other in a row and read nothing else.
fn chain(count: usize) -> String {
    (0..count).map(|n| format!("\n\ndef step_{n}() -> int:\n    \"\"\"Takes the next step.\"\"\"\n    return {}\n", if n == 0 { "0".to_string() } else { format!("step_{}()", n - 1) })).collect()
}

/// `count` Python functions that call each other in a row and take the `State` of `readers` without reading a field of it.
fn taking_state(count: usize) -> String {
    chain(count).replace("() -> int:", "(state: State) -> int:").replace("()\n", "(state)\n")
}

fn fixture(name: &str) -> String {
    std::fs::read_to_string(fixtures().join(name)).unwrap()
}

#[test]
fn a_lowered_or_kept_count_is_not_new_and_a_raised_or_new_one_is() {
    // k_mod*: dispatch_rules.hy has 5 islands; dropping the lone `load-text` leaves 4.
    let rules = fixture("dispatch_rules.hy");
    let fewer = rules.replace("\n(defk load-text [path]\n  \"Reads the text of a path.\"\n  (.read (open path)))\n", "\n");
    assert_ne!(fewer, rules);
    assert!(!new_kinds("rules.hy", Some(&rules), &fewer).contains(&"module-islands".to_string()), "a lowered k_mod* is new");
    assert!(new_kinds("rules.hy", Some(&fewer), &rules).contains(&"module-islands".to_string()), "a raised k_mod* is not new");
    let kept = rules.replace("\"Reads the text of a path.\"", "\"Reads the whole text of a path.\"");
    assert!(!new_kinds("rules.hy", Some(&rules), &kept).contains(&"module-islands".to_string()), "a kept k_mod* is new");
    assert!(new_kinds("rules.hy", None, &rules).contains(&"module-islands".to_string()), "the islands of a new module are not new");

    // A change that only removes definitions raises no count: 39 removed functions leave `State` a hub (7 readers of 8 others, before of 47), and the 7
    // islands it hid were there. A type that joins nothing, added by the same change, is still one island more.
    let hidden = readers(&[1, 1, 1, 1, 1, 1, 1]);
    let (wide, narrow) = (format!("{hidden}{}", chain(40)), format!("{hidden}{}", chain(1)));
    let islands = |base: &str, after: &str| new_kinds("state.py", Some(base), after).contains(&"module-islands".to_string());
    assert!(!islands(&wide, &narrow), "the islands behind a type that became a hub are new");
    assert!(islands(&wide, &format!("{narrow}\n\nclass Alone:\n    \"\"\"A type of its own.\"\"\"\n    x: int\n")), "a type that joins nothing is not new");
    // The same one level down: `State` is a hub on both sides, and with 21 of its 31 readers gone the 7 readers of `f0` are enough to unpack that field.
    let (many, few) = (format!("{}{}", readers(&[7, 3, 1, 0, 0, 0]), taking_state(20)), readers(&[7, 3, 0, 0, 0, 0]));
    assert!(!islands(&many, &few), "the islands behind a field that became a hub field are new");

    // k_fn: split.rs's `report` has 2 unrelated outputs; a third (`log`, read from its own `tag`) makes 3, and one alone makes 1.
    let split = fixture("split.rs");
    let three = split.replace(
        "pub fn report(lending: &Lending, out: &mut Vec<String>, total: u32) -> u32 {\n    out.push(lending.holder().to_string());\n",
        "pub fn report(lending: &Lending, out: &mut Vec<String>, log: &mut Vec<String>, tag: &str, total: u32) -> u32 {\n    out.push(lending.holder().to_string());\n    log.push(tag.to_string());\n",
    );
    let one = split.replace(
        "pub fn report(lending: &Lending, out: &mut Vec<String>, total: u32) -> u32 {\n    out.push(lending.holder().to_string());\n    total + 1\n}",
        "pub fn report(lending: &Lending, out: &mut Vec<String>) {\n    out.push(lending.holder().to_string());\n}",
    );
    assert!(three != split && one != split);
    assert!(!new_kinds("split.rs", Some(&three), &split).contains(&"split-function".to_string()), "k_fn 3 -> 2 is new");
    assert!(new_kinds("split.rs", Some(&split), &three).contains(&"split-function".to_string()), "k_fn 2 -> 3 is not new");
    assert!(new_kinds("split.rs", Some(&one), &split).contains(&"split-function".to_string()), "k_fn 1 -> 2 is not new");

    // k_type*: `Lending` has 3 islands; a `since` field read alone by its own method adds a fourth (the struct's text changes, so the type is touched).
    let since = split
        .replace("    paused: bool,\n}", "    paused: bool,\n    since: u32,\n}")
        .replace(
            "    /// Copies every field of the lending.\n",
            "    /// Reads the day the lending started.\n    fn started(&self) -> u32 {\n        self.since\n    }\n\n    /// Copies every field of the lending.\n",
        )
        .replace("paused: self.paused }", "paused: self.paused, since: self.since }");
    assert_eq!(since.matches("since").count(), 4, "{}", since);
    assert!(!new_kinds("split.rs", Some(&since), &split).contains(&"split-type".to_string()), "k_type* 4 -> 3 is new");
    assert!(new_kinds("split.rs", Some(&split), &since).contains(&"split-type".to_string()), "k_type* 3 -> 4 is not new");
}

/// The docstring of a Hy `defclass` follows its bases `[…]`: a class with bases and a docstring has a spec, the same class without the
/// docstring does not (the type reader once took the bases for the first form and reported the spec as missing).
#[test]
fn a_defclass_docstring_after_its_bases_is_its_spec() {
    let with_doc = "(defclass TaskCut [Exception]\n  \"Stops the steps after the body at the cut.\")\n";
    let without_doc = "(defclass TaskCut [Exception]\n  (setv reason None))\n";
    let type_spec_missing = |after: &str| new_entity_kinds("cut.hy", after).contains(&("type:TaskCut".to_string(), "missing-spec".to_string()));
    assert!(!type_spec_missing(with_doc), "a docstring after the bases is the spec: {:?}", new_entity_kinds("cut.hy", with_doc));
    assert!(type_spec_missing(without_doc), "no docstring is still a missing spec: {:?}", new_entity_kinds("cut.hy", without_doc));
}

/// The (entity, kind) pairs of the `new_findings` of a new file `rel` with the text `after`.
fn new_entity_kinds(rel: &str, after: &str) -> Vec<(String, String)> {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    git(root, &["init", "-q", "-b", "main"]);
    git(root, &["config", "user.email", "t@example.com"]);
    git(root, &["config", "user.name", "t"]);
    std::fs::write(root.join("keep.txt"), "").unwrap();
    git(root, &["add", "-A"]);
    git(root, &["commit", "-q", "-m", "base"]);
    std::fs::write(root.join(rel), after).unwrap();
    let outcome = measure(root, &["--base", "main", "--paths", rel]);
    let entry = &outcome["modules"][0];
    assert!(entry["error"].is_null(), "{}", entry["error"]);
    let field = |f: &Value, key: &str| f[key].as_str().unwrap().to_string();
    entry["new_findings"].as_array().unwrap().iter().map(|f| (field(f, "entity"), field(f, "kind"))).collect()
}
