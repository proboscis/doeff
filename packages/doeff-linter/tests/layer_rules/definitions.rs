//! How definitions are written, their reasons, classes, smells, JsonValue, bare calls of defks, and what a layer is exempted from.

use super::*;

#[test]
fn defn_is_forbidden_deff_needs_a_reason_and_definitions_carry_tags() {
    let source = r#"(defn helper [x] x)
(defn [do] decorated [x] x)
(eval-and-compile
  (defn expand-time [form] form))
(defk good [x] {:pre [] :tags {:context "billing" :role "judgment"}} x)
(defk untagged [x] {:pre []} x)
(defk half [x] {:tags {:context "billing"}} x)
(deff callback [x] {:tags {:context "billing" :role "judgment"}} x)  ; defk にできない: callback of an external library
; defk にできない: where a plain callable is passed
(deff above [x] {:tags {:context "billing" :role "judgment"}} x)
(deff bare [x] {:tags {:context "billing" :role "judgment"}} x)
(defeffect Charge "Billing" {:fields [amount] :answer int})
"#;
    let dir = definition_repo(
        &[("app/billing/logic.hy", source), ("vendor/macros/m.hy", "(defn m [] 1)\n"), ("app/billing/tests/t.hy", "(defn t [] 1)\n")],
        "",
    );
    let (code, report) = editor(dir.path());
    assert_eq!(code, 1);
    // defn is a violation (with a decorator too). Inside eval-and-compile, and in excluded locations and tests, it is outside.
    assert_eq!(keys(&report, "DOEFF110"), vec!["app/billing/logic.hy::DOEFF110::decorated", "app/billing/logic.hy::DOEFF110::helper"]);
    // The reason comment is on the same line or the line just before.
    assert_eq!(keys(&report, "DOEFF111"), vec!["app/billing/logic.hy::DOEFF111::bare"]);
    // Tags required: no :tags, a missing required key, and defeffect.
    assert_eq!(
        keys(&report, "DOEFF112"),
        vec!["app/billing/logic.hy::DOEFF112::Charge", "app/billing/logic.hy::DOEFF112::half", "app/billing/logic.hy::DOEFF112::untagged"]
    );
    let defn = explanation(&report, "app/billing/logic.hy::DOEFF110::helper");
    assert_eq!(defn["subject"], "definition helper (defn)");
    assert!(defn["reason"].as_str().unwrap().starts_with("defn cannot have a contract dict and cannot write :tags"));
    assert!(violation(&report, "app/billing/logic.hy::DOEFF110::helper")["hint"].as_str().unwrap().starts_with("Make it a defk (no reason is visible why it must be a bare function)"));
    let half = explanation(&report, "app/billing/logic.hy::DOEFF112::half");
    assert_eq!(half["subject"], "definition half (defk) lacks role in :tags");
    let untagged = explanation(&report, "app/billing/logic.hy::DOEFF112::untagged");
    assert_eq!(untagged["subject"], "definition untagged (defk) lacks context, role in :tags (the contract dict has no :tags at all)");

    // Can be supplemented by the module head tag (module_default = true, the default) / cannot (false). Registry keys are warnings.
    let with_module = "(val MODULE-TAGS {:context \"billing\" :role \"judgment\"})\n(defk untagged [x] {:pre []} x)\n";
    let dir = definition_repo(&[("app/a.hy", with_module)], "");
    let (_, report) = editor(dir.path());
    assert!(keys(&report, "DOEFF112").is_empty());
    let dir = definition_repo(&[("app/a.hy", with_module)], "[tool.doeff-linter.tags]\nmodule_default = false\n");
    std::fs::write(dir.path().join("known.txt"), "app/a.hy::DOEFF112::untagged\n").unwrap();
    let (code, report) = editor(dir.path());
    assert_eq!(violation(&report, "app/a.hy::DOEFF112::untagged")["severity"], "warning");
    assert_eq!(violation(&report, "app/a.hy::DOEFF112::untagged")["registered"], true);
    assert_eq!(code, 0);
}

#[test]
fn defrecord_header_tags_are_read_and_required_only_when_configured() {
    // The head dictionary {:tags … :check […]} of doeff-hy's defrecord. The head dictionary can be omitted, so
    // the default DOEFF112 does not count defrecord. A repo that adds it to require_on requires :tags in the head dictionary.
    let source = r#"(defrecord ChatId "chat id" {:tags {:context "chat" :role "type"} :check [(ok? value)]} #^ str value)
(defrecord Span {:check [(<= start end)]} #^ int start #^ int end)
(defrecord Plain #^ str key)
"#;
    let dir = definition_repo(&[("app/chat/model.hy", source)], "");
    let (_, report) = editor(dir.path());
    assert!(keys(&report, "DOEFF112").is_empty());
    let dir = definition_repo(
        &[("app/chat/model.hy", source)],
        "[tool.doeff-linter.tags]\nrequire_on = [\"defk\", \"deff\", \"defrecord\"]\n",
    );
    let (_, report) = editor(dir.path());
    assert_eq!(keys(&report, "DOEFF112"), vec!["app/chat/model.hy::DOEFF112::Plain", "app/chat/model.hy::DOEFF112::Span"]);
}

#[test]
fn defwire_header_tags_are_read_like_defrecord() {
    // doeff-hy's defwire (a type at the JSON boundary) expands to defrecord. The head dictionary's :tags are the definition's tags,
    // and :names and :unknown are keys of the wire shape (not tags). A repo that adds defwire to require_on names a defwire without tags.
    let source = r#"(defwire LandingRow "one row of the ledger" {:tags {:context "chat" :role "type"} :names :camel :unknown :reject} #^ str lane-id)
(defwire Bare {:names :camel} #^ str key)
"#;
    let dir = definition_repo(&[("app/chat/model.hy", source)], "");
    let (_, report) = editor(dir.path());
    assert!(keys(&report, "DOEFF112").is_empty());
    let dir = definition_repo(
        &[("app/chat/model.hy", source)],
        "[tool.doeff-linter.tags]\nrequire_on = [\"defk\", \"deff\", \"defwire\"]\n",
    );
    let (_, report) = editor(dir.path());
    assert_eq!(keys(&report, "DOEFF112"), vec!["app/chat/model.hy::DOEFF112::Bare"]);
}

#[test]
fn registered_severity_per_rule_and_registry_relative_to_the_config_file() {
    let source = "(defn old [x] x)\n(defn new-one [x] x)\n";
    // Put the config file and the registry in the same dir outside the repo, and read them relative to the config file with registry.config_files.
    let dir = definition_repo(&[("app/a.hy", source)], "");
    std::fs::remove_file(dir.path().join("pyproject.toml")).unwrap();
    let outside = tempfile::TempDir::new().unwrap();
    std::fs::write(outside.path().join("known.txt"), "app/a.hy::DOEFF110::old\n").unwrap();
    let config = r#"
[tool.doeff-linter]
enable = ["DOEFF110"]
[tool.doeff-linter.definitions]
[tool.doeff-linter.registry]
config_files = ["known.txt"]
[tool.doeff-linter.rules.DOEFF110]
registered_severity = "info"
"#;
    let config_path = outside.path().join("lint.toml");
    std::fs::write(&config_path, config).unwrap();
    let args = ["--output-format", "editor-json", "--no-log", "--config", config_path.to_str().unwrap(), "--root", dir.path().to_str().unwrap()];
    let (code, stdout, stderr) = run(dir.path(), &args, None);
    let report: Value = serde_json::from_str(&stdout).unwrap_or_else(|e| panic!("{}: {}", e, stderr));
    // A breach listed in the registry gets the config severity (info), and one not listed is an error as before.
    assert_eq!(violation(&report, "app/a.hy::DOEFF110::old")["severity"], "info");
    assert_eq!(violation(&report, "app/a.hy::DOEFF110::old")["registered"], true);
    assert_eq!(violation(&report, "app/a.hy::DOEFF110::new_one")["severity"], "error");
    assert_eq!(code, 1);
    // An unknown severity is a config error.
    std::fs::write(&config_path, config.replace("\"info\"", "\"loud\"")).unwrap();
    let (code, _, stderr) = run(dir.path(), &args, None);
    assert_eq!(code, 2);
    assert!(stderr.contains("registered_severity"), "{}", stderr);
}

#[test]
fn level_is_declared_per_rule_and_registry_lowers_only_the_severity() {
    // The gravity (level) is the repo's declaration, and lowering the severity in the registry does not lower it — the axis by which the editor counts "untouched critical".
    let source = "(defn old [x] x)\n(defn new-one [x] x)\n";
    let config = r#"
[tool.doeff-linter.rules.DOEFF110]
registered_severity = "info"
level = "critical"
"#;
    let dir = definition_repo(&[("app/a.hy", source)], config);
    std::fs::write(dir.path().join("known.txt"), "app/a.hy::DOEFF110::old\n").unwrap();
    let (_, report) = editor(dir.path());
    let old = violation(&report, "app/a.hy::DOEFF110::old");
    assert_eq!(old["severity"], "info");
    assert_eq!(old["base_severity"], "error");
    assert_eq!(old["standing"], "registered");
    assert_eq!(old["level"], "critical");
    let fresh = violation(&report, "app/a.hy::DOEFF110::new_one");
    assert_eq!(fresh["severity"], "error");
    assert_eq!(fresh["standing"], "new");
    assert_eq!(fresh["level"], "critical");
    // A rule with neither a declaration nor a default table uses the rule's own severity (error = major).
    let dir = definition_repo(&[("app/a.hy", source)], "");
    let (_, report) = editor(dir.path());
    assert_eq!(violation(&report, "app/a.hy::DOEFF110::old")["level"], "major");
    // For a rule in the default table, the repo's declaration also wins (write only where it differs from the default).
    let dir = repo(
        &[("app/foundation/io.hy", FOUNDATION_HY), ("app/core/bad.hy", "(import app.foundation.io [send])\n(val MODULE-TAGS {:context \"billing\" :role \"judgment\"})\n(defn decide [x] x)\n")],
        "[tool.doeff-linter.rules.DOEFF101]\nlevel = \"major\"\n",
    );
    let (_, report) = editor(dir.path());
    assert_eq!(violation(&report, "app/core/bad.hy::core-imports-only-intent::app.foundation.io.send")["level"], "major");
    // An unknown gravity is a config error.
    let dir = definition_repo(&[("app/a.hy", source)], &config.replace("\"critical\"", "\"loud\""));
    let (code, _, stderr) = run(dir.path(), &["--output-format", "editor-json", "--no-log"], None);
    assert_eq!(code, 2);
    assert!(stderr.contains("rules.DOEFF110.level"), "{}", stderr);
}

/// A repo with an architecture.hy that declares the kinds of reasons, plus the definition rules.
fn reason_repo(source: &str, registry: &str) -> tempfile::TempDir {
    let dir = tempfile::TempDir::new().unwrap();
    std::fs::write(
        dir.path().join("architecture.hy"),
        r#"(defarchitecture s :root "app" :layers [(layer core)]
  :plain-callable-reasons [(reason library-callback "called as a plain function by an external library (sorted key, dataclass hook)")
                           (reason process-entry "main, the entry of a process")])
"#,
    )
    .unwrap();
    std::fs::write(
        dir.path().join("pyproject.toml"),
        "[tool.doeff-linter]\nenable = [\"DOEFF110\", \"DOEFF111\"]\n[tool.doeff-linter.definitions]\n[tool.doeff-linter.registry]\nfiles = [\"known.txt\"]\n",
    )
    .unwrap();
    std::fs::write(dir.path().join("known.txt"), registry).unwrap();
    std::fs::create_dir_all(dir.path().join("app/core")).unwrap();
    std::fs::write(dir.path().join("app/core/x.hy"), source).unwrap();
    dir
}

#[test]
fn deff_reasons_are_free_text_and_only_missing_empty_or_ditto_is_an_error() {
    let source = r#"(deff by-key [row] (get row "k"))  ; defk にできない: sorted calls the key as a plain function
(deff kinded [row] row)  ; defk にできない(library-callback): the dataclass __post_init__ calls it
(deff odd-kind [row] row)  ; defk にできない(handler-assembly): assembles the handler set
(deff same [row] row)  ; defk にできない: 同上
(deff same2 [row] row)  ; defk にできない: 上と同じ(the sorted key)
(deff empty [row] row)  ; defk にできない:
(deff registered-same [row] row)  ; defk にできない: 同上
(deff bare [row] row)
(defn main [] 1)  ; defk にできない(library-callback): the sorted key
(defn helper [] 1)
"#;
    let dir = reason_repo(source, "app/core/x.hy::DOEFF111::registered_same\n");
    let (_, report) = editor(dir.path());
    // What it emits deterministically is only: no comment, an empty reason, and "same as above" (同上) and its variants. A kind label is not required (kinds not in the list are accepted too).
    assert_eq!(
        keys(&report, "DOEFF111"),
        vec![
            "app/core/x.hy::DOEFF111::bare",
            "app/core/x.hy::DOEFF111::empty",
            "app/core/x.hy::DOEFF111::registered_same",
            "app/core/x.hy::DOEFF111::same",
            "app/core/x.hy::DOEFF111::same2"
        ]
    );
    for key in ["bare", "empty", "same", "same2"] {
        assert_eq!(violation(&report, &format!("app/core/x.hy::DOEFF111::{}", key))["severity"], "error", "{}", key);
    }
    assert_eq!(violation(&report, "app/core/x.hy::DOEFF111::registered_same")["severity"], "warning");
    let same = violation(&report, "app/core/x.hy::DOEFF111::same");
    assert!(same["explanation"]["reason"].as_str().unwrap().contains("library-callback (called as a plain function by an external library"), "{}", same["explanation"]["reason"]);
    assert!(same["hint"].as_str().unwrap().contains("do not use \"同上\" (\"ditto\")"));
    // defn: if the same-line comment names a kind from the list, "make it a deff"; otherwise "make it a defk".
    assert!(violation(&report, "app/core/x.hy::DOEFF110::main")["hint"].as_str().unwrap().starts_with("Make it a deff (reason library-callback"));
    assert!(violation(&report, "app/core/x.hy::DOEFF110::helper")["hint"].as_str().unwrap().starts_with("Make it a defk"));
}

#[test]
fn tests_are_deftest_only_in_the_configured_test_places() {
    let dir = tempfile::TempDir::new().unwrap();
    std::fs::write(
        dir.path().join("pyproject.toml"),
        "[tool.doeff-linter]\nenable = [\"DOEFF118\"]\n[tool.doeff-linter.definitions]\ntest_paths = [\"**/tests/**\", \"test_*.hy\"]\n[tool.doeff-linter.registry]\nfiles = [\"known.txt\"]\n",
    )
    .unwrap();
    std::fs::write(dir.path().join("known.txt"), "app/tests/t.hy::DOEFF118::test_old\n").unwrap();
    let write = |rel: &str, text: &str| {
        let path = dir.path().join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    };
    write(
        "app/tests/t.hy",
        "(defn test-a [] 1)\n(deff test_b [] 1)\n(defk test-c [] 1)\n(setv test-d (fn [] 1))\n(defn test-old [] 1)\n(defn helper [] 1)\n(deftest test-good [] 1)\n(setv test-value 3)\n",
    );
    write("app/core/test_top.hy", "(defn test-e [] 1)\n");
    write("app/core/logic.hy", "(defn test-f [] 1)\n");
    let (code, report) = editor(dir.path());
    assert_eq!(
        keys(&report, "DOEFF118"),
        vec![
            "app/core/test_top.hy::DOEFF118::test_e",
            "app/tests/t.hy::DOEFF118::test_a",
            "app/tests/t.hy::DOEFF118::test_b",
            "app/tests/t.hy::DOEFF118::test_c",
            "app/tests/t.hy::DOEFF118::test_d",
            "app/tests/t.hy::DOEFF118::test_old"
        ]
    );
    assert_eq!(violation(&report, "app/tests/t.hy::DOEFF118::test_a")["severity"], "error");
    assert_eq!(violation(&report, "app/tests/t.hy::DOEFF118::test_old")["severity"], "warning");
    assert_eq!(violation(&report, "app/tests/t.hy::DOEFF118::test_d")["explanation"]["subject"], "definition test_d (fn) — a function in a test location whose name starts with test");
    assert!(violation(&report, "app/tests/t.hy::DOEFF118::test_a")["hint"].as_str().unwrap().starts_with("Make it a deftest"));
    assert_eq!(code, 1);
}

/// The DOEFF119 repo (population of the definition rules = app, with a registry of known breaches).
fn class_repo(files: &[(&str, &str)], registry: &str) -> tempfile::TempDir {
    let dir = tempfile::TempDir::new().unwrap();
    std::fs::write(
        dir.path().join("pyproject.toml"),
        "[tool.doeff-linter]\nenable = [\"DOEFF119\"]\n[tool.doeff-linter.definitions]\npaths = [\"app\"]\n[tool.doeff-linter.registry]\nfiles = [\"known.txt\"]\n",
    )
    .unwrap();
    std::fs::write(dir.path().join("known.txt"), registry).unwrap();
    for (rel, text) in files {
        let path = dir.path().join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
    dir
}

#[test]
fn classes_are_judged_by_what_their_methods_touch_not_by_name() {
    let source = r#"(import httpx)
(import threading)
(import doeff [EffectBase])
(import app.base [Local])
(defclass [(dataclass :frozen True)] Point2D []
  (#^ float x)
  (#^ float y)
  (defn norm [self] (+ (* self.x self.x) (* self.y self.y)))
  (defn add [self other] (Point2D (+ self.x other.x) (+ self.y other.y))))
(defclass [(dataclass :frozen True)] Row []
  (#^ str key)
  (defn __post_init__ [self] (assert self.key)))
(defclass Client []
  (defn __init__ [self] (setv self.http (httpx.Client)))
  (defn fetch [self url] (.get self.http url)))
(defclass Poller []
  (defn __init__ [self] (setv self.lock (threading.Lock))))
(defclass Counter []
  (defn __init__ [self] (setv self.n 0 self.seen []))
  (defn bump [self] (+= self.n 1))
  (defn note [self x] (.append self.seen x)))
(defclass Gone [Exception])
(defclass Put [EffectBase] (defn run [self] (setv self.x 1)))
(defclass Child [Local] (defn step [self] (setv self.y 2)))
(defclass Known [] (defn tick [self] (setv self.t 1)))
"#;
    let dir = class_repo(&[("app/core/shapes.hy", source), ("app/base.hy", "(defclass Local [])\n")], "app/core/shapes.hy::DOEFF119::Known\n");
    let (code, report) = editor(dir.path());
    let found: std::collections::BTreeMap<String, String> = report["violations"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|v| v["rule"] == "DOEFF119" && v["path"].as_str().unwrap().ends_with("shapes.hy"))
        .map(|v| (v["key"].as_str().unwrap().rsplit("::").next().unwrap().to_string(), v["severity"].as_str().unwrap().to_string()))
        .collect();
    // Value classes (Point2D), exceptions, and external-library bases (EffectBase) do not appear. Fields only (Row — only __post_init__ validation) is info.
    // Touching raw side effects (Client's method, Poller's field initial value) is error; rewriting self's fields (Counter, and Child whose base is inside the repo) is warning.
    let expected: std::collections::BTreeMap<String, String> = [
        ("Row", "info"),
        ("Client", "error"),
        ("Poller", "error"),
        ("Counter", "warning"),
        ("Child", "warning"),
        ("Known", "info"),
    ]
    .iter()
    .map(|(k, v)| (k.to_string(), v.to_string()))
    .collect();
    assert_eq!(found, expected);
    assert_eq!(code, 1);
    let client = violation(&report, "app/core/shapes.hy::DOEFF119::Client");
    assert!(client["explanation"]["subject"].as_str().unwrap().contains("a class that touches the outside world (evidence "), "{}", client["explanation"]["subject"]);
    assert!(client["explanation"]["subject"].as_str().unwrap().contains("httpx.Client"));
    assert!(client["hint"].as_str().unwrap().contains("(session val …)"));
    let counter = violation(&report, "app/core/shapes.hy::DOEFF119::Counter");
    assert!(counter["explanation"]["subject"].as_str().unwrap().contains("bump: self.n"), "{}", counter["explanation"]["subject"]);
    assert!(counter["explanation"]["subject"].as_str().unwrap().contains("note: self.seen"));
    assert!(counter["hint"].as_str().unwrap().starts_with("Values are defrecord (immutable), behavior is pure functions that return new values"));
    assert!(violation(&report, "app/core/shapes.hy::DOEFF119::Row")["hint"].as_str().unwrap().starts_with("Make it a defrecord"));
    assert_eq!(violation(&report, "app/core/shapes.hy::DOEFF119::Known")["registered"], true);
}

#[test]
fn json_value_is_allowed_only_in_parsers_and_listed_foundation_modules() {
    let files = [
        // core Hy — import and annotations (#^). Words in a docstring are not counted.
        (
            "app/billing/core/decide.hy",
            "(import doeff_hy.wire [JsonValue])\n(defk decide [#^ JsonValue payload] {:pre [] :post []}\n  \"Receives a JsonValue and decides\"\n  (get payload \"k\"))\n",
        ),
        // Words inside a type alias string are also counted (1 name + 2 words in the string = 3 places, all on line 3).
        (
            "app/billing/protocol/shape.py",
            "from typing import TypeAlias\n\nJsonValue: TypeAlias = \"dict[str, JsonValue] | list[JsonValue] | str | int | float | bool | None\"\n",
        ),
        // JsonObject (dict[str, JsonValue]) is the same loophole — in a string annotation and inside Hy #( … ).
        ("app/billing/core/obj.py", "def read(payload: \"JsonObject\") -> int:\n    return 1\n"),
        ("app/billing/intent/body.hy", "(setv Body (get dict #(str JsonObject)))\n"),
        // Mentions only in strings, comments, and docstrings are not counted.
        ("app/billing/core/doc_only.hy", ";; JsonValue is not used\n(defk f [x] \"Takes a typed value, not JsonValue\" x)\n"),
        ("app/billing/core/doc_only.py", "\"\"\"Only talks about JsonValue.\"\"\"\n# JsonValue\ndef f(x: int) -> int:\n    \"\"\"Does not write JsonObject\"\"\"\n    return x\n"),
        // In :wire-modules and in the foundation layer -> allowed. Even in foundation, not allowed if it is not in :wire-modules.
        ("app/foundation/records_client.hy", "(import doeff_hy.wire [JsonValue])\n(defk send [#^ JsonValue body] body)\n"),
        ("app/foundation/other.py", "from doeff_hy.wire import JsonValue\n"),
        // Matches a :wire-modules pattern but outside foundation -> not allowed (the reason goes in the explanation).
        ("app/billing/protocol/wire_codec.hy", "(import doeff_hy.wire [JsonValue])\n"),
        // The built-in generic resolver (a module spelling ending in doeff_records._wire) is allowed wherever it is placed.
        ("vendor/doeff_records/_wire.hy", "(setv JsonValue object)\n"),
        // Below a hidden dir is outside the population.
        (".venv/lib/x.py", "JsonValue = dict\n"),
        // Known ones listed in the registry get registered_severity (info in this config).
        ("app/billing/core/known.hy", "(setv x (: payload JsonValue))\n"),
    ];
    let dir = json_value_repo(&files, "app/billing/core/known.hy::DOEFF120\n");
    let (code, report) = editor(dir.path());
    assert_eq!(code, 1, "{}", report);
    assert_eq!(
        keys(&report, "DOEFF120"),
        vec![
            "app/billing/core/decide.hy::DOEFF120",
            "app/billing/core/known.hy::DOEFF120",
            "app/billing/core/obj.py::DOEFF120",
            "app/billing/intent/body.hy::DOEFF120",
            "app/billing/protocol/shape.py::DOEFF120",
            "app/billing/protocol/wire_codec.hy::DOEFF120",
            "app/foundation/other.py::DOEFF120",
        ]
    );
    // One per module; the position is the first use; the count and other lines go in the explanation.
    let decide = violation(&report, "app/billing/core/decide.hy::DOEFF120");
    assert_eq!(decide["severity"], "error");
    assert_eq!(decide["range"]["start"], serde_json::json!({"line": 0, "character": 23}));
    assert_eq!(decide["explanation"]["subject"], "module app.billing.core.decide — JsonValue used in 2 places (first on line 1, others on lines 2)");
    assert!(decide["explanation"]["reason"].as_str().unwrap().ends_with("This module is not in :wire-modules."), "{}", decide["explanation"]["reason"]);
    assert!(decide["hint"].as_str().unwrap().starts_with("Turn the JSON shape into a type with defwire"), "{}", decide["hint"]);
    let shape = violation(&report, "app/billing/protocol/shape.py::DOEFF120");
    assert_eq!(shape["severity"], "error");
    assert_eq!(shape["explanation"]["subject"], "module app.billing.protocol.shape — JsonValue used in 3 places (all on line 3)");
    assert_eq!(violation(&report, "app/billing/core/obj.py::DOEFF120")["explanation"]["subject"], "module app.billing.core.obj — JsonObject used in 1 place (line 1)");
    let listed = violation(&report, "app/billing/protocol/wire_codec.hy::DOEFF120");
    assert_eq!(listed["severity"], "error");
    assert!(
        listed["explanation"]["reason"].as_str().unwrap().contains("matches app.billing.protocol.wire_* in :wire-modules but is not in the foundation layer (app/foundation/), so it is not allowed"),
        "{}",
        listed["explanation"]["reason"]
    );
    assert!(listed["hint"].as_str().unwrap().starts_with("Move the sending and receiving itself into a module under app/foundation/"), "{}", listed["hint"]);
    let known = violation(&report, "app/billing/core/known.hy::DOEFF120");
    assert_eq!(known["severity"], "info");
    assert_eq!(known["registered"], true);

    // A pre-save single file (stdin) gets the same judgment. An allowed module produces nothing.
    let (_, stdout, stderr) = run(dir.path(), &["--output-format", "editor-json", "--no-log", "--stdin", "--path", "app/billing/core/decide.hy"], Some(files[0].1));
    let single: Value = serde_json::from_str(&stdout).unwrap_or_else(|e| panic!("{}: {}", e, stderr));
    assert_eq!(keys(&single, "DOEFF120"), vec!["app/billing/core/decide.hy::DOEFF120"]);
    let (_, stdout, _) = run(dir.path(), &["--output-format", "editor-json", "--no-log", "--stdin", "--path", "app/foundation/records_client.hy"], Some(files[6].1));
    let allowed: Value = serde_json::from_str(&stdout).unwrap();
    assert!(keys(&allowed, "DOEFF120").is_empty(), "{}", allowed);
}

/// The repo for the smell rules (DOEFF121 to 125) — layers core and protocol, the population of the definition rules, the smell settings, and a registry.
fn smell_repo(files: &[(&str, &str)], extra: &str, registry: &str) -> tempfile::TempDir {
    let dir = tempfile::TempDir::new().unwrap();
    let config = format!(
        r#"
[tool.doeff-linter]
enable = ["DOEFF121", "DOEFF122", "DOEFF123", "DOEFF124", "DOEFF125"]
[tool.doeff-linter.layers]
order = ["core", "protocol"]
paths = {{ core = "app/core", protocol = "app/protocol" }}
[tool.doeff-linter.definitions]
paths = ["app"]
[tool.doeff-linter.smells]
shape_check_layers = ["core"]
[tool.doeff-linter.registry]
files = ["known.txt"]
{extra}
"#
    );
    std::fs::write(dir.path().join("pyproject.toml"), config).unwrap();
    std::fs::write(dir.path().join("known.txt"), registry).unwrap();
    for (rel, text) in files {
        let path = dir.path().join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
    dir
}

/// A shrunk form of decide-tag (agora-controllers controllers/kanban/core/tag_judgment.hy) — it has all 5 smells.
const DECIDE_TAG: &str = r#"(val MODULE-TAGS {:context "kanban" :role "judgment"})
(import app.core.rules [Refusal TagsAccepted])
(defk decide-tag [intent board]
  {:tags {:context "kanban" :role "judgment"}}
  (val payload intent.payload)
  (val subject (.get payload "subject"))
  (when (not (and (isinstance subject str) (!= subject "")))
    (<- bad-subject WritePlan (rejected "payload-invalid: subject"))
    (return bad-subject))
  (<- add-said (| TagsAccepted Refusal) (tags-verdict (.get payload "add")))
  (match add-said
    (Refusal) (do (<- add-refused WritePlan (rejected (+ add-said.reason ": " add-said.detail)))
                  (return add-refused))
    (TagsAccepted) None)
  (var writes #())
  (for [word add-said.words]
    (:= writes (+ writes #((AttachTag :tag word)))))
  (WritePlan :writes writes))
"#;

#[test]
fn smells_are_found_in_business_code_with_failure_types_from_declarations() {
    let rules = "(defrecord Refusal \"Refusal\" {:failure True} #^ str reason #^ str detail)\n(defrecord TagsAccepted #^ tuple words)\n";
    let files = [("app/core/rules.hy", rules), ("app/core/tag_judgment.hy", DECIDE_TAG), ("app/protocol/tags.hy", DECIDE_TAG)];
    let dir = smell_repo(&files, "", "");
    let (code, report) = editor(dir.path());
    // DOEFF121 is only for files in the judgment layer (core). DOEFF122 to 125 are for all business files.
    assert_eq!(keys(&report, "DOEFF121"), vec!["app/core/tag_judgment.hy::DOEFF121::decide_tag::subject"]);
    assert_eq!(
        keys(&report, "DOEFF122"),
        vec!["app/core/tag_judgment.hy::DOEFF122::decide_tag::add_said", "app/protocol/tags.hy::DOEFF122::decide_tag::add_said"]
    );
    assert_eq!(
        keys(&report, "DOEFF123"),
        vec![
            "app/core/tag_judgment.hy::DOEFF123::decide_tag::add_refused",
            "app/core/tag_judgment.hy::DOEFF123::decide_tag::bad_subject",
            "app/protocol/tags.hy::DOEFF123::decide_tag::add_refused",
            "app/protocol/tags.hy::DOEFF123::decide_tag::bad_subject"
        ]
    );
    assert_eq!(keys(&report, "DOEFF124").len(), 2);
    assert_eq!(keys(&report, "DOEFF125"), vec!["app/core/tag_judgment.hy::DOEFF125::decide_tag::writes", "app/protocol/tags.hy::DOEFF125::decide_tag::writes"]);
    // The default severity is warning (after Absent / Raise entered the main line — exit code 0). The explanation and the fix.
    assert!(report["violations"].as_array().unwrap().iter().filter(|v| v["rule"].as_str().unwrap().starts_with("DOEFF12")).all(|v| v["severity"] == "warning"));
    assert_eq!(code, 0);
    let rethrow = violation(&report, "app/core/tag_judgment.hy::DOEFF122::decide_tag::add_said");
    assert!(rethrow["explanation"]["subject"].as_str().unwrap().contains("receives the failure type Refusal"), "{}", rethrow["explanation"]["subject"]);
    assert!(rethrow["hint"].as_str().unwrap().contains("(<- (Raise failure-value))"));
    let shape = violation(&report, "app/core/tag_judgment.hy::DOEFF121::decide_tag::subject");
    assert!(shape["hint"].as_str().unwrap().contains("defwire"));
    assert_eq!(shape["range"]["start"]["line"], 5);

    // Without a failure-type declaration DOEFF122 does not appear (it does not hard-code by name).
    let plain = "(defrecord Refusal \"Refusal\" #^ str reason #^ str detail)\n(defrecord TagsAccepted #^ tuple words)\n";
    let dir = smell_repo(&[("app/core/rules.hy", plain), ("app/core/tag_judgment.hy", DECIDE_TAG)], "", "");
    let (_, report) = editor(dir.path());
    assert!(keys(&report, "DOEFF122").is_empty());
    // A defeffect :failure declaration also makes a failure type.
    let effect = "(import app.core.rules [Refusal TagsAccepted])\n(defeffect Check \"Check\" {:fields [x] :answer (| TagsAccepted Refusal) :failure [Refusal]})\n";
    let dir = smell_repo(&[("app/core/rules.hy", plain), ("app/core/effects.hy", effect), ("app/core/tag_judgment.hy", DECIDE_TAG)], "", "");
    let (_, report) = editor(dir.path());
    assert_eq!(keys(&report, "DOEFF122"), vec!["app/core/tag_judgment.hy::DOEFF122::decide_tag::add_said"]);
    // If a type with the same name is in another module, only the declared one is a failure type (webapp's Refusal has no declaration).
    let webapp = DECIDE_TAG.replace("(import app.core.rules [Refusal TagsAccepted])", "(import app.webapp.model [Refusal TagsAccepted])");
    let dir = smell_repo(
        &[("app/core/rules.hy", rules), ("app/webapp/model.hy", plain), ("app/core/tag_judgment.hy", DECIDE_TAG), ("app/core/webapp_tag.hy", &webapp)],
        "",
        "",
    );
    let (_, report) = editor(dir.path());
    assert_eq!(keys(&report, "DOEFF122"), vec!["app/core/tag_judgment.hy::DOEFF122::decide_tag::add_said"]);

    // Ones listed in the registry are info, new ones are warning. Config severity can lower them to info.
    let dir = smell_repo(&files, "", "app/core/tag_judgment.hy::DOEFF125::decide_tag::writes\n");
    let (code, report) = editor(dir.path());
    assert_eq!(violation(&report, "app/core/tag_judgment.hy::DOEFF125::decide_tag::writes")["severity"], "info");
    assert_eq!(violation(&report, "app/protocol/tags.hy::DOEFF125::decide_tag::writes")["severity"], "warning");
    assert_eq!(code, 0);
    let lower = "[tool.doeff-linter.rules.DOEFF125]\nseverity = \"info\"\n";
    let dir = smell_repo(&files, lower, "");
    let (_, report) = editor(dir.path());
    assert_eq!(violation(&report, "app/protocol/tags.hy::DOEFF125::decide_tag::writes")["severity"], "info");
    assert_eq!(violation(&report, "app/protocol/tags.hy::DOEFF124::decide_tag::add_said")["severity"], "warning");
    // An ID that is not a smell rule, and a severity of error, are config errors.
    for bad in ["[tool.doeff-linter.rules.DOEFF101]\nseverity = \"warning\"\n", "[tool.doeff-linter.rules.DOEFF121]\nseverity = \"error\"\n"] {
        let dir = smell_repo(&files, bad, "");
        let (code, _, stderr) = run(dir.path(), &["--output-format", "editor-json", "--no-log"], None);
        assert_eq!(code, 2, "{}", stderr);
    }
    // An unknown layer name is also a config error.
    let dir = smell_repo(&files, "", "");
    let text = std::fs::read_to_string(dir.path().join("pyproject.toml")).unwrap().replace("shape_check_layers = [\"core\"]", "shape_check_layers = [\"ghost\"]");
    std::fs::write(dir.path().join("pyproject.toml"), text).unwrap();
    let (code, _, stderr) = run(dir.path(), &["--output-format", "editor-json", "--no-log"], None);
    assert_eq!(code, 2);
    assert!(stderr.contains("ghost"), "{}", stderr);
}

#[test]
fn smells_have_clean_counterparts_and_run_on_a_single_file() {
    // Judgment of a typed value, a failure emitted with Raise, a comprehension accumulator, a reused name — none of these hit.
    let clean = r#"(defk decide [intent board]
  {:tags {:context "kanban" :role "judgment"}}
  (<- said (| TagsAccepted Refusal) (tags-verdict intent.add))
  (match said
    (Refusal) (<- (Raise said))
    (TagsAccepted) None)
  (<- plan WritePlan (build said))
  (log plan)
  (val writes (tuple (lfor word said.words (AttachTag :tag word))))
  (return plan))
"#;
    let rules = "(defrecord Refusal {:failure True} #^ str reason)\n";
    let dir = smell_repo(&[("app/core/rules.hy", rules), ("app/core/clean.hy", clean)], "", "");
    let (_, report) = editor(dir.path());
    assert!(report["violations"].as_array().unwrap().iter().all(|v| !v["rule"].as_str().unwrap().starts_with("DOEFF12")), "{}", report["violations"]);
    // A single-file run (an editor save) also reads the failure types from the repo declaration.
    let (_, stdout, stderr) = run(dir.path(), &["--output-format", "editor-json", "--no-log", "--stdin", "--path", "app/core/clean.hy"], Some(DECIDE_TAG));
    let report: Value = serde_json::from_str(&stdout).unwrap_or_else(|e| panic!("{}: {}\n{}", e, stdout, stderr));
    assert_eq!(keys(&report, "DOEFF122"), vec!["app/core/clean.hy::DOEFF122::decide_tag::add_said"]);
    assert_eq!(keys(&report, "DOEFF121"), vec!["app/core/clean.hy::DOEFF121::decide_tag::subject"]);
}

/// A bare defk call placed in a field whose declared type names Program in a defrecord of another file is not picked up (a field that carries a Program).
/// A bare call placed in a dict field of the same type is an error as before (fact: :prepare of start-records-server in doeff-records).
#[test]
fn defk_called_bare_into_a_program_field_of_a_record_is_not_an_answer() {
    let dir = tempfile::TempDir::new().unwrap();
    std::fs::write(
        dir.path().join("pyproject.toml"),
        "[tool.doeff-linter]\nenable = [\"DOEFF126\"]\n[tool.doeff-linter.definitions]\npaths = [\"app\"]\n",
    )
    .unwrap();
    let files = [
        (
            "app/core/serving.hy",
            "(defrecord Serving\n  \"Settings\"\n  (#^ (| Program EffectBase) prepare)\n  (#^ dict rows))\n(defk ready [h] {:tags {:context \"c\" :role \"program\"}} h)\n",
        ),
        (
            "app/core/shell.hy",
            concat!(
                "(import app.core.serving [Serving ready])\n",
                "(deff start [h] (Serving :prepare (ready h) :rows {}))  ; defk にできない: test shell\n",
                "(deff wrong [h] (Serving :prepare None :rows (ready h)))  ; defk にできない: test shell\n",
            ),
        ),
    ];
    for (rel, text) in &files {
        let path = dir.path().join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
    let (code, report) = editor(dir.path());
    assert_eq!(keys(&report, "DOEFF126"), vec!["app/core/shell.hy::DOEFF126::wrong::ready"], "{}", report);
    assert_eq!(code, 1);
}

#[test]
fn defk_called_bare_is_an_error_and_program_positions_are_not() {
    // Fact (#798): latest-by-ref, converted to a defk, was being called bare by a deff and by tests — a Program flowed through as a value.
    let dir = tempfile::TempDir::new().unwrap();
    std::fs::write(
        dir.path().join("pyproject.toml"),
        "[tool.doeff-linter]\nenable = [\"DOEFF126\"]\n[tool.doeff-linter.definitions]\npaths = [\"app\"]\ntest_paths = [\"**/tests/**\"]\n[tool.doeff-linter.registry]\nfiles = [\"known.txt\"]\n",
    )
    .unwrap();
    std::fs::write(dir.path().join("known.txt"), "app/core/texts.hy::DOEFF126::expected_inputs::latest_by_ref\n").unwrap();
    let files = [
        ("app/core/reads.hy", "(defk latest-by-ref [ref] {:tags {:context \"c\" :role \"program\"}} ref)\n(deff plain [x] x)\n"),
        (
            "app/core/texts.hy",
            concat!(
                "(import app.core.reads [latest-by-ref plain])\n",
                "(deff text-at [ref] (.get (latest-by-ref ref) \"text\"))  ; defk にできない: test value\n",
                "(deff expected-inputs [ref] (tuple (latest-by-ref ref)))  ; defk にできない: test value\n",
                "(deff runner [ref] (run-on (latest-by-ref ref)))  ; defk にできない: takes a Program and runs it\n",
                "(defk good [ref] (<- row (latest-by-ref ref)) (return (plain row)))\n",
            ),
        ),
        ("app/core/tests/test_reads.hy", "(import app.core.reads [latest-by-ref])\n(deftest test-reads (<- row (latest-by-ref 1)) (assert (= (latest-by-ref 1) row)))\n"),
    ];
    for (rel, text) in &files {
        let path = dir.path().join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
    let (code, report) = editor(dir.path());
    assert_eq!(
        keys(&report, "DOEFF126"),
        vec![
            "app/core/tests/test_reads.hy::DOEFF126::test_reads::latest_by_ref",
            "app/core/texts.hy::DOEFF126::expected_inputs::latest_by_ref",
            "app/core/texts.hy::DOEFF126::text_at::latest_by_ref"
        ]
    );
    // A new bare call is an error, and one listed in the registry is a warning. A bare call to a plain (non-defk) is not picked up.
    assert_eq!(violation(&report, "app/core/texts.hy::DOEFF126::text_at::latest_by_ref")["severity"], "error");
    assert_eq!(violation(&report, "app/core/texts.hy::DOEFF126::expected_inputs::latest_by_ref")["severity"], "warning");
    assert_eq!(code, 1);
    let bare = violation(&report, "app/core/texts.hy::DOEFF126::text_at::latest_by_ref");
    assert_eq!(bare["explanation"]["subject"], "definition text_at (deff) calls defk latest-by-ref bare");
    assert!(bare["hint"].as_str().unwrap().starts_with("Bind it with (<- x (f …))"));
    assert_eq!(bare["range"]["start"]["line"], 1);
    // A single-file run (an editor save) also knows the repo's defks.
    let (_, stdout, stderr) = run(dir.path(), &["--output-format", "editor-json", "--no-log", "--stdin", "--path", "app/core/texts.hy"], Some("(import app.core.reads [latest-by-ref])\n(deff fresh [r] (len (latest-by-ref r)))\n"));
    let single: Value = serde_json::from_str(&stdout).unwrap_or_else(|e| panic!("{}: {}\n{}", e, stdout, stderr));
    assert_eq!(keys(&single, "DOEFF126"), vec!["app/core/texts.hy::DOEFF126::fresh::latest_by_ref"]);
}

#[test]
fn a_function_argument_called_bare_across_files_is_found_at_the_callee() {
    // Fact (#798, agora L1550): rows-by-text called its argument field-of bare, and the caller passed an fnk there — the index was always empty.
    let dir = tempfile::TempDir::new().unwrap();
    std::fs::write(dir.path().join("pyproject.toml"), "[tool.doeff-linter]\nenable = [\"DOEFF126\"]\n[tool.doeff-linter.definitions]\npaths = [\"app\"]\n").unwrap();
    let files = [
        ("app/core/index.hy", "(defk payload-of [row] row)\n(defk rows-by-text [rows field-of]\n  (for [row rows] (setv value (field-of row)) (when (isinstance value str) (print value)))\n  rows)\n(defk rows-safe [rows field-of] (<- v (field-of (get rows 0))) (return v))\n"),
        ("app/core/tags.hy", "(import app.core.index [rows-by-text rows-safe payload-of])\n(defk tag-rows-of [tags] (! (rows-by-text tags (fnk [row] (<- p (payload-of row)) (.get p \"subject\")))))\n(defk calm [tags] (! (rows-safe tags payload-of)))\n(defk plain [tags] (! (rows-by-text tags (fn [row] row))))\n"),
    ];
    for (rel, text) in &files {
        let path = dir.path().join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
    let (code, report) = editor(dir.path());
    // Only the bare call to the callee rows-by-text is a violation (rows-safe takes it with (<- …); callers passing an fn are not followed).
    assert_eq!(keys(&report, "DOEFF126"), vec!["app/core/index.hy::DOEFF126::rows_by_text::field_of"]);
    assert_eq!(code, 1);
    let found = violation(&report, "app/core/index.hy::DOEFF126::rows_by_text::field_of");
    assert!(found["explanation"]["subject"].as_str().unwrap().contains("caller app/core/tags.hy in tag_rows_of passes fnk there"), "{}", found["explanation"]["subject"]);
    assert_eq!(found["range"]["start"]["line"], 2);
}

#[test]
fn effects_disagreeing_with_inference_are_warnings_at_the_call_and_the_declaration() {
    // #849: drop the "mismatch between declaration and inference" label on the heading, and show it at the violating place (the call that fired, the name inside :effects).
    let dir = tempfile::TempDir::new().unwrap();
    std::fs::write(
        dir.path().join("pyproject.toml"),
        "[tool.doeff-linter]\nenable = [\"DOEFF127\"]\n[tool.doeff-linter.definitions]\npaths = [\"app\"]\n",
    )
    .unwrap();
    let files = [
        (
            "app/intent/rows.hy",
            "(defrecord Row \"Row\" (#^ str id))\n(defeffect ReadRow \"Read\" {:fields [(: id str)] :answer Row :tags {:context \"c\" :role \"intent\"}})\n(defeffect PutRow \"Write\" {:fields [(: row Row)] :answer bool :tags {:context \"c\" :role \"intent\"}})\n",
        ),
        (
            "app/core/flow.hy",
            concat!(
                "(import app.intent.rows [ReadRow PutRow Row])\n",
                "(import doeff_core_effects [Delay])\n",
                "(defk fetch [id] {:pre [(: id str)] :post [(: % Row)] :effects [ReadRow]} (<- row (ReadRow id)) row)\n",
                "(defk store [id] {:pre [(: id str)] :post [(: % bool)] :effects [PutRow Delay]} (val row (! (fetch id))) (<- ok (PutRow row)) ok)\n",
                "(defk quiet [id] {:pre [(: id str)] :post [(: % Row)]} (<- row (ReadRow id)) row)\n",
                "(defk waits [s] {:pre [(: s int)] :post [(: % int)] :effects [Delay]} (<- (Delay s)) s)\n",
            ),
        ),
    ];
    for (rel, text) in &files {
        let path = dir.path().join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
    let (_, report) = editor(dir.path());
    // quiet with no declaration, fetch that matches, and waits where the outside effect Delay matches do not appear.
    assert_eq!(keys(&report, "DOEFF127"), vec!["app/core/flow.hy::DOEFF127::store::Delay", "app/core/flow.hy::DOEFF127::store::ReadRow"]);
    let undeclared = violation(&report, "app/core/flow.hy::DOEFF127::store::ReadRow");
    assert_eq!(undeclared["severity"], "warning");
    assert_eq!(undeclared["range"]["start"]["line"], 3);
    assert!(undeclared["message"].as_str().unwrap().contains("goes through fetch and raises effect ReadRow, which is not in :effects"), "{}", undeclared);
    assert_eq!(undeclared["explanation"]["subject"], "defk store raises effect ReadRow via fetch");
    let unused = violation(&report, "app/core/flow.hy::DOEFF127::store::Delay");
    assert!(unused["message"].as_str().unwrap().contains("lists Delay in :effects but does not raise it"));
}

#[test]
fn an_unreadable_hy_file_is_reported_to_the_editor_and_the_hook() {
    // A violation of an unreadable file is not silently emptied — it appears as a DOEFF128 error regardless of the list of enabled rules (here only DOEFF104).
    let files = [
        ("app/core/broken.hy", "(val MODULE-TAGS {:context \"c\" :role \"judgment\"})\n(defk f [x]\n  (print \"no end)\n"),
        ("app/core/fine.hy", "(val MODULE-TAGS {:context \"c\" :role \"judgment\"})\n(defk g [xs] (print f\"{(.join \"; \" xs)}\"))\n"),
    ];
    let dir = repo(&files, "");
    let (code, report) = editor(dir.path());
    assert_eq!(keys(&report, "DOEFF128"), vec!["app/core/broken.hy::DOEFF128"]);
    let broken = violation(&report, "app/core/broken.hy::DOEFF128");
    assert_eq!(broken["severity"], "error");
    assert_eq!(broken["range"]["start"]["line"], 1);
    assert!(broken["message"].as_str().unwrap().contains("cannot read"), "{}", broken["message"]);
    assert_eq!(code, 1);
    // The same in a pre-save single-file run.
    let (_, stdout, _) = run(dir.path(), &["--output-format", "editor-json", "--no-log", "--stdin", "--path", "app/core/broken.hy"], Some(files[0].1));
    let single: Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(keys(&single, "DOEFF128"), vec!["app/core/broken.hy::DOEFF128"]);
    // It also appears in the agent hook notice.
    let hook_input = format!("{{\"workspace_roots\": [\"{}\"]}}", dir.path().display());
    let (_, stdout, stderr) = run(dir.path(), &["--hook", "--no-log"], Some(&hook_input));
    assert!(stdout.contains("DOEFF128"), "{}\n{}", stdout, stderr);
}

/// A temporary repo with the DOEFF142 declaration (:handler-arguments) added to architecture.hy (the test for decision C's failure case).
fn handler_argument_repo(source: &str) -> tempfile::TempDir {
    let files = [("app/billing/protocol/answer.hy", tags("billing", "protocol") + source)];
    let dir = world_repo_with(&files, "", "[\"DOEFF142\"]");
    let arch_path = dir.path().join("architecture.hy");
    let declarations = ":foundation foundation\n  :handler-arguments {:files [\"app/**/*.hy\"] :store-names [\"store\"] \
                        :store-suffixes [\"-store\"] :keep-mark \"handler-state-kept:\" :value-types []}";
    let text = std::fs::read_to_string(&arch_path).unwrap().replace(":foundation foundation", declarations);
    std::fs::write(&arch_path, text).unwrap();
    dir
}

/// DOEFF142: red if a defhandler argument takes a client or a mutable store (firing example). A handler taking a frozen record setting, and
/// a handler with a keep-reason comment (:keep-mark), do not fire (silent examples).
#[test]
fn handler_arguments_that_hold_a_client_or_a_store_are_red() {
    let firing = "(import httpx)\n\
                  (defhandler charge-reads [#^ httpx.AsyncClient client store]\n  (Charge [amount] (resume amount)))\n";
    let dir = handler_argument_repo(firing);
    let (_, report) = editor(dir.path());
    let hits = keys(&report, "DOEFF142");
    assert_eq!(hits.len(), 2, "two: a client and a name store: {:?}\n{}", hits, report);
    assert!(hits.iter().all(|k| k.starts_with("app/billing/protocol/answer.hy::DOEFF142::charge-reads::")), "{:?}", hits);
    assert_eq!(violation(&report, &hits[0])["severity"], "error");

    let quiet = "(require doeff-hy.record [defrecord])\n\
                 (defrecord ChargeSettings \"Billing settings\" (#^ str currency))\n\
                 (defhandler charge-reads [#^ ChargeSettings settings]\n  (Charge [amount] (resume amount)))\n\
                 (defhandler kept-reads [store]\n  ;; handler-state-kept: a record box passed only by the test rig (not in the production assembly)\n  (Charge [amount] (resume amount)))\n";
    let dir = handler_argument_repo(quiet);
    let (_, report) = editor(dir.path());
    assert!(keys(&report, "DOEFF142").is_empty(), "{:?}\n{}", keys(&report, "DOEFF142"), report);
}

/// A repo that removes the definition-writing rules with the layer declaration's :exempt. architecture.hy is placed in the package dir, and the src module is
/// named (the same form as the module at macro-expansion time in doeff-hy). If declaration is None, no declaration is placed.
fn exempt_repo(declaration: Option<&str>) -> tempfile::TempDir {
    let dir = tempfile::TempDir::new().unwrap();
    std::fs::create_dir_all(dir.path().join(".git")).unwrap();
    let mut files: Vec<(&str, &str)> = vec![
        ("pyproject.toml", "[tool.doeff-linter]\nenable = [\"DOEFF110\"]\n[tool.doeff-linter.definitions]\npaths = [\"pkg/src/app\"]\n"),
        ("pkg/src/app/__init__.py", ""),
        ("pkg/src/app/expand.hy", EXPAND_HY),
        ("pkg/src/app/runtime.hy", "(val MODULE-TAGS {:context \"app\" :role \"judgment\"})\n(defn decide [x] x)\n"),
    ];
    if let Some(text) = declaration {
        files.push(("pkg/architecture.hy", text));
    }
    for (rel, text) in files {
        let path = dir.path().join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
    dir
}

/// The exempted module: it has a defn (helper) that a macro body calls at expansion time.
const EXPAND_HY: &str = "(val MODULE-TAGS {:context \"app\" :role \"macro\"})\n(defn helper [form] form)\n(defmacro m [form] (helper form))\n";

/// A declaration that exempts DOEFF110 with a reason by naming the module at macro-expansion time. REASON is replaced to also make a declaration with no reason.
const EXEMPT_DECLARATION: &str = "(defarchitecture pkg\n  :root \"app\"\n  :layers [(layer macro\n             :summary \"called at macro-expansion time\"\n             :knows \"Hy forms\"\n             :does-not-know \"doeff Programs\"\n             :modules [app.expand]\n             :exempt [(rule DOEFF110 \"REASON\")])])\n";

#[test]
fn a_layer_exemption_drops_the_definition_rule_only_for_the_named_module() {
    let declared = EXEMPT_DECLARATION.replace("REASON", "called as a Python function at macro-expansion time — cannot return a Program");
    let dir = exempt_repo(Some(&declared));
    // Whole run: the defn of the named module (app.expand) is exempted, and the defn of a module that is not named still fires as before.
    let (_, whole) = editor(dir.path());
    assert_eq!(keys(&whole, "DOEFF110"), vec!["pkg/src/app/runtime.hy::DOEFF110::decide"], "{}", whole);
    // A single-file run (the child of the editor and commit hooks) exempts at the same single point.
    let source = std::fs::read_to_string(dir.path().join("pkg/src/app/expand.hy")).unwrap();
    let (_, stdout, stderr) =
        run(dir.path(), &["--output-format", "editor-json", "--no-log", "--stdin", "--path", "pkg/src/app/expand.hy"], Some(&source));
    let single: Value = serde_json::from_str(&stdout).unwrap_or_else(|e| panic!("not JSON ({}): {}\n{}", e, stdout, stderr));
    assert!(keys(&single, "DOEFF110").is_empty(), "{}", single);
}

#[test]
fn an_exempted_module_still_names_a_defn_that_no_macro_reaches() {
    // Failure case (a watch for decision 2 of #2877): if a runtime-time defn that no defmacro of the package reaches is added to the exempted module,
    // it fires even though it is exempted (with the reason sentence). The same in a single-file run.
    let declared = EXEMPT_DECLARATION.replace("REASON", "called as a Python function at macro-expansion time — cannot return a Program");
    let dir = exempt_repo(Some(&declared));
    let with_runtime = format!("{}(defn thaw [x] x)\n", EXPAND_HY);
    std::fs::write(dir.path().join("pkg/src/app/expand.hy"), &with_runtime).unwrap();
    let (_, whole) = editor(dir.path());
    assert_eq!(
        keys(&whole, "DOEFF110"),
        vec!["pkg/src/app/expand.hy::DOEFF110::thaw", "pkg/src/app/runtime.hy::DOEFF110::decide"],
        "{}",
        whole
    );
    let thaw = violation(&whole, "pkg/src/app/expand.hy::DOEFF110::thaw");
    assert!(thaw["message"].as_str().unwrap_or("").contains("no defmacro of the package reaches it"), "{}", thaw);
    let (_, stdout, stderr) =
        run(dir.path(), &["--output-format", "editor-json", "--no-log", "--stdin", "--path", "pkg/src/app/expand.hy"], Some(&with_runtime));
    let single: Value = serde_json::from_str(&stdout).unwrap_or_else(|e| panic!("not JSON ({}): {}\n{}", e, stdout, stderr));
    assert_eq!(keys(&single, "DOEFF110"), vec!["pkg/src/app/expand.hy::DOEFF110::thaw"], "{}", single);
    // A part called by the expanded code (inside a quasiquote of a macro in another file) is also reached as "a function owned by the macro" — it is exempted.
    std::fs::write(
        dir.path().join("pkg/src/app/guards.hy"),
        "(val MODULE-TAGS {:context \"app\" :role \"macro\"})\n(defmacro g [] `(thaw 1))\n",
    )
    .unwrap();
    let (_, reached) = editor(dir.path());
    assert_eq!(keys(&reached, "DOEFF110"), vec!["pkg/src/app/runtime.hy::DOEFF110::decide"], "{}", reached);
}

#[test]
fn without_a_declaration_or_a_reason_the_definition_rule_still_hits() {
    // Failure case 1: without the declaration, the defn of both modules fires.
    let dir = exempt_repo(None);
    let (_, report) = editor(dir.path());
    assert_eq!(
        keys(&report, "DOEFF110"),
        vec!["pkg/src/app/expand.hy::DOEFF110::helper", "pkg/src/app/runtime.hy::DOEFF110::decide"],
        "{}",
        report
    );
    // Failure case 2: an exclusion with no reason is a declaration read error, and exempts nothing (it is not silently made green).
    let reasonless = exempt_repo(Some(&EXEMPT_DECLARATION.replace("REASON", "")));
    let (_, report) = editor(reasonless.path());
    assert_eq!(
        keys(&report, "DOEFF110"),
        vec!["pkg/src/app/expand.hy::DOEFF110::helper", "pkg/src/app/runtime.hy::DOEFF110::decide"],
        "{}",
        report
    );
}
