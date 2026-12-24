//! `cohesion` on the effects of a Hy module: a `defclass` written with decorators and a `defeffect` are types of the module graph, an effect joins only
//! the types its `defeffect` `:answer` declares (not its input fields, a type two effects answer with, or a declared failure), and a change names the
//! effects it added (`operations`) and the components behind k_mod* it added and removed (`island_shift`, with the added definitions no component holds).
//! Against a base, the base's effects decide which answer types are shared, and the outcome names the version of the reading (`measure_version`).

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
    let outcome = outcome_of(base, after);
    let entry = outcome["modules"][0].clone();
    assert!(entry["error"].is_null(), "{}", entry["error"]);
    entry
}

/// The whole outcome of `--base` for `effects.hy` changed from `base` to `after`.
fn outcome_of(base: &str, after: &str) -> Value {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    git(root, &["init", "-q", "-b", "main"]);
    git(root, &["config", "user.email", "t@example.com"]);
    git(root, &["config", "user.name", "t"]);
    std::fs::write(root.join("effects.hy"), base).unwrap();
    git(root, &["add", "-A"]);
    git(root, &["commit", "-q", "-m", "base"]);
    std::fs::write(root.join("effects.hy"), after).unwrap();
    measure(root, &["--base", "main", "--paths", "effects.hy"])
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
    assert_eq!(entry["operations"], json!([{"effect": "AuthorizeChange", "answer": ["Denied", "Granted"], "declared": ["Denied", "Granted"]}]));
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
    assert_eq!(entry["operations"], json!([{"effect": "ReadCardMarksAgain", "answer": ["CardMarks"], "declared": ["CardMarks"]}]));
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

/// A base where one `defeffect` answers with a record of its own, and two others share a failure-free answer.
const ANSWERED: &str = r#"(defrecord CardMarks
  "The marks of one card."
  #^ tuple marks)

(defrecord Unreachable
  "The store cannot be reached."
  #^ str detail)

(defrecord Count
  "A count of rows."
  #^ int count)

(defrecord Row
  "One row."
  #^ str row)

(defeffect ReadCardMarks
  "Reads the marks of one card."
  {:fields [(: card str)] :answer (| CardMarks) :tags {:context "land" :role "intent"}})

(defeffect CountRows
  "Counts the rows."
  {:fields [] :answer (| Count Unreachable) :tags {:context "land" :role "intent"}})

(defeffect ReadRow
  "Reads one row."
  {:fields [(: key str)] :answer (| Row Unreachable) :tags {:context "land" :role "intent"}})
"#;

/// A new effect that answers with the record one existing effect answered.
const REUSE: &str = r#"
(defeffect ReadCardMarksAgain
  "Reads the marks of one card again."
  {:fields [(: card str)] :answer (| CardMarks) :tags {:context "land" :role "intent"}})
"#;

#[test]
fn a_new_effect_that_reuses_an_existing_effects_answer_joins_its_component_and_raises_no_count() {
    let entry = changed(ANSWERED, &(ANSWERED.to_string() + REUSE));
    assert_eq!(entry["operations"], json!([{"effect": "ReadCardMarksAgain", "answer": ["CardMarks"], "declared": ["CardMarks"]}]));
    assert_eq!(
        entry["island_shift"],
        json!({"added": [["CardMarks", "ReadCardMarks", "ReadCardMarksAgain"]], "removed": [["CardMarks", "ReadCardMarks"]]}),
        "the base decides that CardMarks is ReadCardMarks' own answer, so the new effect does not split it off"
    );
    assert!(!kinds(&entry).contains(&"module-islands".to_string()), "{}", entry["new_findings"]);
}

#[test]
fn the_same_reuse_with_an_unrelated_record_still_raises_the_count() {
    let record = "\n(defrecord UnrelatedNote\n  \"A note nobody reads.\"\n  #^ str text)\n";
    let entry = changed(ANSWERED, &(ANSWERED.to_string() + REUSE + record));
    assert_eq!(
        entry["island_shift"],
        json!({"added": [["CardMarks", "ReadCardMarks", "ReadCardMarksAgain"], ["UnrelatedNote"]], "removed": [["CardMarks", "ReadCardMarks"]]})
    );
    assert!(kinds(&entry).contains(&"module-islands".to_string()), "{}", entry["new_findings"]);
}

#[test]
fn an_answer_the_base_shared_stays_shared_against_the_base() {
    // Unreachable was answered by two effects at the base: a third that lists it joins nothing through it, and the base's components stay as they were.
    let more = r#"
(defrecord Written
  "One written row."
  #^ str row)

(defeffect WriteRow
  "Writes one row."
  {:fields [(: row str)] :answer (| Written Unreachable) :tags {:context "land" :role "intent"}})
"#;
    let entry = changed(ANSWERED, &(ANSWERED.to_string() + more));
    assert_eq!(entry["operations"], json!([{"effect": "WriteRow", "answer": ["Written"], "declared": ["Unreachable", "Written"]}]));
    assert_eq!(entry["island_shift"], json!({"added": [["WriteRow", "Written"]], "removed": []}));
}

#[test]
fn an_added_type_a_bag_hub_hides_from_the_components_is_named_unplaced() {
    // Hidden is read by five answer records and by Detail (which the fifth carries), so it is a Bag Hub and no component holds it: the operation's
    // component alone cannot show it.
    let answers: String = (1..=5)
        .map(|i| {
            let detail = if i == 5 { "\n  #^ Detail detail" } else { "" };
            format!("(defrecord Answer{i}\n  \"Answer {i}.\"\n  #^ Hidden hidden{detail}\n  #^ str text)\n\n")
        })
        .collect();
    let union: Vec<String> = (1..=5).map(|i| format!("Answer{i}")).collect();
    let added = format!(
        "\n(defrecord Hidden\n  \"A note every answer carries.\"\n  #^ str text)\n\n(defrecord Detail\n  \"What an answer details.\"\n  #^ Hidden hidden)\n\n{answers}(defeffect AskMany\n  \"Asks for one of five answers.\"\n  {{:fields [] :answer (| {}) :tags {{:context \"land\" :role \"intent\"}}}})\n",
        union.join(" ")
    );
    let entry = changed(BASE, &(BASE.to_string() + &added));
    let mut component = union.clone();
    component.extend(["AskMany".to_string(), "Detail".to_string()]);
    component.sort();
    assert_eq!(entry["island_shift"], json!({"added": [component], "removed": [], "unplaced": ["Hidden"]}));
}

#[test]
fn an_added_part_of_a_bag_hub_is_named_unplaced() {
    // Turn is a Bag Hub of eight functions, and Swap is written only in its field: the reading counts Swap as Turn, so no component holds it, and the change
    // still names it for the review.
    let functions: String = (0..8).map(|i| format!("(defn tell-{i} [#^ Turn turn]\n  \"Tells {i}.\"\n  (str turn))\n\n")).collect();
    let turn = |field: &str| format!("(defrecord Turn\n  \"A turn.\"\n  #^ str name\n  #^ {field})\n\n{functions}");
    let part = "(defrecord Swap\n  \"The swap of a turn.\"\n  #^ float swap-at)\n\n";
    let entry = changed(&turn("float swap-at"), &(part.to_string() + &turn("Swap swap")));
    assert_eq!(entry["island_shift"], json!({"added": [], "removed": [], "unplaced": ["Swap"]}));
    assert_eq!(entry["after"]["module"]["k_mod_star"], entry["before"]["k_mod_star"]);
}

#[test]
fn the_outcome_names_the_version_of_the_reading() {
    let outcome = outcome_of(BASE, &(BASE.to_string() + AUTHORIZE));
    assert_eq!(outcome["measure_version"], json!(1));
}

#[test]
fn an_effect_whose_answer_types_are_defined_elsewhere_names_them_as_declared_beside_an_empty_answer() {
    // ChatMessages and Unavailable are types of another file: no node of this file carries them, so the effect is an island of its own and joins nothing —
    // `answer` stays empty, and `declared` is what tells it from an effect that declares no answer.
    let elsewhere = r#"
(defeffect ListArrivedChatMessages
  "Lists the chat messages that arrived."
  {:fields [(: room str)] :answer (| ChatMessages Unavailable) :tags {:context "intent" :role "intent"}})
"#;
    let entry = changed(BASE, &(BASE.to_string() + elsewhere));
    assert_eq!(entry["operations"], json!([{"effect": "ListArrivedChatMessages", "answer": [], "declared": ["ChatMessages", "Unavailable"]}]));
    assert_eq!(entry["island_shift"], json!({"added": [["ListArrivedChatMessages"]], "removed": []}));
}

#[test]
fn declared_leaves_out_the_outcomes_the_union_operator_and_none() {
    let source = r#"(defrecord Hit "A found row." #^ str row)

(defeffect ReadOne "Reads one row." {:fields [(: key str)] :answer (| Hit Miss Gone Raised None) :absent [Miss Gone] :failure [Raised] :tags {:context "t" :role "intent"}})
"#;
    let entry = changed("(defrecord Hit \"A found row.\" #^ str row)\n", source);
    assert_eq!(entry["operations"], json!([{"effect": "ReadOne", "answer": ["Hit"], "declared": ["Hit"]}]));
}

#[test]
fn an_effect_with_no_answer_declares_nothing() {
    let bare = "\n(defeffect Ping \"Pings the mirror.\" {:fields [] :tags {:context \"intent\" :role \"intent\"}})\n";
    let entry = changed(BASE, &(BASE.to_string() + bare));
    assert_eq!(entry["operations"], json!([{"effect": "Ping", "answer": []}]), "no :answer: no declared, so the review still refuses its island");
}
