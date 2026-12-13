//! `cohesion` on the effects of a Hy module: a `defclass` written with decorators and a `defeffect` are types of the module graph, an effect joins only
//! the types its `defeffect` `:answer` declares (not its input fields, a type two effects answer with, or a declared failure), and a change names the
//! effects it added (`operations`) and the components behind k_mod* it added and removed (`island_shift`).

use std::path::Path;
use std::process::Command;

use serde_json::{json, Value};

fn git(dir: &Path, args: &[&str]) {
    let output = Command::new("git").args(args).current_dir(dir).output().unwrap();
    assert!(output.status.success(), "git {:?}: {}", args, String::from_utf8_lossy(&output.stderr));
}

fn measure(root: &Path, args: &[&str]) -> Value {
    let output = Command::new(env!("CARGO_BIN_EXE_doeff-design-gate")).arg("cohesion").arg("--repo").arg(root).args(args).output().unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    serde_json::from_slice(&output.stdout).unwrap()
}

/// The islands (sorted names per component) of one file with the text `source`.
fn islands(source: &str) -> Vec<Vec<String>> {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("effects.hy"), source).unwrap();
    let outcome = measure(dir.path(), &["--files", "effects.hy"]);
    let module = &outcome["modules"][0];
    assert!(module["error"].is_null(), "{}", module["error"]);
    let mut out: Vec<Vec<String>> = serde_json::from_value(module["measures"]["module"]["islands"].clone()).unwrap();
    out.sort();
    out
}

/// The entry of `effects.hy` changed from `base` to `after`.
fn changed(base: &str, after: &str) -> Value {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    git(root, &["init", "-q", "-b", "main"]);
    git(root, &["config", "user.email", "t@example.com"]);
    git(root, &["config", "user.name", "t"]);
    std::fs::write(root.join("effects.hy"), base).unwrap();
    git(root, &["add", "-A"]);
    git(root, &["commit", "-q", "-m", "base"]);
    std::fs::write(root.join("effects.hy"), after).unwrap();
    let outcome = measure(root, &["--base", "main", "--paths", "effects.hy"]);
    let entry = outcome["modules"][0].clone();
    assert!(entry["error"].is_null(), "{}", entry["error"]);
    entry
}

fn kinds(entry: &Value) -> Vec<String> {
    entry["new_findings"].as_array().unwrap().iter().map(|f| f["kind"].as_str().unwrap().to_string()).collect()
}

fn names(groups: &[&[&str]]) -> Vec<Vec<String>> {
    groups.iter().map(|g| g.iter().map(|n| n.to_string()).collect()).collect()
}

/// A base with one record read by a hand-written effect class, the deadline every effect carries, and a record of its own.
const BASE: &str = r#"(defrecord Deadline
  "When the request gives up."
  #^ float limit)

(defrecord CardMarks
  "The marks of one card."
  #^ tuple marks)

(defclass [(dataclass :frozen True)] ReadCardMarks [EffectBase]
  "Reads the marks of one card."
  (#^ str card)
  (setv #^ (| Deadline None) deadline None))
"#;

/// One new operation with its own answer types (the shape of an authorization asked of a central service).
const AUTHORIZE: &str = r#"
(defrecord Granted
  "The service let the change in."
  #^ str review)

(defrecord Denied
  "The service refused the change."
  #^ str reason)

(defeffect AuthorizeChange
  "Asks the central service whether the change may be registered."
  {:fields [(: sha str) (: deadline (| Deadline None))]
   :answer (| Granted Denied)
   :tags {:context "land" :role "intent"}})
"#;

#[test]
fn a_decorated_defclass_and_a_defeffect_are_types_and_an_effect_joins_only_its_answer() {
    // ReadCardMarks (a decorated defclass) and AuthorizeChange (a defeffect) are nodes; neither joins Deadline through its input field.
    let got = islands(&(BASE.to_string() + AUTHORIZE));
    assert_eq!(got, names(&[&["AuthorizeChange", "Denied", "Granted"], &["CardMarks"], &["Deadline"], &["ReadCardMarks"]]));
}

#[test]
fn a_shared_answer_and_a_declared_failure_join_nothing() {
    let source = r#"(defrecord Hit "A found row." #^ str row)
(defrecord Miss "No row." #^ str key)
(defrecord Shared "The store cannot be reached." #^ str detail)
(defrecord Other "A count." #^ int count)
(defrecord Fine "A written row." #^ str row)
(defrecord Broken "The write broke." {:failure True} #^ str detail)

(defeffect ReadOne "Reads one row." {:fields [(: key str)] :answer (| Hit Miss Shared) :absent [Miss] :tags {:context "t" :role "intent"}})
(defeffect CountAll "Counts the rows." {:fields [] :answer (| Other Shared) :tags {:context "t" :role "intent"}})
(defeffect WriteOne "Writes one row." {:fields [(: row str)] :answer (| Fine Broken) :tags {:context "t" :role "intent"}})
"#;
    let got = islands(source);
    assert_eq!(
        got,
        names(&[&["Broken"], &["CountAll", "Other"], &["Fine", "WriteOne"], &["Hit", "ReadOne"], &["Miss"], &["Shared"]]),
        "Miss is ReadOne's :absent, Shared is answered by two effects, Broken declares itself a failure"
    );
}

#[test]
fn a_new_operation_with_its_own_answer_types_is_one_added_component() {
    let entry = changed(BASE, &(BASE.to_string() + AUTHORIZE));
    assert_eq!(entry["operations"], json!([{"effect": "AuthorizeChange", "answer": ["Denied", "Granted"]}]));
    assert_eq!(entry["island_shift"], json!({"added": [["AuthorizeChange", "Denied", "Granted"]], "removed": []}));
    assert!(kinds(&entry).contains(&"module-islands".to_string()), "k_mod* rose by the one component: {}", entry["new_findings"]);
}

#[test]
fn a_new_operation_that_reuses_an_answer_type_is_named_although_no_count_rose() {
    let reuse = r#"
(defeffect ReadCardMarksAgain
  "Reads the marks of one card again."
  {:fields [(: card str)]
   :answer (| CardMarks)
   :tags {:context "land" :role "intent"}})
"#;
    let entry = changed(BASE, &(BASE.to_string() + reuse));
    assert_eq!(entry["operations"], json!([{"effect": "ReadCardMarksAgain", "answer": ["CardMarks"]}]));
    assert_eq!(entry["island_shift"], json!({"added": [["CardMarks", "ReadCardMarksAgain"]], "removed": [["CardMarks"]]}));
    assert!(!kinds(&entry).contains(&"module-islands".to_string()), "{}", entry["new_findings"]);
}

#[test]
fn an_unrelated_record_or_an_effect_class_is_its_own_component() {
    let record = "\n(defrecord UnrelatedNote\n  \"A note nobody reads.\"\n  #^ str text)\n";
    let entry = changed(BASE, &(BASE.to_string() + record));
    assert!(entry["operations"].is_null(), "no effect was added: {}", entry["operations"]);
    assert_eq!(entry["island_shift"], json!({"added": [["UnrelatedNote"]], "removed": []}));
    assert!(kinds(&entry).contains(&"module-islands".to_string()));

    let effect = "\n(defclass [(dataclass :frozen True)] PingMirror [EffectBase]\n  \"Pings the mirror.\"\n  (setv #^ (| Deadline None) deadline None))\n";
    let entry = changed(BASE, &(BASE.to_string() + effect));
    assert_eq!(entry["operations"], json!([{"effect": "PingMirror", "answer": []}]));
    assert_eq!(entry["island_shift"], json!({"added": [["PingMirror"]], "removed": []}));
}

#[test]
fn a_change_that_adds_no_effect_and_moves_no_component_writes_neither() {
    let entry = changed(BASE, &BASE.replace("The marks of one card.", "The marks one card carries."));
    assert!(entry["operations"].is_null() && entry["island_shift"].is_null(), "{}", entry);
}
