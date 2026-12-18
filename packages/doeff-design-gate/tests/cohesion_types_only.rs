//! `cohesion --base` on a module the declaration places in a `:types-only` layer (v1.md 5.6 item 6, DOEFF221): adding a request type to it raises k_mod*,
//! which the outcome reports as a fact, but the rise is not a `module-islands` finding. The same diff on a module of another layer, and an empty parent type
//! that merely gathers the types, are still `module-islands` findings there.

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

/// The declaration of merge-queue reduced to its two layers: `intent` holds only types, `core` the judgments.
const DECLARATION: &str = r#"
(defarchitecture merge-queue
  :root "merge_queue"
  :layers [(layer core :roles [judgment] :imports [core intent])
           (layer intent :roles [intent type] :imports [intent] :types-only True)])
"#;

/// merge_queue/controller/intent/effects.hy as it is (its comments left out): the module tag value, request types that do not read each other, and constants.
const EFFECTS: &str = r#"(require doeff-hy.macros [val])
(import dataclasses [dataclass])
(import doeff [EffectBase])
(import merge_queue.shared.intent.route_words [Route ROUTE-HOST ROUTE-REMOTE])

(val MODULE-TAGS {:context "controller" :role "intent"})

(defclass [(dataclass :frozen True)] StartDispatch [EffectBase]
  (#^ str partition)
  (#^ str resource-key)
  (#^ dict item)
  (#^ Route route)
  (setv #^ (| str None) after None)
  (setv #^ int lanes 1))

(defclass [(dataclass :frozen True)] CollectDispatch [EffectBase]
  (#^ str handle))

(defclass [(dataclass :frozen True)] ListRunningDispatches [EffectBase])

(defclass [(dataclass :frozen True)] SignalDispatch [EffectBase]
  (#^ str handle)
  (setv #^ bool kill False))

(defclass [(dataclass :frozen True)] MarkDispatched [EffectBase]
  (#^ str resource-key)
  (#^ float at)
  (#^ str handle))

(defclass [(dataclass :frozen True)] MarkRetry [EffectBase]
  (#^ str resource-key)
  (#^ float at)
  (#^ float due))

(setv #^ str STARTED "started")
(setv #^ str ARM-HOST ROUTE-HOST)
(setv #^ str ARM-REMOTE ROUTE-REMOTE)
"#;

/// The request type a change of the merge-queue controller added (the room tick it asks for).
const ASK_ROOM_TICK: &str = r#"
(defclass [(dataclass :frozen True)] AskRoomTick [EffectBase]
  (#^ str partition)
  (#^ float at))
"#;

const EFFECTS_PATH: &str = "merge_queue/controller/intent/effects.hy";
const CORE_PATH: &str = "merge_queue/controller/core/requests.hy";

/// The entry of `rel` changed from `base` to `after` in a repo whose main holds the declaration.
fn changed(rel: &str, base: &str, after: &str) -> Value {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    git(root, &["init", "-q", "-b", "main"]);
    git(root, &["config", "user.email", "t@example.com"]);
    git(root, &["config", "user.name", "t"]);
    write(root, "pyproject.toml", "[tool.doeff-linter]\n");
    write(root, "architecture.hy", DECLARATION);
    write(root, rel, base);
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

/// Each `[EffectBase]` of `source` made the empty parent `DispatchAsk`, which the source then defines first — the bypass that gathers the islands by name.
fn under_an_empty_parent(source: &str) -> String {
    let parent = "(defclass [(dataclass :frozen True)] DispatchAsk [EffectBase])\n";
    let gathered = source.replace("[EffectBase]", "[DispatchAsk]");
    gathered.replacen("(defclass ", &format!("{}\n(defclass ", parent), 1)
}

#[test]
fn a_type_added_to_a_types_only_module_keeps_its_k_mod_star_as_a_fact_and_is_no_islands_finding() {
    let entry = changed(EFFECTS_PATH, EFFECTS, &(EFFECTS.to_string() + ASK_ROOM_TICK));
    let (before, after) = k_mod_star(&entry);
    assert!(after > before, "the added type is a component of its own and the outcome reports it: {} -> {}", before, after);
    assert!(!islands_found(&entry), "a types-only module's k_mod* is a fact, not a finding: {}", entry["new_findings"]);
}

#[test]
fn the_same_diffs_on_a_module_of_another_layer_are_still_islands_findings() {
    let core = EFFECTS.replace(":role \"intent\"", ":role \"judgment\"");
    let added = changed(CORE_PATH, &core, &(core.clone() + ASK_ROOM_TICK));
    let (before, after) = k_mod_star(&added);
    assert!(after > before && islands_found(&added), "a raised k_mod* outside a types-only layer is refused as before: {}", added["new_findings"]);

    let parented = changed(CORE_PATH, &core, &under_an_empty_parent(&(core.clone() + ASK_ROOM_TICK)));
    assert!(islands_found(&parented), "an empty parent type does not gather the islands: {} {}", parented["after"]["module"], parented["new_findings"]);
}

#[test]
fn an_empty_parent_type_gathers_nothing_in_a_types_only_module_either() {
    let intent_parented = changed(EFFECTS_PATH, EFFECTS, &under_an_empty_parent(&(EFFECTS.to_string() + ASK_ROOM_TICK)));
    assert!(!islands_found(&intent_parented), "in the types-only module the parent changes nothing either: {}", intent_parented["new_findings"]);
}
