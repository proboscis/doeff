//! What architecture.hy declares: services, layers, places, dependencies between them, and the misreadings of the declaration.

use super::*;

/// A config repo that lines up the service-first form (controllers/<service>/{core,intent,protocol}/, controllers/shared/{core,intent}/, controllers/foundation/) and
/// the layer-first form (controllers/core/).
fn service_repo(files: &[(&str, String)], extra: &str) -> tempfile::TempDir {
    let dir = tempfile::TempDir::new().unwrap();
    let config = format!(
        r#"
[tool.doeff-linter]
enable = ["DOEFF101", "DOEFF104", "DOEFF105", "DOEFF109", "DOEFF113"]
[tool.doeff-linter.layers]
order = ["core", "intent", "protocol", "foundation", "entry"]
paths = {{ core = ["controllers/*/core", "controllers/core"], intent = ["controllers/*/intent", "controllers/intent"], protocol = ["controllers/*/protocol", "controllers/protocol"], foundation = "controllers/foundation", entry = ["controllers/*/entry", "controllers/entry"] }}
[tool.doeff-linter.layers.allow_imports]
core = ["core", "intent"]
protocol = ["protocol", "intent"]
[tool.doeff-linter.roles.by_layer]
core = ["judgment", "program", "type"]
intent = ["intent", "type"]
protocol = ["protocol"]
[tool.doeff-linter.services]
shared = ["shared"]
guarded_layers = ["core", "protocol"]
open_layers = ["intent"]
{extra}
"#
    );
    std::fs::write(dir.path().join("pyproject.toml"), config).unwrap();
    for (rel, text) in files {
        let path = dir.path().join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
    dir
}

#[test]
fn service_first_layout_judges_layers_and_service_boundaries() {
    let judge = tags("billing", "judgment");
    let files = [
        ("controllers/billing/core/decide.hy", judge.clone() + "(import controllers.custody.core.lease [pick])\n(import controllers.custody.intent.borrow [Borrow])\n(import controllers.shared.core.clock [today])\n(defn f [] 1)\n"),
        ("controllers/billing/protocol/talk.hy", tags("billing", "protocol") + "(import controllers.custody.protocol.http [talk])\n(defn g [] 1)\n"),
        ("controllers/custody/core/lease.hy", tags("custody", "judgment") + "(defn pick [] 1)\n"),
        ("controllers/custody/intent/borrow.hy", tags("custody", "intent") + "(defclass Borrow [])\n"),
        ("controllers/custody/protocol/http.hy", tags("custody", "protocol") + "(defn talk [] 1)\n"),
        ("controllers/shared/core/clock.hy", tags("shared", "type") + "(defn today [] 1)\n"),
        ("controllers/core/old.hy", tags("kanban", "judgment") + "(import controllers.custody.core.lease [pick])\n(defn h [] 1)\n"),
        ("controllers/custody/core/misplaced.hy", tags("billing", "judgment") + "(defn m [] 1)\n"),
    ];
    let dir = service_repo(&files, "");
    let (_, report) = editor(dir.path());
    // Reading another service's core and protocol is a breach. intent and shared may be read. The layer-first form (no service) is not judged.
    assert_eq!(
        keys(&report, "DOEFF109"),
        vec![
            "controllers/billing/core/decide.hy::DOEFF109::controllers.custody.core.lease.pick",
            "controllers/billing/protocol/talk.hy::DOEFF109::controllers.custody.protocol.http.talk",
        ]
    );
    let crossing = explanation(&report, "controllers/billing/core/decide.hy::DOEFF109::controllers.custody.core.lease.pick");
    assert!(crossing["subject"].as_str().unwrap().starts_with("import target controllers.custody.core.lease.pick is in service custody's layer core (path under controllers/custody/core/) — This file is in layer core of service billing — path is under controllers/billing/core/"), "{}", crossing["subject"]);
    assert!(crossing["reason"].as_str().unwrap().contains("Reading judgments or translations across services means that when the contents of custody change, billing breaks. Requests to custody go through custody's intents"), "{}", crossing["reason"]);
    // The layer judgment also works in the service-first form (two forms of the core location).
    let modules = report["modules"].as_array().unwrap();
    let decide = modules.iter().find(|m| m["path"].as_str().unwrap().ends_with("billing/core/decide.hy")).unwrap();
    assert_eq!(decide["layer"], "core");
    assert_eq!(decide["service"], "billing");
    assert!(decide["layer_reason"].as_str().unwrap().contains("under controllers/billing/core/ is layer core of service billing"), "{}", decide["layer_reason"]);
    let old = modules.iter().find(|m| m["path"].as_str().unwrap().ends_with("controllers/core/old.hy")).unwrap();
    assert_eq!(old["layer"], "core");
    assert_eq!(old["service"], Value::Null);
    // A mismatch between :context and the dir's service is an info notice. shared is not checked.
    assert_eq!(keys(&report, "DOEFF113"), vec!["controllers/custody/core/misplaced.hy::DOEFF113::billing"]);
    assert_eq!(violation(&report, "controllers/custody/core/misplaced.hy::DOEFF113::billing")["severity"], "info");

    // A pair written in the exceptions may be read.
    let dir = service_repo(&files, "exceptions = [{ from = \"billing\", to = \"custody\" }]\n");
    let (_, report) = editor(dir.path());
    assert!(keys(&report, "DOEFF109").is_empty());
}

#[test]
fn named_paths_judge_definitions_only_in_the_named_files() {
    // A run that names paths on the command line (the commit hook) judges the definition rules only on the files under the named paths.
    // That it does not read files outside the named paths is checked with an unreadable file (not UTF-8) — a whole run claims it is "unreadable".
    let dir = definition_repo(&[("app/a.hy", "(defn helper [x] x)\n"), ("app/b.hy", "(defn other [x] x)\n")], "");
    std::fs::write(dir.path().join("app/broken.hy"), [0xff_u8, 0xfe, 0x00]).unwrap();
    let (_, whole, _) = run(dir.path(), &["--output-format", "editor-json", "--no-log"], None);
    let whole: Value = serde_json::from_str(&whole).unwrap();
    assert!(whole["errors"].to_string().contains("app/broken.hy"), "{}", whole["errors"]);
    assert_eq!(keys(&whole, "DOEFF110"), vec!["app/a.hy::DOEFF110::helper", "app/b.hy::DOEFF110::other"]);

    let (_, named, _) = run(dir.path(), &["--output-format", "editor-json", "--no-log", "app/a.hy"], None);
    let named: Value = serde_json::from_str(&named).unwrap();
    assert!(!named["errors"].to_string().contains("app/broken.hy"), "{}", named["errors"]);
    assert_eq!(keys(&named, "DOEFF110"), vec!["app/a.hy::DOEFF110::helper"]);
}

/// A repo with architecture.hy at the repo root (the TOML has only rule on/off).
fn architecture_repo(files: &[(&str, String)], toml_extra: &str) -> tempfile::TempDir {
    let dir = tempfile::TempDir::new().unwrap();
    let architecture = r#"
(defarchitecture sample
  :root "app"
  :layers [(layer core :summary "business judgment" :roles [judgment type] :imports [core intent])
           (layer intent :summary "request types" :roles [intent type] :imports [intent] :types-only True)
           (layer foundation :summary "generic I/O" :roles [foundation] :imports [foundation])]
  :shared "shared"
  :foundation foundation)
(defservice billing "Billing" {:depends-on [custody ledger] :layers [core intent]})
(defservice custody "Custody" {:layers [core intent]})
(defservice ledger "Ledger" {:layers [core intent]})
"#;
    std::fs::write(dir.path().join("architecture.hy"), architecture).unwrap();
    let toml = format!(
        "[tool.doeff-linter]\nenable = [\"DOEFF101\", \"DOEFF104\", \"DOEFF105\", \"DOEFF113\", \"DOEFF114\", \"DOEFF115\", \"DOEFF116\", \"DOEFF117\"]\n{}",
        toml_extra
    );
    std::fs::write(dir.path().join("pyproject.toml"), toml).unwrap();
    for (rel, text) in files {
        let path = dir.path().join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
    dir
}

/// A root-level module whose name is declared in `:root-modules` does not become DOEFF114; removing the declaration (or a file with another name) produces DOEFF114.
#[test]
fn root_modules_declared_pass_and_undeclared_fail_doeff114() {
    let files = [("app/macros.hy", "(defn m [] 1)\n".to_string()), ("app/other.hy", "(defn o [] 1)\n".to_string())];
    let with_declaration = architecture_repo(&files, "");
    let source = std::fs::read_to_string(with_declaration.path().join("architecture.hy")).unwrap();
    std::fs::write(with_declaration.path().join("architecture.hy"), source.replace("  :foundation foundation)", "  :foundation foundation\n  :root-modules [\"macros\"])")).unwrap();
    let (_, report) = editor(with_declaration.path());
    assert_eq!(keys(&report, "DOEFF114"), vec!["app/other.hy::DOEFF114"], "{}", report);
    let without = architecture_repo(&files, "");
    let (_, report) = editor(without.path());
    assert_eq!(keys(&report, "DOEFF114"), vec!["app/macros.hy::DOEFF114", "app/other.hy::DOEFF114"], "{}", report);
}

#[test]
fn architecture_declares_services_layers_and_dependencies() {
    let files = [
        ("app/billing/core/decide.hy", tags("billing", "judgment") + "(import app.custody.intent.lease [Lease])\n(import app.custody.core.pick [pick])\n(import app.shared.core.clock [today])\n(defn f [] 1)\n"),
        ("app/billing/intent/charge.hy", tags("billing", "intent") + "(defclass Charge [])\n"),
        ("app/billing/core/wrong_context.hy", tags("custody", "judgment") + "(defn g [] 1)\n"),
        ("app/billing/helpers.hy", tags("billing", "judgment") + "(defn h [] 1)\n"),
        ("app/billing/scripts/tool.hy", tags("billing", "judgment") + "(defn t [] 1)\n"),
        ("app/billing/scripts/tool2.hy", tags("billing", "judgment") + "(defn t2 [] 1)\n"),
        ("app/custody/core/pick.hy", tags("custody", "judgment") + "(defn pick [] 1)\n"),
        ("app/custody/intent/lease.hy", tags("custody", "intent") + "(defclass Lease [])\n"),
        ("app/custody/core/uses_billing.hy", tags("custody", "judgment") + "(import app.billing.intent.charge [Charge])\n(defn u [] 1)\n"),
        ("app/shared/core/clock.hy", tags("shared", "type") + "(defn today [] 1)\n"),
        ("app/foundation/io.hy", tags("io", "foundation") + "(defn send [] 1)\n"),
        ("app/old/anything.hy", "(defn legacy [] 1)\n".to_string()),
        ("app/core/legacy_core.hy", tags("kanban", "judgment") + "(import app.foundation.io [send])\n(defn l [] 1)\n"),
        ("app/mystery/core/x.hy", tags("mystery", "judgment") + "(defn x [] 1)\n"),
        ("app/top.hy", "(defn top [] 1)\n".to_string()),
    ];
    let dir = architecture_repo(&files, "");
    let (code, report) = editor(dir.path());
    assert_eq!(code, 1, "{}", report);
    // DOEFF114: every module outside the declaration (directly under root, directly under a service dir, inside a dir not in the declaration — layer-first dirs and old dirs alike, no exceptions).
    assert_eq!(
        keys(&report, "DOEFF114"),
        vec![
            "app/billing/helpers.hy::DOEFF114",
            "app/billing/scripts/tool.hy::DOEFF114",
            "app/billing/scripts/tool2.hy::DOEFF114",
            "app/core/legacy_core.hy::DOEFF114",
            "app/mystery/core/x.hy::DOEFF114",
            "app/old/anything.hy::DOEFF114",
            "app/top.hy::DOEFF114"
        ]
    );
    // DOEFF115: a service dir not in the declaration, and a layer dir not in the declaration inside a service (one per dir).
    assert_eq!(keys(&report, "DOEFF115"), vec!["app/billing/scripts::DOEFF115", "app/core::DOEFF115", "app/mystery::DOEFF115", "app/old::DOEFF115"]);
    // Suggested destination: the service from the :context tag, the layer from the :role tag (if it cannot be inferred, the layer of the current path segment).
    assert_eq!(
        violation(&report, "app/core/legacy_core.hy::DOEFF114")["hint"],
        "Move it to app/kanban/core/legacy_core.hy (a proposal inferred from the :context tag for the service and the definition's :role tag for the layer; the current location's layer only when it cannot be inferred)"
    );
    assert!(violation(&report, "app/billing/scripts/tool.hy::DOEFF114")["hint"].as_str().unwrap().starts_with("Move it to app/billing/core/tool.hy"));
    assert!(violation(&report, "app/old/anything.hy::DOEFF114")["hint"].as_str().unwrap().starts_with("Move it to app/<service>/<layer>/anything.hy"));
    let undeclared = explanation(&report, "app/mystery::DOEFF115");
    assert!(undeclared["subject"].as_str().unwrap().contains("service mystery is not declared in architecture.hy"), "{}", undeclared["subject"]);
    // DOEFF116: reading something other than the dependency's intent, or reading a service not in :depends-on. shared and foundation are not services.
    assert_eq!(
        keys(&report, "DOEFF116"),
        vec!["app/billing/core/decide.hy::DOEFF116::app.custody.core.pick.pick", "app/custody/core/uses_billing.hy::DOEFF116::app.billing.intent.charge.Charge"]
    );
    let undeclared_dependency = explanation(&report, "app/custody/core/uses_billing.hy::DOEFF116::app.billing.intent.charge.Charge");
    assert!(undeclared_dependency["reason"].as_str().unwrap().contains("The declaration of service custody's dependencies (:depends-on = none) does not include billing"), "{}", undeclared_dependency["reason"]);
    // DOEFF117 (info): billing declared a dependency on ledger but does not read it. The position is architecture.hy.
    let unused = violation(&report, "architecture.hy::DOEFF117::billing>ledger");
    // Silent example: it does not appear for custody, a dependency billing does read (only the one for ledger, declared but unused).
    assert_eq!(keys(&report, "DOEFF117"), vec!["architecture.hy::DOEFF117::billing>ledger"]);
    assert_eq!(unused["severity"], "info");
    assert!(unused["path"].as_str().unwrap().ends_with("architecture.hy"));
    // DOEFF113: a :context mismatch inside a declared service is a warning.
    assert_eq!(violation(&report, "app/billing/core/wrong_context.hy::DOEFF113::custody")["severity"], "warning");
    // A module outside the declaration infers its layer from the :role tag and receives the layer rules (role judgment -> core; core reading foundation gives DOEFF101).
    assert_eq!(keys(&report, "DOEFF101"), vec!["app/core/legacy_core.hy::DOEFF101::app.foundation.io.send"]);
    let module = report["modules"].as_array().unwrap().iter().find(|m| m["path"].as_str().unwrap().ends_with("app/core/legacy_core.hy")).unwrap();
    assert!(module["layer_reason"].as_str().unwrap().starts_with("Decided by tag — app/core/ is not a location declared in architecture.hy"), "{}", module["layer_reason"]);
    // Even when existing ones are listed in the registry, registered_severity = warning keeps them visible as yellow.
    let dir = architecture_repo(&files, "[tool.doeff-linter.registry]\nfiles = [\"known.txt\"]\n[tool.doeff-linter.rules.DOEFF114]\nregistered_severity = \"warning\"\n");
    std::fs::write(dir.path().join("known.txt"), "app/old/anything.hy::DOEFF114\n").unwrap();
    let (_, report) = editor(dir.path());
    assert_eq!(violation(&report, "app/old/anything.hy::DOEFF114")["severity"], "warning");
    assert_eq!(violation(&report, "app/top.hy::DOEFF114")["severity"], "error");
    // :legacy is removed — writing it is a config error.
    std::fs::write(dir.path().join("architecture.hy"), "(defarchitecture s :root \"app\" :layers [(layer core)] :legacy [\"app/old\"])\n").unwrap();
    let (code, _, stderr) = run(dir.path(), &["--output-format", "editor-json", "--no-log"], None);
    assert_eq!(code, 2);
    assert!(stderr.contains(":legacy has been retired"), "{}", stderr);
    // The editor-json architecture (the list of services and the layer declarations).
    let architecture = &report["architecture"];
    assert_eq!(architecture["name"], "sample");
    assert_eq!(architecture["services"][0]["name"], "billing");
    assert_eq!(architecture["services"][0]["description"], "Billing");
    assert_eq!(architecture["services"][0]["depends_on"], serde_json::json!(["custody", "ledger"]));
    assert_eq!(architecture["layers"][0]["summary"], "business judgment");
    assert_eq!(report["layers"][0]["name"], "core");
}

/// A service whose name differs from its :dir dir (the form where doeff-cluster hides a partition in a _ dir — ADR-DOE-API-001 R15 of doeff). The location is the :dir dir
/// (not DOEFF114), and DOEFF113 compares the tag's :context against the service name, not the dir.
#[test]
fn a_service_with_its_own_dir_matches_the_context_by_its_name() {
    let files = [
        ("app/_custody/core/pick.hy", tags("custody", "judgment") + "(defn pick [] 1)\n"),
        ("app/_custody/intent/lease.hy", tags("custody", "intent") + "(defclass Lease [])\n"),
        ("app/_custody/core/wrong_context.hy", tags("billing", "judgment") + "(defn g [] 1)\n"),
    ];
    let dir = architecture_repo(&files, "");
    let architecture = std::fs::read_to_string(dir.path().join("architecture.hy")).unwrap();
    let hidden = architecture.replace("(defservice custody \"Custody\" {:layers", "(defservice custody \"Custody\" {:dir \"_custody\" :layers");
    assert_ne!(hidden, architecture);
    std::fs::write(dir.path().join("architecture.hy"), hidden).unwrap();
    let (_, report) = editor(dir.path());
    assert!(keys(&report, "DOEFF114").is_empty(), "{}", report);
    // A file whose :context is the service name (custody) is silent. Only a :context that differs from the name (billing) is a warning.
    assert_eq!(keys(&report, "DOEFF113"), vec!["app/_custody/core/wrong_context.hy::DOEFF113::billing"]);
    let wrong = violation(&report, "app/_custody/core/wrong_context.hy::DOEFF113::billing");
    assert_eq!(wrong["severity"], "warning");
    assert!(wrong["message"].as_str().unwrap().contains("disagrees with the location's service custody"), "{}", wrong["message"]);
    assert!(wrong["explanation"]["reason"].as_str().unwrap().starts_with("The dir points to service custody"), "{}", wrong["explanation"]["reason"]);
}

/// #1799: DOEFF101 and DOEFF116 do not count the same import twice (DOEFF101 owns the layer direction). The DOEFF116 guidance does not say
/// "add it to the declaration" when the dependency would form a cycle. The destination layer for DOEFF114 is inferred from the definition's :role (the current location's layer only when it cannot be inferred).
#[test]
fn dependency_and_place_rules_do_not_double_count_or_misguide() {
    let files = [
        // Reading another service's core from an intent layer — one hit by the layer direction (DOEFF101). It is not also counted as an undeclared dependency (DOEFF116).
        ("app/custody/intent/peek.hy", tags("custody", "intent") + "(import app.billing.core.rate [rate])\n(defclass Peek [])\n"),
        ("app/billing/core/rate.hy", tags("billing", "judgment") + "(defn rate [] 1)\n"),
        // billing depends on custody — adding custody's read of billing to :depends-on would form a cycle.
        ("app/billing/intent/charge.hy", tags("billing", "intent") + "(defclass Charge [])\n"),
        ("app/custody/core/uses_billing.hy", tags("custody", "judgment") + "(import app.billing.intent.charge [Charge])\n(defn u [] 1)\n"),
        // ledger does not depend on custody — the guidance stays "add it".
        ("app/ledger/intent/entry.hy", tags("ledger", "intent") + "(defclass Entry [])\n"),
        ("app/custody/core/uses_ledger.hy", tags("custody", "judgment") + "(import app.ledger.intent.entry [Entry])\n(defn v [] 1)\n"),
        // A judgment placed in intent/ of a layer-first dir — the destination layer is by role (judgment -> core). Only when the role fits two layers does the path's intent apply.
        ("app/intent/judge.hy", tags("kanban", "judgment") + "(defn j [] 1)\n"),
        ("app/intent/shape.hy", tags("kanban", "type") + "(defclass Shape [])\n"),
    ];
    let dir = architecture_repo(&files, "");
    let (_, report) = editor(dir.path());
    assert_eq!(keys(&report, "DOEFF101"), vec!["app/custody/intent/peek.hy::DOEFF101::app.billing.core.rate.rate"]);
    assert_eq!(
        keys(&report, "DOEFF116"),
        vec![
            "app/custody/core/uses_billing.hy::DOEFF116::app.billing.intent.charge.Charge",
            "app/custody/core/uses_ledger.hy::DOEFF116::app.ledger.intent.entry.Entry"
        ]
    );
    let cyclic = violation(&report, "app/custody/core/uses_billing.hy::DOEFF116::app.billing.intent.charge.Charge")["hint"].as_str().unwrap().to_string();
    assert!(cyclic.contains("a cycle") && cyclic.contains("into custody's intent or into shared") && !cyclic.contains("Add the dependency to :depends-on"), "{}", cyclic);
    let plain = violation(&report, "app/custody/core/uses_ledger.hy::DOEFF116::app.ledger.intent.entry.Entry")["hint"].as_str().unwrap().to_string();
    assert!(plain.starts_with("Add the dependency to :depends-on"), "{}", plain);
    assert!(violation(&report, "app/intent/judge.hy::DOEFF114")["hint"].as_str().unwrap().starts_with("Move it to app/kanban/core/judge.hy"));
    assert!(violation(&report, "app/intent/shape.hy::DOEFF114")["hint"].as_str().unwrap().starts_with("Move it to app/kanban/intent/shape.hy"));
    // Turning DOEFF101 off makes DOEFF116 count the same import (avoiding the double count applies only when DOEFF101 judges).
    let dir = architecture_repo(&files, "");
    let toml = std::fs::read_to_string(dir.path().join("pyproject.toml")).unwrap().replace("\"DOEFF101\", ", "");
    std::fs::write(dir.path().join("pyproject.toml"), toml).unwrap();
    let (_, report) = editor(dir.path());
    assert!(keys(&report, "DOEFF116").contains(&"app/custody/intent/peek.hy::DOEFF116::app.billing.core.rate.rate".to_string()));
}

#[test]
fn architecture_misreadings_and_double_declarations_are_config_errors() {
    let dir = architecture_repo(&[], "");
    std::fs::write(dir.path().join("architecture.hy"), "(defarchitecture s :root \"app\" :layers [(layer core)])\n(defservice a {:layers [ghost]})\n(defservice a {})\n").unwrap();
    let (code, _, stderr) = run(dir.path(), &["--output-format", "editor-json", "--no-log"], None);
    assert_eq!(code, 2);
    assert!(stderr.contains("ghost") && stderr.contains("service a is declared twice") && stderr.contains("architecture.hy:3:1"), "{}", stderr);
    // Declaring layers in both TOML and architecture.hy is an error (the declaration lives in one place).
    let dir = architecture_repo(&[], "[tool.doeff-linter.layers]\norder = [\"core\"]\npaths = { core = \"app/core\" }\n");
    let (code, _, stderr) = run(dir.path(), &["--output-format", "editor-json", "--no-log"], None);
    assert_eq!(code, 2);
    assert!(stderr.contains("duplicate declaration"), "{}", stderr);
    // A repo without architecture.hy stays as before (the editor-json architecture is null).
    let (_, report) = editor(repo(&[], "").path());
    assert_eq!(report["architecture"], Value::Null);
}

#[test]
fn only_the_assembly_layer_may_read_a_dependency_protocol() {
    // Rule: only in an assembling entry, the protocol of a dependency declared in :depends-on (a translation handler) may also be read.
    let dir = tempfile::TempDir::new().unwrap();
    std::fs::write(
        dir.path().join("architecture.hy"),
        r#"(defarchitecture sample
  :root "app"
  :layers [(layer core :roles [judgment type])
           (layer intent :roles [intent type])
           (layer protocol :roles [protocol])
           (layer entry :roles [entry] :dependency-layers [intent protocol])])
(defservice automation "Automation" {:depends-on [messaging] :layers [core intent protocol entry]})
(defservice messaging "Mail" {:layers [core intent protocol]})
(defservice ledger "Ledger" {:layers [core intent protocol]})
"#,
    )
    .unwrap();
    std::fs::write(dir.path().join("pyproject.toml"), "[tool.doeff-linter]\nenable = [\"DOEFF116\"]\n").unwrap();
    let files = [
        ("app/messaging/protocol/reception.hy", tags("messaging", "protocol") + "(defn translate [] 1)\n"),
        ("app/messaging/intent/submit.hy", tags("messaging", "intent") + "(defclass Submit [])\n"),
        ("app/ledger/protocol/book.hy", tags("ledger", "protocol") + "(defn book [] 1)\n"),
        // entry reads the dependency's protocol and intent = passes.
        ("app/automation/entry/handlers.hy", tags("automation", "entry") + "(import app.messaging.protocol.reception [translate])\n(import app.messaging.intent.submit [Submit])\n(defn handlers [] 1)\n"),
        // core reads the dependency's protocol = violation (outside entry only intent).
        ("app/automation/core/plan.hy", tags("automation", "judgment") + "(import app.messaging.protocol.reception [translate])\n(defn plan [] 1)\n"),
        // entry reads the protocol of a service not in the declaration = violation.
        ("app/automation/entry/main.hy", tags("automation", "entry") + "(import app.ledger.protocol.book [book])\n(defn main [] 1)\n"),
    ];
    for (rel, text) in &files {
        let path = dir.path().join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
    let (code, report) = editor(dir.path());
    assert_eq!(
        keys(&report, "DOEFF116"),
        vec![
            "app/automation/core/plan.hy::DOEFF116::app.messaging.protocol.reception.translate",
            "app/automation/entry/main.hy::DOEFF116::app.ledger.protocol.book.book"
        ]
    );
    assert_eq!(code, 1);
    let core = violation(&report, "app/automation/core/plan.hy::DOEFF116::app.messaging.protocol.reception.translate");
    assert!(core["message"].as_str().unwrap().contains("the only layer-core reads allowed in a dependency are intent"), "{}", core["message"]);
    assert!(core["explanation"]["reason"].as_str().unwrap().contains("a layer that :dependency-layers in the layer of architecture.hy widens"), "{}", core["explanation"]["reason"]);
    // A nonexistent layer name is a config error.
    let text = std::fs::read_to_string(dir.path().join("architecture.hy")).unwrap().replace(":dependency-layers [intent protocol]", ":dependency-layers [intent ghost]");
    std::fs::write(dir.path().join("architecture.hy"), text).unwrap();
    let (code, _, stderr) = run(dir.path(), &["--output-format", "editor-json", "--no-log"], None);
    assert_eq!(code, 2);
    assert!(stderr.contains("ghost in :dependency-layers of layer"), "{}", stderr);
}

#[test]
fn forbid_shared_service_imports_blocks_shared_reading_services_and_keeps_default() {
    let build = |extra_arch: &str, files: &[(&str, String)]| {
        let dir = tempfile::TempDir::new().unwrap();
        let arch = format!(
            r#"(defarchitecture sample
  :root "app"
  :layers [(layer core :roles [judgment type] :imports [core intent])
           (layer intent :roles [intent type] :imports [intent] :types-only True)
           (layer protocol :roles [protocol] :imports [protocol intent foundation])
           (layer foundation :roles [foundation] :imports [foundation])]
  :shared "shared"
  :foundation foundation{extra_arch})
(defservice billing "Billing" {{:layers [core intent protocol]}})
"#
        );
        std::fs::write(dir.path().join("architecture.hy"), arch).unwrap();
        std::fs::write(dir.path().join("pyproject.toml"), "[tool.doeff-linter]\nenable = [\"DOEFF101\", \"DOEFF116\", \"DOEFF117\"]\n").unwrap();
        for (rel, text) in files {
            let path = dir.path().join(rel);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        dir
    };
    let rejecting_files = [
        ("app/billing/intent/charge.hy", tags("billing", "intent") + "(defclass Charge [])\n"),
        ("app/billing/core/decide.hy", tags("billing", "judgment") + "(import app.shared.intent.common [Common])\n(defn decide [] 1)\n"),
        ("app/foundation/io.hy", tags("io", "foundation") + "(defn send [] 1)\n"),
        // Rejecting: shared intent and shared core import from service billing.
        ("app/shared/intent/common.hy", tags("shared", "type") + "(import app.billing.intent.charge [Charge])\n(defclass Common [])\n"),
        ("app/shared/core/helper.hy", tags("shared", "judgment") + "(import app.shared.intent.common [Common])\n(import app.billing.core.decide [decide])\n(defn help [] 1)\n"),
        // Passing: shared protocol imports foundation.
        ("app/shared/protocol/wire.hy", tags("shared", "protocol") + "(import app.foundation.io [send])\n(defn wire [] 1)\n"),
    ];
    // With :forbid-shared-service-imports True, shared -> service imports fail DOEFF116 while shared -> shared, shared -> foundation, and service -> shared pass.
    let dir = build("\n  :forbid-shared-service-imports True", &rejecting_files);
    let (code, report) = editor(dir.path());
    assert_eq!(code, 1, "{}", report);
    assert!(keys(&report, "DOEFF101").is_empty(), "{}", report);
    assert!(keys(&report, "DOEFF117").is_empty(), "{}", report);
    assert_eq!(
        keys(&report, "DOEFF116"),
        vec![
            "app/shared/core/helper.hy::DOEFF116::app.billing.core.decide.decide",
            "app/shared/intent/common.hy::DOEFF116::app.billing.intent.charge.Charge",
        ]
    );
    let hit = violation(&report, "app/shared/intent/common.hy::DOEFF116::app.billing.intent.charge.Charge");
    assert!(hit["message"].as_str().unwrap().contains(":forbid-shared-service-imports"), "{}", hit["message"]);
    assert!(hit["explanation"]["reason"].as_str().unwrap().contains(":forbid-shared-service-imports"), "{}", hit["explanation"]["reason"]);
    assert!(hit["hint"].as_str().unwrap().contains("shared cannot depend on a service"), "{}", hit["hint"]);
    assert!(!hit["hint"].as_str().unwrap().contains(":depends-on"), "{}", hit["hint"]);

    // Passing fixture: shared only imports shared and foundation, and service imports shared -> 0 violations.
    let passing_files = [
        ("app/billing/intent/charge.hy", tags("billing", "intent") + "(defclass Charge [])\n"),
        ("app/billing/core/decide.hy", tags("billing", "judgment") + "(import app.shared.intent.common [Common])\n(defn decide [] 1)\n"),
        ("app/foundation/io.hy", tags("io", "foundation") + "(defn send [] 1)\n"),
        ("app/shared/intent/common.hy", tags("shared", "type") + "(defclass Common [])\n"),
        ("app/shared/core/helper.hy", tags("shared", "judgment") + "(import app.shared.intent.common [Common])\n(defn help [] 1)\n"),
        ("app/shared/protocol/wire.hy", tags("shared", "protocol") + "(import app.foundation.io [send])\n(defn wire [] 1)\n"),
    ];
    let pass_dir = build("\n  :forbid-shared-service-imports True", &passing_files);
    let (code, report) = editor(pass_dir.path());
    assert_eq!(code, 0, "{}", report);
    assert!(keys(&report, "DOEFF116").is_empty(), "{}", report);

    // Default (key omitted) preserves existing behavior: shared importing a service is not flagged by DOEFF116.
    let default_dir = build("", &rejecting_files);
    let (code, report) = editor(default_dir.path());
    assert_eq!(code, 0, "{}", report);
    assert!(keys(&report, "DOEFF116").is_empty(), "{}", report);
}

#[test]
fn placed_layers_depend_only_on_placed_modules() {
    // Modules of the :placed-dependencies layers (service and shared) do not read modules outside the layer locations under root.
    let dir = tempfile::TempDir::new().unwrap();
    std::fs::write(
        dir.path().join("architecture.hy"),
        r#"(defarchitecture sample
  :root "app"
  :layers [(layer core :roles [judgment type])
           (layer intent :roles [intent type])
           (layer foundation :roles [foundation])
           (layer entry :roles [entry])]
  :shared "shared"
  :foundation foundation
  :placed-dependencies [core intent])
(defservice billing "Billing" {:layers [core intent entry]})
"#,
    )
    .unwrap();
    std::fs::write(dir.path().join("pyproject.toml"), "[tool.doeff-linter]\nenable = [\"DOEFF140\"]\n").unwrap();
    let files = [
        // Outside the locations: a module directly under a service dir, a module inside a dir not in the declaration, and a module outside the locations inside a package.
        ("app/billing/vocabulary.hy", "(setv WORD \"billing\")\n".to_string()),
        ("app/billing/model/row.hy", "(setv ROW 1)\n".to_string()),
        ("app/billing/views/__init__.py", "".to_string()),
        ("app/billing/intent/charge.hy", tags("billing", "intent") + "(defclass Charge [])\n"),
        ("app/foundation/store.hy", tags("io", "foundation") + "(defn store [] 1)\n"),
        ("elsewhere/lib.hy", "(setv LIB 1)\n".to_string()),
        // Violation: reading the same module twice is still one hit; a name import resolves to the owner module.
        (
            "app/billing/core/decide.hy",
            tags("billing", "judgment")
                + "(import app.billing.vocabulary [WORD])\n(import app.billing.vocabulary)\n(import app.billing.intent.charge [Charge])\n(import elsewhere.lib [LIB])\n(import json)\n(defn decide [] 1)\n",
        ),
        // Violation: the shared layer is the same as a service (reading a module inside a dir not in the declaration).
        ("app/shared/intent/names.hy", tags("shared", "intent") + "(import app.billing.model.row [ROW])\n(defclass Name [])\n"),
        // Passes: a package marker (a bundle of dirs before the location is decided) is not counted, and a layer not in :placed-dependencies (entry) is not checked.
        ("app/billing/core/views.hy", tags("billing", "judgment") + "(import app.billing.views)\n(defn views [] 1)\n"),
        ("app/billing/entry/main.hy", tags("billing", "entry") + "(import app.billing.vocabulary [WORD])\n(defn main [] 1)\n"),
    ];
    for (rel, text) in &files {
        let path = dir.path().join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
    let (code, report) = editor(dir.path());
    assert_eq!(
        keys(&report, "DOEFF140"),
        vec!["app/billing/core/decide.hy::DOEFF140::app.billing.vocabulary", "app/shared/intent/names.hy::DOEFF140::app.billing.model.row"]
    );
    assert_eq!(code, 1);
    let decide = violation(&report, "app/billing/core/decide.hy::DOEFF140::app.billing.vocabulary");
    assert!(decide["message"].as_str().unwrap().contains("app/billing/vocabulary.hy"), "{}", decide["message"]);
    assert_eq!(decide["range"]["start"]["line"], 1, "shown at the first import");
    // A run with one given file also gives the same single hit (the judgment is decided only by the given file's imports and location).
    let (_, stdout, _) = run(dir.path(), &["--output-format", "editor-json", "--no-log", "--whole-repo-rules", "app/billing/core/decide.hy"], None);
    let single: Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(keys(&single, "DOEFF140"), vec!["app/billing/core/decide.hy::DOEFF140::app.billing.vocabulary"]);
    // A layer name not in the declaration, and the foundation layer, are config errors.
    for (bad, said) in [("[core ghost]", "ghost in :placed-dependencies is not in :layers"), ("[core foundation]", "foundation in :placed-dependencies is a :foundation layer")] {
        let text = std::fs::read_to_string(dir.path().join("architecture.hy")).unwrap().replace(":placed-dependencies [core intent]", &format!(":placed-dependencies {}", bad));
        let broken = tempfile::TempDir::new().unwrap();
        std::fs::write(broken.path().join("architecture.hy"), text).unwrap();
        std::fs::write(broken.path().join("pyproject.toml"), "[tool.doeff-linter]\nenable = [\"DOEFF140\"]\n").unwrap();
        let (code, _, stderr) = run(broken.path(), &["--output-format", "editor-json", "--no-log"], None);
        assert_eq!(code, 2, "{}", stderr);
        assert!(stderr.contains(said), "{}", stderr);
    }
}

/// Modules under the :verification-environment dir (a simulation environment — a location that is not a service) do not become DOEFF114 or 115.
/// Only one is accepted, and the judgment of other locations does not change. The same name as a service is a config error.
#[test]
fn verification_environment_is_a_declared_non_service_place() {
    let files = [
        ("app/sim/world.hy", tags("sim", "entry") + "(defn world [] 1)\n"),
        ("app/sim/peers/jev.hy", tags("sim", "foundation") + "(defn peer [] 1)\n"),
        ("app/sim/tests/test_world.hy", "(defn test-world [] 1)\n".to_string()),
        ("app/old/anything.hy", "(defn legacy [] 1)\n".to_string()),
    ];
    let dir = architecture_repo(&files, "");
    let path = dir.path().join("architecture.hy");
    let text = std::fs::read_to_string(&path).unwrap().replace(":foundation foundation)", ":foundation foundation\n  :verification-environment \"sim\")");
    std::fs::write(&path, text).unwrap();
    let (_, report) = editor(dir.path());
    assert_eq!(keys(&report, "DOEFF114"), vec!["app/old/anything.hy::DOEFF114"]);
    assert_eq!(keys(&report, "DOEFF115"), vec!["app/old::DOEFF115"]);

    // The same name as a service dir is a config error (the location judgment would read two ways).
    let dir = architecture_repo(&files, "");
    let path = dir.path().join("architecture.hy");
    let text = std::fs::read_to_string(&path).unwrap().replace(":foundation foundation)", ":foundation foundation\n  :verification-environment \"billing\")");
    std::fs::write(&path, text).unwrap();
    let (code, _, stderr) = run(dir.path(), &["--output-format", "editor-json", "--no-log"], None);
    assert_eq!(code, 2, "{}", stderr);
    assert!(stderr.contains(":verification-environment billing cannot have the same name as a declared service's dir"), "{}", stderr);
}
