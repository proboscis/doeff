//! `cohesion --base` on a Hy or Python module whose bodies moved into a module of another language (a PyO3 bridge): the defs that only call an attribute of that
//! module with their own parameters, and the values that only name such an attribute, stand alone once the calls between them moved, and each is one more
//! island. The outcome keeps them in `after` and `island_shift` as facts, but they are not a `module-islands` finding. A forward to a module of the repo, and a def
//! with an expression of its own, are still counted (src/cohesion/foreign_forwarders.rs).

use std::path::Path;
use std::process::Command;

use serde_json::Value;

fn git(dir: &Path, args: &[&str]) {
    let output = Command::new("git").args(args).current_dir(dir).output().unwrap();
    assert!(output.status.success(), "git {:?}: {}", args, String::from_utf8_lossy(&output.stderr));
}

fn write(root: &Path, rel: &str, text: &str) {
    let path = root.join(rel);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

/// Two bodies of two defs each that read each other: two islands.
const HY_BASE: &str = r#"(require doeff-hy.macros [defk])
(defk room-plan [held limit]
  {:pre [(: limit int)]}
  "the plan"
  (if (> (cli-room-ahead held limit) 0) 1 0))
(defk cli-room-ahead [held limit]
  "the room ahead"
  (- limit held))
(defk stop-order [held]
  "the order"
  (if (> (warm-key held) 0) 1 0))
(defk warm-key [held]
  "the key"
  (len held))
"#;

/// The same four names with their bodies in `bridge`: each only forwards.
fn hy_forwarding(import: &str) -> String {
    format!(
        r#"(require doeff-hy.macros [defk])
{import}
(defk room-plan [held limit]
  {{:pre [(: limit int)]}}
  "the plan"
  (bridge.room-plan held limit))
(defk cli-room-ahead [held limit]
  "the room ahead"
  (bridge.cli-room-ahead held limit))
(defk stop-order [held]
  "the order"
  (bridge.stop-order held))
(defk warm-key [held]
  "the key"
  (bridge.warm-key held))
"#
    )
}

const PY_BASE: &str = r#"
def room_plan(held, limit):
    return 1 if cli_room_ahead(held, limit) > 0 else 0

def cli_room_ahead(held, limit):
    return limit - held

def stop_order(held):
    return 1 if warm_key(held) > 0 else 0

def warm_key(held):
    return len(held)
"#;

fn py_forwarding(import: &str) -> String {
    format!(
        r#"{import}

def room_plan(held, limit):
    """The plan."""
    return bridge.room_plan(held, limit)

def cli_room_ahead(held, limit):
    return bridge.cli_room_ahead(held, limit)

def stop_order(held):
    return bridge.stop_order(held)

def warm_key(held):
    return bridge.warm_key(held)
"#
    )
}

/// The entry of `rel` changed from `base` to `after` in a repo that holds `others` besides.
fn changed(rel: &str, base: &str, after: &str, others: &[(&str, &str)]) -> Value {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    git(root, &["init", "-q", "-b", "main"]);
    git(root, &["config", "user.email", "t@example.com"]);
    git(root, &["config", "user.name", "t"]);
    write(root, "pyproject.toml", "[tool.doeff-linter]\n");
    write(root, rel, base);
    for (path, text) in others {
        write(root, path, text);
    }
    git(root, &["add", "-A"]);
    git(root, &["commit", "-q", "-m", "base"]);
    write(root, rel, after);
    let output = Command::new(env!("CARGO_BIN_EXE_doeff-design-gate")).args(["cohesion", "--repo"]).arg(root).args(["--base", "main", "--paths", rel]).output().unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    let outcome: Value = serde_json::from_slice(&output.stdout).unwrap();
    let entry = outcome["modules"][0].clone();
    assert!(entry["error"].is_null(), "{}", entry["error"]);
    entry
}

fn islands_found(entry: &Value) -> bool {
    entry["new_findings"].as_array().unwrap().iter().any(|f| f["kind"] == "module-islands")
}

fn k_mod_star(entry: &Value) -> (u64, u64) {
    (entry["before"]["k_mod_star"].as_u64().unwrap(), entry["after"]["module"]["k_mod_star"].as_u64().unwrap())
}

fn added_islands(entry: &Value) -> Vec<Vec<String>> {
    let mut added: Vec<Vec<String>> = entry["island_shift"]["added"]
        .as_array()
        .unwrap()
        .iter()
        .map(|island| island.as_array().unwrap().iter().map(|n| n.as_str().unwrap().to_string()).collect())
        .collect();
    added.sort();
    added
}

const HY_PATH: &str = "ctl/core/room_rules.hy";
const BRIDGE_IMPORT: &str = "(import agora_derived_rebuild :as bridge)";

#[test]
fn hy_defs_that_only_forward_to_a_foreign_module_stay_facts_and_are_no_islands_finding() {
    let entry = changed(HY_PATH, HY_BASE, &hy_forwarding(BRIDGE_IMPORT), &[]);
    let (before, after) = k_mod_star(&entry);
    assert_eq!((before, after), (2, 4), "the four stand-alone defs are all in the outcome: {}", entry["after"]["module"]);
    assert_eq!(
        added_islands(&entry),
        vec![vec!["cli_room_ahead"], vec!["room_plan"], vec!["stop_order"], vec!["warm_key"]],
        "island_shift names each of them: {}",
        entry["island_shift"]
    );
    assert!(!islands_found(&entry), "a forward to a foreign module is no new responsibility: {}", entry["new_findings"]);
}

#[test]
fn a_plain_import_and_a_from_import_of_a_foreign_module_forward_the_same() {
    let from = changed(HY_PATH, HY_BASE, &hy_forwarding("(import agora_derived [rebuild :as bridge])"), &[]);
    assert!(k_mod_star(&from).1 > k_mod_star(&from).0 && !islands_found(&from), "{}", from["new_findings"]);
}

#[test]
fn a_value_that_names_an_attribute_of_a_foreign_module_does_not_join_the_defs_that_read_it_into_an_island() {
    let after = hy_forwarding(BRIDGE_IMPORT)
        .replace("{:pre [(: limit int)]}", "{:pre [(: limit Limit)]}")
        .replacen("(defk room-plan", "(val #^ TypeAlias Limit bridge.Limit)\n(defk room-plan", 1);
    let entry = changed(HY_PATH, HY_BASE, &after, &[]);
    assert!(
        added_islands(&entry).iter().any(|island| island.contains(&"Limit".to_string()) && island.contains(&"room_plan".to_string())),
        "the value and the def that reads it are one island of the outcome: {}",
        entry["island_shift"]
    );
    assert!(!islands_found(&entry), "{}", entry["new_findings"]);
}

#[test]
fn a_forward_to_a_hy_module_of_the_repo_is_still_an_island() {
    let entry = changed(HY_PATH, HY_BASE, &hy_forwarding("(import ctl.core.native_rules :as bridge)"), &[("ctl/core/native_rules.hy", "(require doeff-hy.macros [val])\n(val X 1)\n")]);
    assert!(islands_found(&entry), "a facade over the repo's own code hides nothing from the count: {}", entry["new_findings"]);
}

#[test]
fn a_forward_to_a_python_module_of_the_repo_is_still_an_island() {
    let entry = changed(HY_PATH, HY_BASE, &hy_forwarding("(import ctl.native_rules :as bridge)"), &[("src/ctl/native_rules/__init__.py", "X = 1\n")]);
    assert!(islands_found(&entry), "{}", entry["new_findings"]);
}

/// `source` with each `(from, to)` replaced: three of the four defs are spoiled, so the islands that are counted are three against the base's two (one spoiled def
/// alone would be one island, below the base's count — and no finding either way).
fn spoiled(source: &str, changes: &[(&str, &str)]) -> String {
    changes.iter().fold(source.to_string(), |text, (from, to)| {
        assert!(text.contains(from), "{} is in the source", from);
        text.replace(from, to)
    })
}

#[test]
fn a_def_with_an_expression_of_its_own_is_still_an_island() {
    let forwarding = hy_forwarding(BRIDGE_IMPORT);
    let cases = [
        (
            "an expression of its own",
            vec![
                ("(bridge.room-plan held limit)", "(+ 1 (bridge.room-plan held limit))"),
                ("(bridge.cli-room-ahead held limit)", "(+ 1 (bridge.cli-room-ahead held limit))"),
                ("(bridge.stop-order held)", "(+ 1 (bridge.stop-order held))"),
            ],
        ),
        (
            "a literal in place of a parameter",
            vec![("(bridge.room-plan held limit)", "(bridge.room-plan held 1)"), ("(bridge.cli-room-ahead held limit)", "(bridge.cli-room-ahead held 1)"), ("(bridge.stop-order held)", "(bridge.stop-order 1)")],
        ),
        (
            "a field of a parameter",
            vec![("(bridge.room-plan held limit)", "(bridge.room-plan held.a limit)"), ("(bridge.cli-room-ahead held limit)", "(bridge.cli-room-ahead held.a limit)"), ("(bridge.stop-order held)", "(bridge.stop-order held.a)")],
        ),
    ];
    for (what, changes) in cases {
        let entry = changed(HY_PATH, HY_BASE, &spoiled(&forwarding, &changes), &[]);
        assert!(islands_found(&entry), "{} makes the def an island of its own: {} {}", what, entry["after"]["module"]["islands"], entry["new_findings"]);
    }
}

#[test]
fn python_functions_that_only_forward_to_a_foreign_module_are_no_islands_finding() {
    let entry = changed("ctl/room_rules.py", PY_BASE, &py_forwarding("import agora_derived_rebuild as bridge"), &[]);
    assert_eq!(k_mod_star(&entry), (2, 4), "{}", entry["after"]["module"]);
    assert!(!islands_found(&entry), "{}", entry["new_findings"]);
    let from = changed("ctl/room_rules.py", PY_BASE, &py_forwarding("from agora_derived import rebuild as bridge"), &[]);
    assert!(!islands_found(&from), "{}", from["new_findings"]);
}

#[test]
fn python_functions_that_forward_to_a_module_of_the_repo_or_compute_are_still_islands() {
    let own = changed("ctl/room_rules.py", PY_BASE, &py_forwarding("import ctl.native as bridge"), &[("ctl/native.py", "def room_plan(a, b): pass\n")]);
    assert!(islands_found(&own), "{}", own["new_findings"]);
    let foreign = py_forwarding("import agora_derived_rebuild as bridge");
    let computed = spoiled(
        &foreign,
        &[("bridge.room_plan(held, limit)", "bridge.room_plan(held, limit) + 1"), ("bridge.cli_room_ahead(held, limit)", "bridge.cli_room_ahead(held, limit) + 1"), ("bridge.stop_order(held)", "bridge.stop_order(held) + 1")],
    );
    assert!(islands_found(&changed("ctl/room_rules.py", PY_BASE, &computed, &[])), "a computed result is the def's own expression");
    let decorated = spoiled(&foreign, &[("def room_plan", "@cache\ndef room_plan"), ("def cli_room_ahead", "@cache\ndef cli_room_ahead"), ("def stop_order", "@cache\ndef stop_order")]);
    assert!(islands_found(&changed("ctl/room_rules.py", PY_BASE, &decorated, &[])), "a decorator does something of its own");
    let literal = spoiled(&foreign, &[("(held, limit)\n\ndef cli", "(held, 1)\n\ndef cli"), ("bridge.cli_room_ahead(held, limit)", "bridge.cli_room_ahead(held, 2)"), ("bridge.stop_order(held)", "bridge.stop_order(3)")]);
    assert!(islands_found(&changed("ctl/room_rules.py", PY_BASE, &literal, &[])), "a literal is not a parameter passed on");
}

#[test]
fn a_python_value_that_names_an_attribute_of_a_foreign_module_is_a_fact_only() {
    let after = py_forwarding("import agora_derived_rebuild as bridge\nfrom typing import TypeAlias\n\nLimit: TypeAlias = bridge.Limit")
        .replace("def room_plan(held, limit):", "def room_plan(held, limit: Limit):");
    let entry = changed("ctl/room_rules.py", PY_BASE, &after, &[]);
    assert!(
        added_islands(&entry).iter().any(|island| island.contains(&"Limit".to_string()) && island.contains(&"room_plan".to_string())),
        "the value and the def that reads it are one island of the outcome: {}",
        entry["island_shift"]
    );
    assert!(!islands_found(&entry), "{}", entry["new_findings"]);
    // A union is an expression of the module's own: the alias is no forward, so its island with `room_plan` is counted (with two more defs spoiled).
    let own = spoiled(
        &after.replace("Limit: TypeAlias = bridge.Limit", "Limit: TypeAlias = bridge.Limit | None"),
        &[("bridge.cli_room_ahead(held, limit)", "bridge.cli_room_ahead(held, limit) + 1"), ("bridge.stop_order(held)", "bridge.stop_order(held) + 1")],
    );
    assert!(islands_found(&changed("ctl/room_rules.py", PY_BASE, &own, &[])), "the union is counted");
}

#[test]
fn a_decorated_def_and_a_name_two_imports_bind_to_different_modules_are_still_islands() {
    let forwarding = hy_forwarding(BRIDGE_IMPORT);
    let decorated = spoiled(&forwarding, &[("(defk room-plan", "(defk [cached] room-plan"), ("(defk cli-room-ahead", "(defk [cached] cli-room-ahead"), ("(defk stop-order", "(defk [cached] stop-order")]);
    let entry = changed(HY_PATH, HY_BASE, &decorated, &[]);
    assert!(islands_found(&entry), "a decorator does something of its own: {} {}", entry["after"]["module"]["islands"], entry["new_findings"]);

    let rebound = hy_forwarding("(import agora_derived_rebuild :as bridge)\n(import agora_other_rebuild :as bridge)");
    let entry = changed(HY_PATH, HY_BASE, &rebound, &[]);
    assert!(islands_found(&entry), "the alias is two modules, so no def forwards to one: {}", entry["new_findings"]);

    let same_twice = hy_forwarding("(import agora_derived_rebuild :as bridge)\n(import agora_derived_rebuild :as bridge)");
    assert!(!islands_found(&changed(HY_PATH, HY_BASE, &same_twice, &[])), "the same module twice is still one module");

    let py_rebound = py_forwarding("import agora_derived_rebuild as bridge\nimport agora_other_rebuild as bridge");
    assert!(islands_found(&changed("ctl/room_rules.py", PY_BASE, &py_rebound, &[])), "{}", "a Python alias bound to two modules forwards to neither");
}

#[test]
fn an_unpacked_argument_is_passed_on_and_an_unpacked_call_is_not() {
    let unpacking = r#"(require doeff-hy.macros [defk])
(import agora_derived_rebuild :as bridge)
(defk room-plan [#* held]
  (bridge.room-plan #* held))
(defk cli-room-ahead [#** limit]
  (bridge.cli-room-ahead #** limit))
(defk stop-order [held]
  (bridge.stop-order held))
(defk warm-key [held]
  (bridge.warm-key held))
"#;
    let entry = changed(HY_PATH, HY_BASE, unpacking, &[]);
    assert!(!islands_found(&entry), "{}", entry["new_findings"]);
}
