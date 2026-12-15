//! `cohesion --include-evidence`: the forms of each changed Hy path at the base and after the change, classified with the digest of their own bytes, the names the
//! imports bind, the base's components, and — for the names a change removed from a Hy file — the lines and the importers the tree after the change still has.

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

fn commit(root: &Path, message: &str) {
    git(root, &["add", "-A"]);
    git(root, &["commit", "-q", "-m", message]);
}

/// The outcome of `--include-evidence` from the first commit to the second of a repo built by `base` and `change` (each writes files).
fn evidence(base: &[(&str, &str)], change: &[(&str, &str)], paths: &[&str]) -> Value {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    git(root, &["init", "-q", "-b", "main"]);
    git(root, &["config", "user.email", "t@example.com"]);
    git(root, &["config", "user.name", "t"]);
    base.iter().for_each(|(rel, text)| write(root, rel, text));
    commit(root, "base");
    change.iter().for_each(|(rel, text)| write(root, rel, text));
    commit(root, "change");
    let mut args = vec!["--base", "HEAD~1", "--head", "HEAD", "--include-evidence", "--paths"];
    args.extend(paths);
    let output = Command::new(env!("CARGO_BIN_EXE_doeff-design-gate")).arg("cohesion").arg("--repo").arg(root).args(&args).output().unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    serde_json::from_slice(&output.stdout).unwrap()
}

fn entry<'a>(outcome: &'a Value, path: &str) -> &'a Value {
    outcome["modules"].as_array().unwrap().iter().find(|m| m["path"] == path).unwrap_or_else(|| panic!("no entry for {}", path))
}

fn forms(side: &Value) -> Vec<(String, String)> {
    side["forms"].as_array().unwrap().iter().map(|f| (f["class"].as_str().unwrap().to_string(), f["name"].as_str().unwrap_or("").to_string())).collect()
}

const HEADER: &str = "(require doeff-hy.macros [val] doeff-hy.record [defrecord])\n(import dataclasses [dataclass])\n(import other.mod [Helper :as H])\n\n(val MODULE-TAGS {:context \"x\" :role \"type\"})\n\n";
const ALPHA: &str = "(defrecord Alpha\n  \"One alpha.\"\n  (#^ str key))\n";
const BETA: &str = ";; Beta is a pair with Alpha.\n(defrecord Beta\n  (#^ Alpha first)\n  (#^ int n))\n";
const LEFT: &str = "(defrecord Left\n  \"Stays.\"\n  (#^ str key))\n";
const CALLER: &str = "(import pkg.types [Alpha Beta])\n(defn use-it [] (Alpha \"a\"))\n";
const CALLER_AFTER: &str = "(import pkg.alpha_types [Alpha Beta])\n(defn use-it [] (Alpha \"a\"))\n";

fn base_files() -> Vec<(&'static str, String)> {
    vec![("pkg/types.hy", format!("{HEADER}{ALPHA}\n{BETA}\n{LEFT}")), ("pkg/caller.hy", CALLER.to_string())]
}

#[test]
fn a_changed_hy_path_carries_its_forms_classified_with_the_digest_of_their_bytes() {
    let base = base_files();
    let base: Vec<(&str, &str)> = base.iter().map(|(a, b)| (*a, b.as_str())).collect();
    let moved_to = format!("{HEADER}{ALPHA}\n{BETA}");
    let kept = format!("{HEADER}{LEFT}");
    let outcome = evidence(&base, &[("pkg/alpha_types.hy", &moved_to), ("pkg/types.hy", &kept), ("pkg/caller.hy", CALLER_AFTER)], &["pkg/types.hy", "pkg/alpha_types.hy", "pkg/caller.hy"]);
    let source = &entry(&outcome, "pkg/types.hy")["evidence"];
    let kinds: Vec<(String, String)> = forms(&source["before"]);
    assert_eq!(
        kinds,
        [("require", ""), ("import", ""), ("import", ""), ("decl", "MODULE_TAGS"), ("def", "Alpha"), ("def", "Beta"), ("def", "Left")].map(|(a, b)| (a.to_string(), b.to_string()))
    );
    assert_eq!(source["before"]["decl_count"], 1);
    let target = &entry(&outcome, "pkg/alpha_types.hy")["evidence"];
    assert!(target["before"].is_null(), "a new file has no base side");
    let digest = |side: &Value, name: &str| side["forms"].as_array().unwrap().iter().find(|f| f["name"] == name).unwrap()["digest"].clone();
    assert_eq!(digest(&source["before"], "Alpha"), digest(&target["after"], "Alpha"), "the same bytes give the same digest in another file");
    assert_eq!(digest(&source["before"], "Beta"), digest(&target["after"], "Beta"));
    let beta = target["after"]["forms"].as_array().unwrap().iter().find(|f| f["name"] == "Beta").unwrap();
    assert_eq!(beta["spec"], "comment", "a type without a docstring has its spec in the comment above it");
    assert!(beta["above"].is_string());
    assert!(beta["reads"].as_array().unwrap().iter().any(|n| n == "Alpha") && beta["reads"].as_array().unwrap().iter().any(|n| n == "macro:defrecord"));
    assert!(source["islands_before"].is_array());
}

#[test]
fn the_imports_of_a_file_name_what_they_bind() {
    let base = base_files();
    let base: Vec<(&str, &str)> = base.iter().map(|(a, b)| (*a, b.as_str())).collect();
    let outcome = evidence(&base, &[("pkg/caller.hy", CALLER_AFTER)], &["pkg/caller.hy"]);
    let caller = &entry(&outcome, "pkg/caller.hy")["evidence"];
    let names = |side: &Value| -> Vec<String> { side["bindings"].as_array().unwrap().iter().map(|b| format!("{}:{}", b["module"].as_str().unwrap(), b["name"].as_str().unwrap_or("-"))).collect() };
    assert_eq!(names(&caller["before"]), ["pkg.types:Alpha", "pkg.types:Beta"]);
    assert_eq!(names(&caller["after"]), ["pkg.alpha_types:Alpha", "pkg.alpha_types:Beta"]);
}

#[test]
fn a_form_that_is_not_a_definition_import_or_declaration_is_other_and_a_space_inside_a_string_changes_the_digest() {
    let one = "(defrecord A\n  \"a  b\"\n  (#^ str key))\n(do (print 1))\n(defmacro m [] 1)\n";
    let two = "(defrecord A\n  \"a b\"\n  (#^ str key))\n(do (print 1))\n(defmacro m [] 1)\n";
    let outcome = evidence(&[("a.hy", one)], &[("a.hy", two)], &["a.hy"]);
    let side = &entry(&outcome, "a.hy")["evidence"];
    assert_eq!(forms(&side["after"]).iter().map(|(c, _)| c.as_str()).collect::<Vec<_>>(), ["def", "other", "other"]);
    assert_ne!(side["before"]["forms"][0]["digest"], side["after"]["forms"][0]["digest"]);
}

#[test]
fn a_path_that_is_not_hy_is_unresolved() {
    let outcome = evidence(&[("a.py", "x = 1\n")], &[("a.py", "x = 2\n")], &["a.py"]);
    let side = &entry(&outcome, "a.py")["evidence"];
    assert!(!side["after"]["unresolved"].as_array().unwrap().is_empty());
}

#[test]
fn a_binding_of_the_declaration_variable_at_any_depth_is_counted() {
    let text = "(val MODULE-TAGS {:context \"x\" :role \"type\"})\n(defn f [] (do (setv MODULE-TAGS {:context \"y\"})))\n";
    let outcome = evidence(&[("a.hy", text)], &[("a.hy", &format!("{text};; changed\n"))], &["a.hy"]);
    assert_eq!(entry(&outcome, "a.hy")["evidence"]["after"]["decl_count"], 2);
}

#[test]
fn the_scope_names_what_the_tree_after_the_change_still_says_of_the_removed_names() {
    let base = base_files();
    let mut base: Vec<(&str, &str)> = base.iter().map(|(a, b)| (*a, b.as_str())).collect();
    let stale = "(import pkg.types [Alpha])\n(defn other [] 1)\n";
    let comment = ";; Alpha lives in pkg/types.hy\n(defn quiet [] 1)\n";
    let doc = "(defwire Wire\n  \"Alpha of pkg.types\"\n  (#^ str key))\n";
    let toml_value = "[[row]]\nwhere = \"pkg/types.hy\"\nwhat = \"Alpha\"\n";
    let toml_key = "\"pkg/types.hy::Alpha\" = 1\n";
    base.extend([("pkg/stale.hy", stale), ("pkg/comment.hy", comment), ("pkg/doc.hy", doc), ("map.toml", toml_value), ("keys.toml", toml_key)]);
    let moved_to = format!("{HEADER}{ALPHA}\n{BETA}");
    let kept = format!("{HEADER}{LEFT}");
    let outcome = evidence(&base, &[("pkg/alpha_types.hy", &moved_to), ("pkg/types.hy", &kept), ("pkg/caller.hy", CALLER_AFTER)], &["pkg/types.hy", "pkg/alpha_types.hy", "pkg/caller.hy"]);
    let scope = &outcome["scope"];
    let leftovers: Vec<String> = scope["leftovers"].as_array().unwrap().iter().map(|l| l["path"].as_str().unwrap().to_string()).collect();
    assert_eq!(leftovers, ["pkg/stale.hy"], "only the file that still takes a moved name from the module is left over: {}", scope);
    let class_of = |path: &str| scope["mentions"].as_array().unwrap().iter().find(|m| m["path"] == path).map(|m| m["class"].as_str().unwrap().to_string());
    assert_eq!(class_of("pkg/comment.hy").as_deref(), Some("comment"));
    assert_eq!(class_of("pkg/doc.hy").as_deref(), Some("docstring"));
    let doc_mention = scope["mentions"].as_array().unwrap().iter().find(|m| m["path"] == "pkg/doc.hy").unwrap();
    assert_eq!((doc_mention["owner"].as_str(), doc_mention["sink"].as_str()), (Some("Wire"), Some("defwire-description")));
    assert_eq!(class_of("keys.toml").as_deref(), Some("config_key"));
    assert_eq!(class_of("map.toml").as_deref(), Some("config_value"), "a registry row that writes the module and the removed name on lines of their own is a mention");
    // A line drawn in only by a neighbour names the lines of its window that hold a removed name; a line that holds the name itself names none.
    let mention_at = |path: &str| scope["mentions"].as_array().unwrap().iter().find(|m| m["path"] == path).unwrap().clone();
    assert_eq!(mention_at("map.toml")["near"], serde_json::json!([3]), "{scope}");
    assert!(mention_at("keys.toml").get("near").is_none(), "{scope}");
}

#[test]
fn the_flag_needs_a_commit_to_read_the_tree_after_the_change() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    git(root, &["init", "-q", "-b", "main"]);
    git(root, &["config", "user.email", "t@example.com"]);
    git(root, &["config", "user.name", "t"]);
    write(root, "a.hy", "(defrecord A (#^ str key))\n");
    commit(root, "base");
    let output = Command::new(env!("CARGO_BIN_EXE_doeff-design-gate"))
        .args(["cohesion", "--repo"])
        .arg(root)
        .args(["--base", "HEAD", "--include-evidence", "--paths", "a.hy"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2), "{}", String::from_utf8_lossy(&output.stdout));
}

/// The leftover paths of the scope (and the whole scope for a failure message) when `Alpha` and `Beta` move out of `<dir>/types.hy` into `<dir>/alpha_types.hy`
/// while `others` (path, text) stay as they are in the tree after the change.
fn leftovers_after_move(dir: &str, header: &str, others: &[(&str, &str)]) -> (Vec<String>, Value) {
    let (types, moved, kept) = (format!("{dir}/types.hy"), format!("{dir}/alpha_types.hy"), format!("{header}{LEFT}"));
    let whole = format!("{header}{ALPHA}\n{BETA}\n{LEFT}");
    let mut base: Vec<(&str, &str)> = vec![(types.as_str(), whole.as_str())];
    base.extend(others.iter().copied());
    let moved_to = format!("{header}{ALPHA}\n{BETA}");
    let outcome = evidence(&base, &[(moved.as_str(), moved_to.as_str()), (types.as_str(), kept.as_str())], &[types.as_str(), moved.as_str()]);
    let scope = outcome["scope"].clone();
    (scope["leftovers"].as_array().unwrap().iter().map(|l| l["path"].as_str().unwrap().to_string()).collect(), scope)
}

#[test]
fn an_importer_that_counts_from_a_root_below_the_repo_root_is_still_left_over() {
    let reader = "(import agora_cli.foo.types [Alpha])\n(defn use-it [] 1)\n";
    let (leftovers, scope) = leftovers_after_move("agent-env/cli/agora_cli/foo", HEADER, &[("agent-env/cli/agora_cli/bar/use.hy", reader)]);
    assert_eq!(leftovers, ["agent-env/cli/agora_cli/bar/use.hy"], "{}", scope);
}

#[test]
fn an_importer_that_writes_a_parent_component_with_a_dash_is_still_left_over() {
    let reader = "(import agora_cli.land-notice.types [Alpha])\n(defn use-it [] 1)\n";
    let (leftovers, scope) = leftovers_after_move("agent-env/cli/agora_cli/land_notice", HEADER, &[("agent-env/cli/agora_cli/bar/use.hy", reader)]);
    assert_eq!(leftovers, ["agent-env/cli/agora_cli/bar/use.hy"], "{}", scope);
}

#[test]
fn an_importer_that_takes_the_module_as_a_name_from_a_root_below_the_repo_root_is_left_over() {
    let reader = "(import agora_cli.foo [types])\n(defn use-it [] types.Alpha)\n";
    let (leftovers, scope) = leftovers_after_move("agent-env/cli/agora_cli/foo", HEADER, &[("agent-env/cli/agora_cli/bar/use.hy", reader)]);
    assert_eq!(leftovers, ["agent-env/cli/agora_cli/bar/use.hy"], "{}", scope);
}

#[test]
fn an_importer_of_a_module_that_only_shares_the_last_component_is_not_left_over() {
    let other = "(import other_pkg.types [Alpha])\n(import types [Alpha])\n(defn use-it [] 1)\n";
    let rewritten = "(import agora_cli.foo.alpha_types [Alpha])\n(defn use-it [] 1)\n";
    let (leftovers, scope) = leftovers_after_move("agent-env/cli/agora_cli/foo", HEADER, &[("agent-env/cli/agora_cli/bar/other.hy", other), ("agent-env/cli/agora_cli/bar/ok.hy", rewritten)]);
    assert!(leftovers.is_empty(), "{}", scope);
}

#[test]
fn a_name_the_base_imports_and_the_change_drops_is_removed_from_the_module() {
    let header = "(require doeff-hy.macros [val] doeff-hy.record [defrecord])\n(import dataclasses [dataclass])\n(import ids [CardId])\n\n(val MODULE-TAGS {:context \"x\" :role \"type\"})\n\n";
    let kept_header = "(require doeff-hy.macros [val] doeff-hy.record [defrecord])\n(import dataclasses [dataclass])\n\n(val MODULE-TAGS {:context \"x\" :role \"type\"})\n\n";
    let reader = "(import pkg.types [CardId])\n(defn use-it [] 1)\n";
    let (types, moved) = ("pkg/types.hy", "pkg/alpha_types.hy");
    let whole = format!("{header}{ALPHA}\n{LEFT}");
    let outcome = evidence(
        &[(types, whole.as_str()), ("pkg/reader.hy", reader)],
        &[(moved, format!("{header}{ALPHA}").as_str()), (types, format!("{kept_header}{LEFT}").as_str())],
        &[types, moved],
    );
    let leftovers: Vec<&str> = outcome["scope"]["leftovers"].as_array().unwrap().iter().map(|l| l["path"].as_str().unwrap()).collect();
    assert_eq!(leftovers, ["pkg/reader.hy"], "{}", outcome["scope"]);
}

#[test]
fn a_config_row_that_names_the_module_with_no_removed_name_near_it_is_not_a_mention() {
    let far = format!("[[row]]\nwhere = \"pkg/types.hy\"\n{}what = \"Alpha\"\n", "# filler\n".repeat(12));
    let base = base_files();
    let mut base: Vec<(&str, &str)> = base.iter().map(|(a, b)| (*a, b.as_str())).collect();
    base.push(("far.toml", far.as_str()));
    let moved_to = format!("{HEADER}{ALPHA}\n{BETA}");
    let kept = format!("{HEADER}{LEFT}");
    let outcome = evidence(&base, &[("pkg/alpha_types.hy", &moved_to), ("pkg/types.hy", &kept), ("pkg/caller.hy", CALLER_AFTER)], &["pkg/types.hy", "pkg/alpha_types.hy", "pkg/caller.hy"]);
    let mentions: Vec<&str> = outcome["scope"]["mentions"].as_array().unwrap().iter().map(|m| m["path"].as_str().unwrap()).collect();
    assert!(!mentions.contains(&"far.toml"), "{}", outcome["scope"]);
}

#[test]
fn the_names_a_definition_reads_include_the_heads_of_calls_in_its_body() {
    let text = "(require doeff-hy.record [defrecord] other.macros [shout])\n(defrecord A\n  (#^ str key)\n  (defn method [self] (shout self.key)))\n";
    let outcome = evidence(&[("a.hy", "(defrecord Z (#^ str key))\n")], &[("a.hy", text)], &["a.hy"]);
    let reads: Vec<String> = entry(&outcome, "a.hy")["evidence"]["after"]["forms"].as_array().unwrap().iter().find(|f| f["name"] == "A").unwrap()["reads"]
        .as_array()
        .unwrap()
        .iter()
        .map(|n| n.as_str().unwrap().to_string())
        .collect();
    assert!(reads.contains(&"shout".to_string()), "{:?}", reads);
}

#[test]
fn a_line_inside_a_string_that_starts_with_a_semicolon_is_not_a_comment_and_a_name_in_code_after_a_docstring_end_is_code() {
    let inside = "(defn table []\n  \"rows:\n;pkg/types.hy Alpha\n\")\n";
    let after_doc = "(defwire Wire\n  \"explains\" (use pkg.types.Alpha))\n";
    let base = base_files();
    let mut base: Vec<(&str, &str)> = base.iter().map(|(a, b)| (*a, b.as_str())).collect();
    base.extend([("pkg/inside.hy", inside), ("pkg/after_doc.hy", after_doc)]);
    let moved_to = format!("{HEADER}{ALPHA}\n{BETA}");
    let kept = format!("{HEADER}{LEFT}");
    let outcome = evidence(&base, &[("pkg/alpha_types.hy", &moved_to), ("pkg/types.hy", &kept), ("pkg/caller.hy", CALLER_AFTER)], &["pkg/types.hy", "pkg/alpha_types.hy", "pkg/caller.hy"]);
    let class_of = |path: &str| outcome["scope"]["mentions"].as_array().unwrap().iter().find(|m| m["path"] == path).map(|m| m["class"].as_str().unwrap().to_string());
    assert_eq!(class_of("pkg/inside.hy").as_deref(), Some("docstring"), "{}", outcome["scope"]);
    assert_eq!(class_of("pkg/after_doc.hy").as_deref(), Some("unknown"), "{}", outcome["scope"]);
}

#[test]
fn an_import_line_that_only_shares_words_with_the_moved_module_is_read_by_its_bindings_and_not_as_a_mention() {
    let renamed = "(import pkg.types [Left :as Alpha])\n(defn use-it [] (Alpha \"a\"))\n";
    let code_line = "(defn use-it [] (do (print \"pkg.types\") Alpha))\n";
    let base = base_files();
    let mut base: Vec<(&str, &str)> = base.iter().map(|(a, b)| (*a, b.as_str())).collect();
    base.extend([("pkg/renamed.hy", renamed), ("pkg/code_line.hy", code_line)]);
    let moved_to = format!("{HEADER}{ALPHA}\n{BETA}");
    let kept = format!("{HEADER}{LEFT}");
    let outcome = evidence(&base, &[("pkg/alpha_types.hy", &moved_to), ("pkg/types.hy", &kept), ("pkg/caller.hy", CALLER_AFTER)], &["pkg/types.hy", "pkg/alpha_types.hy", "pkg/caller.hy"]);
    let mentioned = |path: &str| outcome["scope"]["mentions"].as_array().unwrap().iter().any(|m| m["path"] == path);
    assert!(!mentioned("pkg/renamed.hy"), "an import form is read by its bindings: {}", outcome["scope"]);
    assert!(mentioned("pkg/code_line.hy"), "a line of code that names the module and the name stays a mention: {}", outcome["scope"]);
    let leftovers: Vec<&str> = outcome["scope"]["leftovers"].as_array().unwrap().iter().map(|l| l["path"].as_str().unwrap()).collect();
    assert!(leftovers.is_empty(), "{}", outcome["scope"]);
}

#[test]
fn an_effects_form_carries_every_type_its_answer_names_even_the_shared_ones_that_reads_leaves_out() {
    // Two effects answer with Shared (so `reads` drops it from both), ReadOne also names a type of another file and a failure.
    let text = "(require doeff-hy.macros [val] doeff-hy.record [defrecord])\n(val MODULE-TAGS {:context \"x\" :role \"type\"})\n\n\
                (defrecord Hit (#^ str key))\n(defrecord Shared (#^ str key))\n(defrecord Broken (#^ str key))\n\
                (defeffect ReadOne \"Reads one.\" {:fields [] :answer (| Hit Shared Elsewhere Broken) :failure [Broken] :tags {:context \"x\" :role \"intent\"}})\n\
                (defeffect ReadTwo \"Reads two.\" {:fields [] :answer (| Shared) :tags {:context \"x\" :role \"intent\"}})\n";
    let outcome = evidence(&[("a.hy", "(defrecord Z (#^ str key))\n")], &[("a.hy", text)], &["a.hy"]);
    let side = &entry(&outcome, "a.hy")["evidence"]["after"];
    let form = |name: &str| side["forms"].as_array().unwrap().iter().find(|f| f["name"] == name).unwrap().clone();
    let strings = |value: &Value| value.as_array().unwrap().iter().map(|n| n.as_str().unwrap().to_string()).collect::<Vec<_>>();
    assert_eq!(strings(&form("ReadOne")["answers"]), vec!["Elsewhere", "Hit", "Shared"], "{}", form("ReadOne"));
    assert_eq!(strings(&form("ReadTwo")["answers"]), vec!["Shared"], "{}", form("ReadTwo"));
    assert!(!strings(&form("ReadTwo")["reads"]).contains(&"Shared".to_string()), "reads joins only the private types: {}", form("ReadTwo"));
    assert!(form("Hit").get("answers").is_none(), "only an effect has answers: {}", form("Hit"));
}

#[test]
fn an_importer_in_the_same_dir_that_writes_the_module_relatively_is_left_over() {
    let reader = "(import .types [Alpha])\n(defn use-it [] 1)\n";
    let (leftovers, scope) = leftovers_after_move("pkg/model", HEADER, &[("pkg/model/rows.hy", reader)]);
    assert_eq!(leftovers, ["pkg/model/rows.hy"], "{}", scope);
}

#[test]
fn an_importer_in_a_sibling_dir_that_writes_the_module_with_two_dots_is_left_over() {
    let reader = "(import ..model.types [Alpha])\n(defn use-it [] 1)\n";
    let (leftovers, scope) = leftovers_after_move("pkg/model", HEADER, &[("pkg/tests/rows.hy", reader)]);
    assert_eq!(leftovers, ["pkg/tests/rows.hy"], "{}", scope);
    let other = "(import ..model.other [Alpha])\n(import ..elsewhere.types [Alpha])\n(defn use-it [] 1)\n";
    let (leftovers, scope) = leftovers_after_move("pkg/model", HEADER, &[("pkg/tests/rows.hy", other)]);
    assert!(leftovers.is_empty(), "a relative spelling of another module is not this one: {}", scope);
}

#[test]
fn a_relative_importer_that_takes_the_module_as_a_name_is_left_over() {
    let reader = "(import . [types])\n(defn use-it [] types.Alpha)\n";
    let (leftovers, scope) = leftovers_after_move("pkg/model", HEADER, &[("pkg/model/rows.hy", reader)]);
    assert_eq!(leftovers, ["pkg/model/rows.hy"], "{}", scope);
}

/// The `after` side forms of `a.hy` of a one-file change that writes `text`.
fn after_forms(text: &str) -> Vec<Value> {
    let outcome = evidence(&[("a.hy", "(defrecord Z (#^ str key))\n")], &[("a.hy", text)], &["a.hy"]);
    entry(&outcome, "a.hy")["evidence"]["after"]["forms"].as_array().unwrap().clone()
}

fn form_named(forms: &[Value], name: &str) -> Value {
    forms.iter().find(|f| f["name"] == name).unwrap_or_else(|| panic!("no form {name}")).clone()
}

fn strings(value: &Value) -> Vec<String> {
    value.as_array().unwrap().iter().map(|n| n.as_str().unwrap().to_string()).collect()
}

#[test]
fn an_effects_form_carries_the_types_of_its_input_fields_in_the_type_position_only() {
    // `(: name T)`: only the T names a type (the field name `repo` and the `:` are not read); an inline union names each branch; the words of a union name no type.
    let text = "(require doeff-hy.macros [val] doeff-hy.record [defrecord])\n(val MODULE-TAGS {:context \"x\" :role \"type\"})\n\n\
                (defrecord Strict (#^ str key))\n(defrecord Lenient (#^ str key))\n(defrecord Hit (#^ str key))\n\
                (defeffect ReadOne \"Reads one.\" {:fields [(: repo str) (: span (| Strict Lenient)) (: maybe (| Hit None))] :answer (| Hit) :tags {:context \"x\" :role \"intent\"}})\n\
                (defeffect ReadNone \"Reads with no input.\" {:fields [] :answer (| Hit) :tags {:context \"x\" :role \"intent\"}})\n\
                (defeffect ReadBare \"Reads with no fields key.\" {:answer (| Hit) :tags {:context \"x\" :role \"intent\"}})\n";
    let forms = after_forms(text);
    assert_eq!(strings(&form_named(&forms, "ReadOne")["inputs"]), vec!["Hit", "Lenient", "Strict", "str"], "{}", form_named(&forms, "ReadOne"));
    // an effect with no input field writes an empty list, so a reader never mistakes it for one whose inputs were not read
    assert_eq!(strings(&form_named(&forms, "ReadNone")["inputs"]), Vec::<String>::new());
    assert_eq!(strings(&form_named(&forms, "ReadBare")["inputs"]), Vec::<String>::new());
    assert!(form_named(&forms, "Hit").get("inputs").is_none(), "only an effect has inputs: {}", form_named(&forms, "Hit"));
}

#[test]
fn an_effects_form_leaves_inputs_out_when_a_field_is_not_written_as_a_name_and_a_type() {
    let text = "(require doeff-hy.macros [val] doeff-hy.record [defrecord])\n(val MODULE-TAGS {:context \"x\" :role \"type\"})\n\n\
                (defrecord Hit (#^ str key))\n\
                (defeffect ReadOdd \"Reads.\" {:fields [(#^ str repo)] :answer (| Hit) :tags {:context \"x\" :role \"intent\"}})\n\
                (defeffect ReadMap \"Reads.\" {:fields {:repo str} :answer (| Hit) :tags {:context \"x\" :role \"intent\"}})\n";
    let forms = after_forms(text);
    for name in ["ReadOdd", "ReadMap"] {
        let form = form_named(&forms, name);
        assert!(form.get("inputs").is_none(), "an unread input is absent, not empty: {form}");
        assert!(form.get("answers").is_some(), "{form}");
    }
}

#[test]
fn a_val_form_says_whether_its_value_is_a_union_of_plain_names_written_once() {
    let text = "(require doeff-hy.macros [val] doeff-hy.record [defrecord])\n(val MODULE-TAGS {:context \"x\" :role \"type\"})\n\n\
                (defrecord Strict (#^ str key))\n(defrecord Lenient (#^ str key))\n\
                (val Policy (| Strict Lenient))\n(val WithNone (| Strict None))\n(val Listed (list Strict Lenient))\n(val Twice (| Strict Strict))\n\
                (val Nested (| Strict (list Lenient)))\n(val Limit 3)\n(val Single (| Strict))\n";
    let forms = after_forms(text);
    let union_of = |name: &str| form_named(&forms, name)["closed_union"].as_bool().unwrap_or_else(|| panic!("no closed_union on {name}"));
    assert!(union_of("Policy") && union_of("WithNone") && union_of("Single"));
    assert!(!union_of("Listed") && !union_of("Twice") && !union_of("Nested") && !union_of("Limit"));
    assert!(strings(&form_named(&forms, "Policy")["reads"]).iter().any(|r| r == "Strict"), "{}", form_named(&forms, "Policy"));
    assert!(form_named(&forms, "Strict").get("closed_union").is_none(), "only a val has closed_union");
    let decl = forms.iter().find(|f| f["class"] == "decl").unwrap();
    assert!(decl.get("closed_union").is_none(), "the module declaration is not a val definition: {decl}");
}
