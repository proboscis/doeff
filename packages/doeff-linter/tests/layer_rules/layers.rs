//! Import direction, forbidden modules, tags, raw side effects and environment words of the layers, the registry, and the forms of the output.

use super::*;

const INTENT_HY: &str = "(val MODULE-TAGS {:context \"billing\" :role \"intent\"})\n(defclass Charge [] \"billing intent\")\n";

#[test]
fn import_direction_bad_and_good_in_hy_and_python() {
    let dir = repo(
        &[
            ("app/intent/charge.hy", INTENT_HY),
            ("app/foundation/io.hy", FOUNDATION_HY),
            (
                "app/core/bad.hy",
                "(import app.foundation.io [send])\n(import app.intent.charge [Charge])\n(val MODULE-TAGS {:context \"billing\" :role \"judgment\"})\n(defn decide [x] x)\n",
            ),
            ("app/core/bad_py.py", "from app.foundation.io import send\nfrom app.intent.charge import Charge\nMODULE_TAGS = {\"context\": \"billing\", \"role\": \"judgment\"}\n"),
            ("app/core/good.hy", "(import app.intent.charge [Charge])\n(val MODULE-TAGS {:context \"billing\" :role \"judgment\"})\n(defn decide [x] x)\n"),
            ("app/entry/main.hy", "(import app.foundation.io [send])\n(import app.core.good [decide])\n(val MODULE-TAGS {:context \"billing\" :role \"entry\"})\n(defn run [] (decide 1))\n"),
        ],
        "",
    );
    let (code, report) = editor(dir.path());
    assert_eq!(code, 1, "{}", report);
    assert_eq!(
        keys(&report, "DOEFF101"),
        vec![
            "app/core/bad.hy::core-imports-only-intent::app.foundation.io.send",
            "app/core/bad_py.py::core-imports-only-intent::app.foundation.io.send",
        ]
    );
    let hy = violation(&report, "app/core/bad.hy::core-imports-only-intent::app.foundation.io.send");
    assert_eq!(hy["law"], "core-imports-only-intent");
    assert_eq!(hy["adr"], "ADR-TEST");
    assert_eq!(hy["severity"], "error");
    assert_eq!(hy["registered"], false);
    // The responsibility-boundary rule is critical by default even without a declaration.
    assert_eq!(hy["level"], "critical");
    // The position is the import symbol send (columns 27 to 31 of line 1).
    assert_eq!(hy["range"]["start"], serde_json::json!({"line": 0, "character": 27}));
    assert_eq!(hy["range"]["end"], serde_json::json!({"line": 0, "character": 31}));
    let py = violation(&report, "app/core/bad_py.py::core-imports-only-intent::app.foundation.io.send");
    assert_eq!(py["range"]["start"], serde_json::json!({"line": 0, "character": 30}));
}

#[test]
fn forbidden_module_and_types_only_layer() {
    let dir = repo(
        &[
            ("app/core/net.hy", "(val MODULE-TAGS {:context \"billing\" :role \"judgment\"})\n(import httpx)\n(import urllib.parse [quote])\n(import urllib.request [urlopen])\n(defn f [] 1)\n"),
            ("app/core/proc.py", "MODULE_TAGS = {\"context\": \"billing\", \"role\": \"judgment\"}\ndef f():\n    import subprocess\n    return subprocess\n"),
            ("app/intent/bad.hy", "(val MODULE-TAGS {:context \"billing\" :role \"intent\"})\n(defclass Charge [])\n(defk decide [x] {:pre [] :post []} x)\n"),
            ("app/intent/bad_py.py", "MODULE_TAGS = {\"context\": \"billing\", \"role\": \"intent\"}\nclass Charge: ...\ndef decide(x):\n    return x\n"),
            ("app/intent/good.hy", INTENT_HY),
        ],
        "",
    );
    let (_, report) = editor(dir.path());
    // Prefix match: urllib.request.urlopen matches urllib.request, and the pure urllib.parse does not.
    assert_eq!(
        keys(&report, "DOEFF102"),
        vec![
            "app/core/net.hy::core-imports-only-intent::httpx",
            "app/core/net.hy::core-imports-only-intent::urllib.request",
            "app/core/proc.py::core-imports-only-intent::subprocess",
        ]
    );
    // For a layer without laws (intent), the <rule> field of the key is the rule ID.
    assert_eq!(keys(&report, "DOEFF103"), vec!["app/intent/bad.hy::DOEFF103::definitions", "app/intent/bad_py.py::DOEFF103::definitions"]);
    let intent = violation(&report, "app/intent/bad.hy::DOEFF103::definitions");
    assert_eq!(intent["law"], Value::Null);
    assert_eq!(intent["range"]["start"]["line"], 2);
}

#[test]
fn tags_are_declared_and_roles_match_the_layer() {
    let dir = repo(
        &[
            // The definition has no tag, and the module head has no tag either.
            ("app/core/untagged.hy", "(defn decide [x] x)\n(defk plan [x] {:pre [] :post []} x)\n"),
            // A Python module that claims nothing.
            ("app/core/untagged_py.py", "def decide(x):\n    return x\n"),
            // Claims only by the definition's :tags (no module-head tag needed) — a good example.
            ("app/core/per_definition.hy", "(defk plan [x] \"plan\" {:pre [] :post [] :tags {:context \"billing\" :role \"judgment\"}} x)\n"),
            // The role does not fit the layer, or there is no context.
            ("app/core/wrong_role.hy", "(val MODULE-TAGS {:context \"billing\" :role \"translation\"})\n(defn f [] 1)\n"),
            ("app/core/no_context.py", "MODULE_TAGS = {\"role\": \"judgment\"}\n"),
            ("app/core/tests/test_x.hy", "(defn test-x [] 1)\n"),
            // Claims via the :tags in the defeffect dictionary — a good example (no module-head tag needed). A defeffect without tags is a bad example.
            ("app/intent/effects.hy", "(defeffect Charge \"billing\" {:fields [amount] :answer int :tags {:context \"billing\" :role \"intent\"}})\n"),
            ("app/intent/untagged_effect.hy", "(defeffect Refund {:fields [amount] :answer int})\n"),
        ],
        "",
    );
    let (_, report) = editor(dir.path());
    assert_eq!(
        keys(&report, "DOEFF104"),
        vec!["app/core/untagged.hy::DOEFF104", "app/core/untagged_py.py::DOEFF104", "app/intent/untagged_effect.hy::DOEFF104"]
    );
    assert_eq!(keys(&report, "DOEFF105"), vec!["app/core/no_context.py::DOEFF105::judgment", "app/core/wrong_role.hy::DOEFF105::translation"]);
    let untagged = violation(&report, "app/core/untagged.hy::DOEFF104");
    assert!(untagged["message"].as_str().unwrap().contains("decide, plan"));
    // The position is the name of the first definition without a tag.
    assert_eq!(untagged["range"]["start"], serde_json::json!({"line": 0, "character": 6}));
    let modules = report["modules"].as_array().unwrap();
    let per_definition = modules.iter().find(|m| m["path"].as_str().unwrap().ends_with("per_definition.hy")).unwrap();
    assert_eq!(per_definition["layer"], "core");
    assert_eq!(per_definition["context"], "billing");
    assert_eq!(per_definition["role"], "judgment");
    assert_eq!(per_definition["violations"], 0);
    assert!(!modules.iter().any(|m| m["path"].as_str().unwrap().contains("/tests/")), "tests are outside the layer population");
}

#[test]
fn raw_side_effects_outside_allowed_layers() {
    let dir = repo(
        &[
            (
                "app/core/clock.hy",
                "(val MODULE-TAGS {:context \"billing\" :role \"judgment\"})\n(import time)\n(import pathlib [Path])\n(defn now [] (time.time))\n(defn size [p] (.stat (Path p)))\n(defn later [] (now))\n",
            ),
            ("app/foundation/clock.hy", "(val MODULE-TAGS {:context \"io\" :role \"foundation\"})\n(import time)\n(defn now [] (time.time))\n(defn relay [] (now))\n"),
            // Silent examples (DOEFF107): a call chain that does not reach a raw side effect, and a route through an allowed layer.
            ("app/core/sum.hy", "(val MODULE-TAGS {:context \"billing\" :role \"judgment\"})\n(defn add [a b] (+ a b))\n(defn total [xs] (add 1 2))\n"),
        ],
        "",
    );
    let (_, report) = editor(dir.path());
    // DOEFF107 appears only on a route that reaches a raw side effect (core's later -> now), not on total that does not reach it or foundation's relay.
    let via_keys = keys(&report, "DOEFF107");
    assert_eq!(via_keys.len(), 1, "{:?}", via_keys);
    assert!(via_keys[0].starts_with("app/core/clock.hy::DOEFF107::later"), "{:?}", via_keys);
    let direct = keys(&report, "DOEFF106");
    assert!(direct.contains(&"app/core/clock.hy::DOEFF106::now::time.time".to_string()), "{:?}", direct);
    assert!(direct.iter().all(|k| k.starts_with("app/core/")), "foundation is an allowed layer: {:?}", direct);
    let strong = violation(&report, "app/core/clock.hy::DOEFF106::now::time.time");
    assert_eq!(strong["severity"], "error");
    let weak = report["violations"].as_array().unwrap().iter().find(|v| v["rule"] == "DOEFF106" && v["key"].as_str().unwrap().ends_with(".stat")).unwrap();
    assert_eq!(weak["severity"], "warning");
    // The route evidence (whole run only) is info with the path.
    let via = report["violations"].as_array().unwrap().iter().find(|v| v["rule"] == "DOEFF107").expect("route evidence");
    assert_eq!(via["severity"], "info");
    assert!(via["message"].as_str().unwrap().contains("later"));
    assert!(via["message"].as_str().unwrap().contains("now"));
}

/// The names of the signals can be read in any layer, while installing a handler and sending a signal stay raw side effects.
#[test]
fn signal_constants_are_read_in_business_layers_and_signals_are_not_sent() {
    let dir = repo(
        &[(
            "app/core/exits.hy",
            "(val MODULE-TAGS {:context \"billing\" :role \"judgment\"})\n(import os)\n(import signal)\n\
             (val LIMIT signal.NSIG)\n\
             (defn name-of [number] (when (in number (sfor s signal.Signals s.value)) (. (signal.Signals number) name)))\n\
             (defn listen [f] (signal.signal signal.SIGTERM f))\n\
             (defn stop [pid] (os.kill pid signal.SIGKILL))\n",
        )],
        "",
    );
    let (_, report) = editor(dir.path());
    let mut found = keys(&report, "DOEFF106");
    found.sort();
    assert_eq!(found, vec!["app/core/exits.hy::DOEFF106::listen::signal.signal", "app/core/exits.hy::DOEFF106::stop::os.kill"]);
    assert_eq!(violation(&report, "app/core/exits.hy::DOEFF106::listen::signal.signal")["severity"], "error");
}

#[test]
fn python_env_reads_outside_allowed_layers() {
    // Reading environment variables in a business layer's `.py` also hits DOEFF106 (not only Hy files).
    let dir = repo(
        &[
            (
                "app/core/settings.py",
                "import os\nfrom os import getenv as ge\nMODULE_TAGS = {\"context\": \"billing\", \"role\": \"judgment\"}\n\ndef mode():\n    return os.environ[\"MODE\"]\n\ndef level():\n    return ge(\"LEVEL\")\n",
            ),
            // Non-hitting examples: reads in an allowed layer (foundation), spellings inside strings and comments, and an environ attribute of something else.
            ("app/foundation/env.py", "import os\nMODULE_TAGS = {\"context\": \"io\", \"role\": \"foundation\"}\nX = os.getenv(\"X\")\n"),
            (
                "app/core/plain.py",
                "import os\nMODULE_TAGS = {\"context\": \"billing\", \"role\": \"judgment\"}\n# os.environ\nS = \"os.getenv\"\n\ndef f(request):\n    return os.path.join(request.environ, \"a\")\n",
            ),
        ],
        "",
    );
    let (_, report) = editor(dir.path());
    let direct = keys(&report, "DOEFF106");
    assert_eq!(
        direct,
        vec!["app/core/settings.py::DOEFF106::level::os.getenv".to_string(), "app/core/settings.py::DOEFF106::mode::os.environ".to_string()],
        "{:?}",
        direct
    );
    let hit = violation(&report, "app/core/settings.py::DOEFF106::mode::os.environ");
    assert_eq!(hit["severity"], "error");
}

#[test]
fn environment_names_in_business_code() {
    let dir = repo(
        &[
            ("app/billing/handlers_fake.hy", "(defhandler fake-charge [] (Charge [e k] (k 1)))\n(defn helper-local [] 1)\n"),
            ("app/billing/handler_sets.hy", "(setv TRANSLATION-HANDLERS [])\n(defn wire-handlers [] [])\n(defn handlers-of [f] [])\n"),
            ("app/billing/wire_model.py", "X = 1\n"),
            ("app/billing/tests/test_fake.hy", "(defhandler fake-x [] 1)\n"),
            ("app/billing/charge.hy", "(defhandler charge-translation [] 1)\n"),
            ("app/other/local_thing.hy", "(defhandler local-x [] 1)\n"),
        ],
        "",
    );
    let (_, report) = editor(dir.path());
    assert_eq!(
        keys(&report, "DOEFF108"),
        vec![
            "app/billing/handler_sets.hy::no-environment-name::wire_handlers",
            "app/billing/handlers_fake.hy::no-environment-name",
            "app/billing/handlers_fake.hy::no-environment-name::fake_charge",
            "app/billing/wire_model.py::no-environment-name",
        ]
    );
}

#[test]
fn registry_marks_known_breaches_and_reconciling_lowers_to_info() {
    let files = [("app/core/untagged.hy", "(defn decide [x] x)\n"), ("app/core/other.hy", "(defn plan [x] x)\n")];
    let dir = repo(&files, "");
    std::fs::write(dir.path().join("registry/BREACHES/aaaaaaaaaaaa.txt"), "app/core/untagged.hy::DOEFF104\nreason — owner #1\n").unwrap();
    let (code, report) = editor(dir.path());
    let known = violation(&report, "app/core/untagged.hy::DOEFF104");
    assert_eq!(known["severity"], "warning");
    assert_eq!(known["registered"], true);
    let new = violation(&report, "app/core/other.hy::DOEFF104");
    assert_eq!(new["severity"], "error");
    assert_eq!(code, 1);

    // The same holds for a one-key-per-line registry. A reconciling rule is info (registered follows the registry), and the exit code is 0.
    let dir = repo(&files, "reconciling = [\"DOEFF104\"]\n");
    std::fs::write(dir.path().join("registry/keys.txt"), "# known\napp/core/other.hy::DOEFF104\n").unwrap();
    let (code, report) = editor(dir.path());
    assert_eq!(code, 0, "{}", report);
    assert_eq!(violation(&report, "app/core/other.hy::DOEFF104")["severity"], "info");
    assert_eq!(violation(&report, "app/core/other.hy::DOEFF104")["registered"], true);
    assert_eq!(violation(&report, "app/core/untagged.hy::DOEFF104")["registered"], false);
    assert_eq!(violation(&report, "app/core/untagged.hy::DOEFF104")["severity"], "info");
}

#[test]
fn editor_json_shape_rules_and_python_rule_ranges() {
    let dir = repo(
        &[
            ("app/core/good.hy", "(val MODULE-TAGS {:context \"billing\" :role \"judgment\"})\n(defn f [] 1)\n"),
            ("app/billing/rel.py", "import os\nfrom .x import y\n"),
        ],
        "",
    );
    let (code, report) = editor(dir.path());
    // Version 2 (#849, 8f7b7201) added the defk / deff heading `signatures` and the binding types `bindings`. Both are empty lists in a whole run.
    assert_eq!(report["version"], 2);
    assert!(report["root"].as_str().unwrap().starts_with('/'));
    assert_eq!(report["errors"], serde_json::json!([]));
    for field in ["violations", "modules", "rules", "errors", "signatures", "bindings"] {
        assert!(report[field].is_array(), "{}", field);
    }
    assert_eq!(report["signatures"], serde_json::json!([]));
    assert_eq!(report["bindings"], serde_json::json!([]));
    // In a pre-save single-file run (stdin), that Hy file's headings and binding types appear per field.
    let plan = "(defk plan [x]\n  {:pre [(: x int)] :post [(: % str)] :tags {:context \"billing\" :role \"judgment\"}}\n  (<- s str (render x))\n  (val n 1)\n  s)\n(defk render [x] {:pre [(: x int)] :post [(: % str)]} (str x))\n";
    std::fs::write(dir.path().join("app/core/plan.hy"), plan).unwrap();
    let (_, stdout, stderr) = run(dir.path(), &["--output-format", "editor-json", "--no-log", "--stdin", "--path", "app/core/plan.hy"], Some(plan));
    let single: Value = serde_json::from_str(&stdout).unwrap_or_else(|e| panic!("{}: {}\n{}", e, stdout, stderr));
    assert_eq!(single["version"], 2);
    let signature = single["signatures"].as_array().unwrap().iter().find(|s| s["name"] == "plan").expect("heading of plan");
    assert_eq!(signature["kind"], "defk");
    assert!(signature["path"].as_str().unwrap().ends_with("app/core/plan.hy"));
    assert_eq!(signature["range"]["start"], serde_json::json!({"line": 0, "character": 6}));
    assert_eq!(signature["full_range"]["start"]["line"], 0);
    assert_eq!(signature["contract_range"]["start"]["line"], 1);
    assert_eq!(signature["params"], serde_json::json!([{"name": "x", "type": {"kind": "name", "name": "int", "definition": null}}]));
    assert_eq!(signature["answer"], serde_json::json!({"kind": "name", "name": "str", "definition": null}));
    assert_eq!(signature["absent"], false);
    assert_eq!(signature["raises"], serde_json::json!([]));
    assert!(signature["effects"]["declared"].is_null() && signature["effects"]["inferred"].is_array());
    assert_eq!(signature["effects"]["complete"], true);
    assert_eq!(signature["tags"], serde_json::json!({"context": "billing", "role": "judgment"}));
    let bindings = single["bindings"].as_array().unwrap();
    let bound = bindings.iter().find(|b| b["name"] == "s").expect("binding of s");
    assert_eq!(bound["form"], "<-");
    assert_eq!(bound["origin"], "annotation");
    assert_eq!(bound["type"]["name"], "str");
    assert_eq!(bound["range"]["start"], serde_json::json!({"line": 2, "character": 6}));
    for field in ["form_range", "head_range", "annotation_range", "value_range"] {
        assert!(bound[field]["start"]["line"].is_number(), "{}", field);
    }
    assert_eq!(bound["absent"], false);
    assert_eq!(bound["raises"], serde_json::json!([]));
    let plain = bindings.iter().find(|b| b["name"] == "n").expect("binding of n");
    assert_eq!(plain["form"], "val");
    assert!(plain["annotation_range"].is_null());
    assert!(plain["modifier"].is_null());
    // Body text lines per definition (clause 20, #910) — empty in a whole run; in a stdin run, lines and text roles appear per definition.
    assert_eq!(report["bodies"], serde_json::json!([]));
    let body = single["bodies"].as_array().unwrap().iter().find(|b| b["name"] == "plan").expect("body of plan");
    let shown: Vec<(u64, String)> = body["lines"]
        .as_array()
        .unwrap()
        .iter()
        .map(|l| {
            let text: String = l["segments"].as_array().unwrap().iter().map(|s| s["text"].as_str().unwrap()).collect();
            (l["line"].as_u64().unwrap(), text)
        })
        .collect();
    assert_eq!(shown, vec![(2, "val str s ⇐ render(x)".to_string()), (3, "val int n = 1".to_string()), (4, "s".to_string())]);
    assert_eq!(body["lines"][0]["segments"][0], serde_json::json!({"text": "val", "role": "keyword", "range": {"start": {"line": 2, "character": 3}, "end": {"line": 2, "character": 5}}, "effect": null, "definition": null}));
    // Existing Python rules (DOEFF016) also appear with line ranges and laws.
    let relative = report["violations"].as_array().unwrap().iter().find(|v| v["rule"] == "DOEFF016").expect("DOEFF016");
    assert_eq!(relative["law"], "absolute-imports");
    assert_eq!(relative["key"], Value::Null);
    assert_eq!(relative["range"], serde_json::json!({"start": {"line": 1, "character": 0}, "end": {"line": 1, "character": 16}}));
    for key in ["rule", "law", "adr", "severity", "path", "range", "message", "hint", "key", "registered"] {
        assert!(relative.get(key).is_some(), "field {} is missing", key);
    }
    assert_eq!(code, 1);
    let rules = report["rules"].as_array().unwrap();
    let unwired = rules.iter().find(|r| r["rule"] == "not-wired-yet").expect("law with no hook");
    assert_eq!(unwired["wired"], false);
    assert_eq!(unwired["adr"], "ADR-TEST");
    let core = rules.iter().find(|r| r["rule"] == "DOEFF101").unwrap();
    assert_eq!(core["wired"], true);
    assert!(core["statement"].as_str().unwrap().contains("core reads only intent"));
}

#[test]
fn stdin_path_judges_unsaved_text_with_utf16_columns() {
    let dir = repo(&[("app/intent/charge.hy", INTENT_HY), ("app/foundation/io.hy", FOUNDATION_HY), ("app/core/edit.hy", "")], "");
    let path = dir.path().join("app/core/edit.hy");
    let unsaved = ";; Japanese comment — positions are UTF-16\n(val MODULE-TAGS {:context \"請求\" :role \"judgment\"})\n(import 日本.語 app.foundation.io [send])\n";
    let (code, stdout, _) = run(dir.path(), &["--output-format", "editor-json", "--no-log", "--stdin", "--path", path.to_str().unwrap()], Some(unsaved));
    assert_eq!(code, 1);
    let report: Value = serde_json::from_str(&stdout).unwrap();
    let hit = violation(&report, "app/core/edit.hy::core-imports-only-intent::app.foundation.io.send");
    // The send in line 3 "(import 日本.語 app.foundation.io [" starts at column 32 in UTF-16 (38 in bytes).
    assert_eq!(hit["range"]["start"], serde_json::json!({"line": 2, "character": 32}));
    assert_eq!(hit["range"]["end"], serde_json::json!({"line": 2, "character": 36}));
    // path is the normalized root + the path from the root (the same form as a whole run). It judged the stdin contents, not the empty file on disk.
    assert_eq!(hit["path"], path.canonicalize().unwrap().to_str().unwrap());
    assert_eq!(report["modules"].as_array().unwrap().len(), 1, "a single-file run covers only that file");
    assert_eq!(report["modules"][0]["context"], "請求");
}

#[test]
fn exit_codes_for_arguments_and_broken_config() {
    let dir = repo(&[("app/core/good.hy", "(val MODULE-TAGS {:context \"billing\" :role \"judgment\"})\n")], "");
    let (code, _, stderr) = run(dir.path(), &["--output-format", "editor-json", "--stdin"], Some(""));
    assert_eq!(code, 2);
    assert!(stderr.contains("--path"));
    let (code, report) = editor(dir.path());
    assert_eq!(code, 0, "{}", report);
    // Silent example: with a config of only known keys, DOEFF100 does not appear.
    assert!(keys(&report, "DOEFF100").is_empty(), "{:?}", keys(&report, "DOEFF100"));

    // A key unknown to this binary (config newer than the binary, or a typo) does not stop the whole lint; only that key is skipped and reported
    // as a DOEFF100 warning (previously exit code 2 left the editor's violation field empty).
    let newer = repo(&[], "[tool.doeff-linter.raw_side_effects.extra]\n");
    let (code, stdout, stderr) = run(newer.path(), &["--output-format", "editor-json", "--no-log"], None);
    assert_eq!(code, 0, "{}", stderr);
    let report: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    let notices: Vec<&serde_json::Value> = report["violations"].as_array().unwrap().iter().filter(|v| v["rule"] == "DOEFF100").collect();
    assert_eq!(notices.len(), 1, "{}", stdout);
    assert_eq!(notices[0]["severity"], "warning");
    assert!(notices[0]["message"].as_str().unwrap().contains("raw_side_effects.extra"), "{}", stdout);
    assert!(notices[0]["path"].as_str().unwrap().ends_with("pyproject.toml"));
    assert!(notices[0]["explanation"]["reason"].as_str().unwrap().contains(doeff_linter::BUILD_COMMIT));
    assert_eq!(report["linter"]["commit"], doeff_linter::BUILD_COMMIT);

    // A mismatch in config names is not silently dropped; exit code 2.
    let unknown_layer = tempfile::TempDir::new().unwrap();
    std::fs::write(
        unknown_layer.path().join("pyproject.toml"),
        "[tool.doeff-linter.layers]\norder = [\"core\"]\npaths = { core = \"c\" }\n[tool.doeff-linter.layers.allow_imports]\ncore = [\"nowhere\"]\n",
    )
    .unwrap();
    let (code, _, stderr) = run(unknown_layer.path(), &["--output-format", "editor-json", "--no-log"], None);
    assert_eq!(code, 2);
    assert!(stderr.contains("nowhere"), "{}", stderr);
}

#[test]
fn explicit_config_file_and_root() {
    let dir = repo(&[("app/core/untagged.hy", "(defn decide [x] x)\n")], "");
    // Remove pyproject, and pass a config file placed outside (only the section contents) with --config and --root.
    let text = std::fs::read_to_string(dir.path().join("pyproject.toml")).unwrap();
    std::fs::remove_file(dir.path().join("pyproject.toml")).unwrap();
    let outside = tempfile::TempDir::new().unwrap();
    let bare = text.replace("[tool.doeff-linter]\n", "").replace("[tool.doeff-linter.", "[").replace("[[tool.doeff-linter.", "[[");
    let config_path = outside.path().join("lint.toml");
    std::fs::write(&config_path, bare).unwrap();
    let (code, stdout, stderr) = run(
        outside.path(),
        &["--output-format", "editor-json", "--no-log", "--config", config_path.to_str().unwrap(), "--root", dir.path().to_str().unwrap()],
        None,
    );
    assert_eq!(code, 1, "{}", stderr);
    let report: Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(keys(&report, "DOEFF104"), vec!["app/core/untagged.hy::DOEFF104"]);
}

#[test]
fn misspelled_section_is_an_error_not_silence() {
    let dir = repo(&[], "");
    let text = std::fs::read_to_string(dir.path().join("pyproject.toml")).unwrap().replace("[tool.doeff-linter.layers]", "[tool.doeff-linter.layer]");
    std::fs::write(dir.path().join("pyproject.toml"), text).unwrap();
    let (code, _, stderr) = run(dir.path(), &["--output-format", "editor-json", "--no-log"], None);
    assert_eq!(code, 2);
    assert!(stderr.contains("layer"), "{}", stderr);
}

#[test]
fn stdin_and_whole_runs_agree_on_paths_through_a_symlink() {
    let dir = repo(&[("app/core/untagged.hy", "(defn decide [x] x)\n"), ("app/billing/rel.py", "from .x import y\n")], "");
    let outside = tempfile::TempDir::new().unwrap();
    let link = outside.path().join("link");
    std::os::unix::fs::symlink(dir.path(), &link).unwrap();
    // A whole run (from a symlink dir) and a single-file run via a path through a symlink give the same file path for the same file.
    let (_, whole) = editor(&link);
    let whole_path = violation(&whole, "app/core/untagged.hy::DOEFF104")["path"].clone();
    let via_link = link.join("app/core/untagged.hy");
    let (_, stdout, _) = run(&link, &["--output-format", "editor-json", "--no-log", "--stdin", "--path", via_link.to_str().unwrap()], Some("(defn decide [x] x)\n"));
    let single: Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(violation(&single, "app/core/untagged.hy::DOEFF104")["path"], whole_path);
    // Even when narrowed by a path argument (through a symlink or `..`), Python rule violations are not dropped.
    let dotted = link.join("app/core/../billing");
    let (_, stdout, _) = run(&link, &["--output-format", "editor-json", "--no-log", dotted.to_str().unwrap()], None);
    let narrowed: Value = serde_json::from_str(&stdout).unwrap();
    assert!(narrowed["violations"].as_array().unwrap().iter().any(|v| v["rule"] == "DOEFF016"), "{}", narrowed);
    assert!(narrowed["violations"].as_array().unwrap().iter().all(|v| v["path"].as_str().unwrap().contains("/app/billing/")));
}

#[test]
fn every_layer_rule_explains_what_it_is_and_why() {
    let dir = repo(
        &[
            ("app/intent/charge.hy", INTENT_HY),
            ("app/foundation/io.hy", FOUNDATION_HY),
            (
                "app/core/bad.hy",
                "(val MODULE-TAGS {:context \"billing\" :role \"judgment\"})\n(import app.foundation.io [send])\n(import httpx)\n(import time)\n(defn now [] (time.time))\n(defn later [] (now))\n",
            ),
            ("app/core/peer.hy", "(val MODULE-TAGS {:context \"peer\" :role \"translation\"})\n(defn f [] 1)\n"),
            ("app/core/untagged.hy", "(defn decide [x] x)\n"),
            ("app/core/empty.py", "X = 1\n"),
            ("app/intent/funcs.hy", "(val MODULE-TAGS {:context \"billing\" :role \"intent\"})\n(defk decide [x] {:pre []} x)\n"),
            ("app/billing/handlers_fake.hy", "(defhandler fake-charge [] (Charge [e k] (k 1)))\n"),
        ],
        "",
    );
    let (_, report) = editor(dir.path());
    // DOEFF101: the subject is the import target and its layer; the reason is the layer description (config) and the layers that may be imported; the law text is verbatim.
    let direction = explanation(&report, "app/core/bad.hy::core-imports-only-intent::app.foundation.io.send");
    assert_eq!(
        direction["subject"],
        "import target app.foundation.io.send is in layer foundation (path under app/foundation/) — This file is in layer core (business judgment) — path is under app/core/, tag role = judgment"
    );
    assert_eq!(
        direction["reason"],
        "Layer core (business judgment) is the layer farthest from the outside world; it knows business judgment and does not know means of communication. core may import only layer core, layer intent. The import target, layer foundation, has real I/O, so reading it from core makes core touch what layer foundation holds (even if handlers are swapped in the simulation, only that place touches the real thing)."
    );
    assert_eq!(direction["law_statement"], "core reads only intent");
    // DOEFF102, 104, 106, 107, 108, and also 103 and 105, have a subject and a reason sentence.
    let forbidden = explanation(&report, "app/core/bad.hy::core-imports-only-intent::httpx");
    assert!(forbidden["subject"].as_str().unwrap().starts_with("import target httpx (an I/O module forbidden in layer core) —"));
    assert!(forbidden["reason"].as_str().unwrap().contains("I/O is held by the handlers of layer foundation, layer entry"), "{}", forbidden["reason"]);
    let role = explanation(&report, "app/core/peer.hy::DOEFF105::translation");
    assert!(role["subject"].as_str().unwrap().contains("the path and the tag disagree (role translation is not a role of any layer (not in the current list of roles))"), "{}", role["subject"]);
    assert!(role["reason"].as_str().unwrap().starts_with("role translation (translation handler) is"), "{}", role["reason"]);
    assert_eq!(role["law_statement"], Value::Null, "a rule without a law is null");
    let untagged = explanation(&report, "app/core/untagged.hy::DOEFF104");
    assert!(untagged["subject"].as_str().unwrap().starts_with("definition decide (no tags)"));
    assert!(explanation(&report, "app/core/empty.py::DOEFF104")["subject"].as_str().unwrap().starts_with("this module declares no tags at all"));
    let types = explanation(&report, "app/intent/funcs.hy::DOEFF103::definitions");
    // intent has no description — the sentence is built only from the layer order and the rules.
    assert_eq!(
        types["reason"],
        "Layer intent is layer number 2 in order of distance from the outside world. This layer holds only type declarations, so functions and handlers that contain processing cannot be placed here (move them to another layer)."
    );
    let raw = explanation(&report, "app/core/bad.hy::DOEFF106::now::time.time");
    assert!(raw["subject"].as_str().unwrap().starts_with("definition now (defn) directly touches time.time (a raw side effect of time; strong evidence: a name via an import, or a built-in)"), "{}", raw["subject"]);
    let via = report["violations"].as_array().unwrap().iter().find(|v| v["rule"] == "DOEFF107").unwrap();
    assert!(via["explanation"]["subject"].as_str().unwrap().starts_with("definition later reaches, through now, time.time"));
    let env = explanation(&report, "app/billing/handlers_fake.hy::no-environment-name::fake_charge");
    assert_eq!(env["subject"], "name of definition fake_charge (defhandler) (contains environment words fake)");
    assert_eq!(env["law_statement"], "no environment words in business names");
    // The module's layer_reason, and the top-level layers (a layer without a description has only name).
    let modules = report["modules"].as_array().unwrap();
    let peer = modules.iter().find(|m| m["path"].as_str().unwrap().ends_with("peer.hy")).unwrap();
    assert!(peer["layer_reason"].as_str().unwrap().starts_with("the path and the tag disagree"), "{}", peer["layer_reason"]);
    let good = modules.iter().find(|m| m["path"].as_str().unwrap().ends_with("app/intent/charge.hy")).unwrap();
    assert_eq!(good["layer_reason"], "Decided by the path location — under app/intent/ is layer intent. The tag role = intent is also a role of this layer");
    assert_eq!(
        report["layers"],
        serde_json::json!([
            {"name": "core", "summary": "business judgment", "knows": "business judgment", "does_not_know": "means of communication", "question": "Does it stay the same when communication changes?"},
            {"name": "intent", "summary": null, "knows": null, "does_not_know": null, "question": null},
            {"name": "foundation", "summary": null, "knows": "real I/O", "does_not_know": null, "question": null},
            {"name": "entry", "summary": null, "knows": null, "does_not_know": null, "question": null}
        ])
    );
    // The explanation of Python per-statement rules is null (the form the contract allows).
    let python = report["violations"].as_array().unwrap().iter().find(|v| v["rule"] == "DOEFF016");
    if let Some(python) = python {
        assert_eq!(python["explanation"], Value::Null);
    }
}

#[test]
fn text_output_carries_what_and_why_for_agents() {
    let dir = repo(&[("app/core/peer.hy", "(val MODULE-TAGS {:context \"peer\" :role \"translation\"})\n(defn f [] 1)\n")], "");
    let (code, stdout, _) = run(dir.path(), &["--no-log"], None);
    assert_eq!(code, 1);
    assert!(stdout.contains("This is: This file is in layer core (business judgment)"), "{}", stdout);
    assert!(stdout.contains("Why: role translation (translation handler) is"), "{}", stdout);
    assert!(stdout.contains("Fix: "), "{}", stdout);
}

#[test]
fn describing_an_unknown_layer_is_a_config_error() {
    let dir = repo(&[], "");
    let text = std::fs::read_to_string(dir.path().join("pyproject.toml")).unwrap() + "\n[tool.doeff-linter.layers.describe.ghost]\nsummary = \"nonexistent layer\"\n";
    std::fs::write(dir.path().join("pyproject.toml"), text).unwrap();
    let (code, _, stderr) = run(dir.path(), &["--output-format", "editor-json", "--no-log"], None);
    assert_eq!(code, 2);
    assert!(stderr.contains("layers.describe") && stderr.contains("ghost"), "{}", stderr);
}
