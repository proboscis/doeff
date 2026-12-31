//! Tables and verification handlers that answer intent effects.

use super::*;

/// K4: gaps in the coverage of intent effects (DOEFF165, the K3 table) fail as critical. Existing gaps are listed in the registry
/// (a dir with one key per file), and listed gaps drop to warning. Charge and Refund are both not emitted by tests and have no answerer (gaps) —
/// only Refund is listed in the registry. Settle has all 3 columns filled and does not appear (silent example, #1818).
#[test]
fn intent_effect_coverage_gaps_are_red_unless_registered() {
    let intent = |name: &str| {
        format!("(defeffect {} \"{}\" {{:fields [amount] :answer int :tags {{:context \"billing\" :role \"intent\"}}}})\n", name, name)
    };
    // Silent example: Settle has all 3 columns filled — a deftest emits it, and the translation layer's (here entry) settle-reads is reached
    // from both the simulation root (a file of the assembly layer) and the production entry (production-handlers of the assembly file).
    let files = [
        ("app/foundation/host.hy", tags("shared", "foundation") + "(defk with-host [body] body)\n"),
        ("app/billing/intent/effects.hy", intent("Charge") + &intent("Refund") + &intent("Settle")),
        (
            "app/billing/entry/translate.hy",
            tags("billing", "entry")
                + "(require doeff-hy.macros [defhandler])\n(import app.billing.intent.effects [Settle])\n\
                   (defhandler settle-reads []\n  (Settle [amount] (resume amount)))\n",
        ),
        (
            "app/billing/entry/handler_sets.hy",
            tags("billing", "entry") + "(import app.billing.entry.translate [settle-reads])\n(defk production-handlers [] [settle-reads])\n",
        ),
        ("app/billing/tests/test_settle.hy", "(import app.billing.intent.effects [Settle])\n(deftest test-settle (Settle 1))\n".to_string()),
    ];
    let dir = world_repo_with(&files, "", "[\"DOEFF165\"]");
    let arch_path = dir.path().join("architecture.hy");
    let declarations = ":foundation foundation\n  :verification-environment \"sim\"\n  \
                        :business-fakes {:simulation [\"app/sim/**\"] :assembly [\"app/*/entry/**\"] :tests [\"**/tests/**\"] \
                        :production [\"app/**\"] :business-modules [\"app.billing\"] :sets [\"app/*/entry/handler_sets.hy\"] \
                        :production-prefix \"production\"}\n  \
                        :assembly-shape {:translation-point \"with-*-translation\" :retired-function \"handlers-of\" \
                        :translations \"TRANSLATION-HANDLERS\" :translation-layer \"entry\" :intent-layer \"intent\"}";
    let text = std::fs::read_to_string(&arch_path)
        .unwrap()
        .replace(":foundation foundation", declarations)
        .replace("(layer entry", "(layer intent :roles [intent] :imports [core intent])\n           (layer entry")
        .replace("(defservice billing \"Billing\" {:layers [core entry]})", "(defservice billing \"Billing\" {:layers [core intent entry]})");
    std::fs::write(&arch_path, text).unwrap();
    let pyproject = dir.path().join("pyproject.toml");
    let settings = std::fs::read_to_string(&pyproject).unwrap() + "[tool.doeff-linter.registry]\ndirs = [\"registry/EFFECT-COVERAGE-BREACHES\"]\n";
    std::fs::write(&pyproject, settings).unwrap();
    let registry = dir.path().join("registry/EFFECT-COVERAGE-BREACHES");
    std::fs::create_dir_all(&registry).unwrap();
    std::fs::write(
        registry.join("refund.txt"),
        "app/billing/intent/effects.hy::DOEFF165::billing::app.billing.intent.effects.Refund\nA known gap (a test sample)\n",
    )
    .unwrap();
    let (_, report) = editor(dir.path());
    let charge = "app/billing/intent/effects.hy::DOEFF165::billing::app.billing.intent.effects.Charge";
    let refund = "app/billing/intent/effects.hy::DOEFF165::billing::app.billing.intent.effects.Refund";
    // Exact match: Settle, with 3 filled columns, does not appear.
    assert_eq!(keys(&report, "DOEFF165"), vec![charge, refund], "{}", report);
    let new_gap = violation(&report, charge);
    assert_eq!(new_gap["severity"], "error", "{}", new_gap);
    assert_eq!(new_gap["level"], "critical", "{}", new_gap);
    let known = violation(&report, refund);
    assert_eq!(known["severity"], "warning", "{}", known);
    assert_eq!(known["registered"], true, "{}", known);
}

/// A temporary repo with the DOEFF206 declarations (:verification-environment "sim", the 4 tables of :business-fakes, the intent layer of :assembly-shape).
/// The billing service has layer intent, the effects Charge, Refund, Settle, and Ship are layer intent, and Now is a foundation effect.
fn intent_fake_repo(files: &[(&str, String)], registry: Option<(&str, &str)>) -> tempfile::TempDir {
    intent_fake_repo_enabling(files, registry, "[\"DOEFF206\"]")
}

/// The same repo as `intent_fake_repo`, with the rules to apply selected by `enable`.
fn intent_fake_repo_enabling(files: &[(&str, String)], registry: Option<(&str, &str)>, enable: &str) -> tempfile::TempDir {
    let intent = |name: &str| format!("(defeffect {} \"{}\" {{:fields [amount] :answer int :tags {{:context \"billing\" :role \"intent\"}}}})\n", name, name);
    let mut all: Vec<(&str, String)> = vec![
        ("app/foundation/host.hy", tags("shared", "foundation") + "(defk with-host [body] body)\n"),
        ("app/foundation/clock_effects.hy", tags("shared", "foundation") + "(defeffect Now \"Clock\" {:fields [] :answer int :tags {:context \"shared\" :role \"foundation\"}})\n"),
        ("app/billing/intent/effects.hy", intent("Charge") + &intent("Refund") + &intent("Settle") + &intent("Ship")),
    ];
    all.extend(files.iter().cloned());
    let dir = world_repo_with(&all, "", enable);
    let arch_path = dir.path().join("architecture.hy");
    let declarations = ":foundation foundation\n  :verification-environment \"sim\"\n  \
                        :business-fakes {:simulation [\"app/sim/**\"] :assembly [\"app/*/entry/**\"] :tests [\"**/tests/**\"] \
                        :production [\"app/**\"] :business-modules [\"app.billing\"] \
                        :external-effects \"tables/EXTERNAL-EFFECTS\" :counterexamples \"tables/COUNTEREXAMPLES\" \
                        :lower-layer-passages \"tables/LOWER-LAYER-PASSAGES\" :test-only-fakes \"tables/TEST-ONLY-FAKES\"}\n  \
                        :assembly-shape {:translation-point \"with-*-translation\" :retired-function \"handlers-of\" \
                        :translations \"TRANSLATION-HANDLERS\" :translation-layer \"entry\" :intent-layer \"intent\"}";
    let text = std::fs::read_to_string(&arch_path)
        .unwrap()
        .replace(":foundation foundation", declarations)
        .replace("(layer entry", "(layer intent :roles [intent] :imports [core intent])\n           (layer entry")
        .replace("(defservice billing \"Billing\" {:layers [core entry]})", "(defservice billing \"Billing\" {:layers [core intent entry]})");
    std::fs::write(&arch_path, text).unwrap();
    for table in ["EXTERNAL-EFFECTS", "COUNTEREXAMPLES", "LOWER-LAYER-PASSAGES", "TEST-ONLY-FAKES"] {
        std::fs::create_dir_all(dir.path().join("tables").join(table)).unwrap();
    }
    if let Some((name, key)) = registry {
        let pyproject = dir.path().join("pyproject.toml");
        let settings = std::fs::read_to_string(&pyproject).unwrap() + "[tool.doeff-linter.registry]\ndirs = [\"registry/BREACHES\"]\n";
        std::fs::write(&pyproject, settings).unwrap();
        let registry = dir.path().join("registry/BREACHES");
        std::fs::create_dir_all(&registry).unwrap();
        std::fs::write(registry.join(name), format!("{}\nTry listing it as a known hit (a sample showing it is not lowered)\n", key)).unwrap();
    }
    dir
}

/// DOEFF206 (a): if a row of a table that lets violations through (the external-world table, the table passing lower layers, the test-only fakes table) passes an intent-layer effect,
/// critical at that row's file position. A row passing a foundation effect does not fire.
#[test]
fn tables_passing_intent_effects_are_critical_at_the_row() {
    let files = [
        ("tables/EXTERNAL-EFFECTS/charge.txt", "app.billing.intent.effects.Charge\nAn outside party (an intent effect claimed as such)\n".to_string()),
        ("tables/EXTERNAL-EFFECTS/now.txt", "app.foundation.clock_effects.Now\nClock (a foundation effect — does not fire)\n".to_string()),
        (
            "tables/LOWER-LAYER-PASSAGES/refund.txt",
            "app/sim/route.hy::route-refund::app.billing.intent.effects.Refund\nRouting (an intent effect — fires)\n".to_string(),
        ),
        (
            "tables/TEST-ONLY-FAKES/settle.txt",
            "app/billing/tests/test_settle.hy::fake-settle::app.billing.intent.effects.Settle\nTest-only fake (an intent effect — fires)\n".to_string(),
        ),
        ("tables/TEST-ONLY-FAKES/now.txt", "app/billing/tests/test_clock.hy::fake-now::app.foundation.clock_effects.Now\nA foundation effect (does not fire)\n".to_string()),
    ];
    let dir = intent_fake_repo(&files, None);
    let (_, report) = editor(dir.path());
    assert_eq!(report["errors"], serde_json::json!([]), "{}", report["errors"]);
    let external = "tables/EXTERNAL-EFFECTS/charge.txt::DOEFF206::pass:app.billing.intent.effects.Charge";
    let lower = "tables/LOWER-LAYER-PASSAGES/refund.txt::DOEFF206::pass:app/sim/route.hy::route-refund::app.billing.intent.effects.Refund";
    let test_only = "tables/TEST-ONLY-FAKES/settle.txt::DOEFF206::pass:app/billing/tests/test_settle.hy::fake-settle::app.billing.intent.effects.Settle";
    assert_eq!(keys(&report, "DOEFF206"), vec![external, lower, test_only], "{}", report);
    for key in [external, lower, test_only] {
        let found = violation(&report, key);
        assert_eq!(found["severity"], "error", "{}", found);
        assert_eq!(found["level"], "critical", "{}", found);
    }
    assert!(violation(&report, external)["message"].as_str().unwrap().contains("passes the intent-layer effect app.billing.intent.effects.Charge"), "{}", report);
}

/// DOEFF206 (b): critical if a handler in the verification-environment dir answers an intent-layer effect on its own.
/// Silent examples: a tap that resumes the re-performed answer as is (including re-performing under an alias of the received effect), a broken clause whose key is in the counterexample table, a clause answering a foundation effect, and the same clause outside the verification environment (the production side).
/// Firing examples: its own value, resuming with a changed re-performed answer, and a clause that passes its own value in one branch.
#[test]
fn verification_handlers_answering_intent_effects_are_critical_except_pass_through_taps() {
    let files = [
        (
            "app/sim/fake_billing.hy",
            "(import app.billing.intent.effects [Charge Refund Settle Ship])\n(import app.foundation.clock_effects [Now])\n\
             (defhandler fake-charge (Charge [amount] (resume 0)))\n\
             (defhandler watch-refund (Refund [amount] (<- answer int effect) (resume answer)))\n\
             (defhandler watch-settle (Settle [amount] (<- answer (Settle amount)) (resume answer)))\n\
             (defhandler alias-charge (Charge [amount] (val request effect) (<- answer request) (resume answer)))\n\
             (defhandler bend-settle (Settle [amount] (<- answer (Settle amount)) (resume (+ answer 1))))\n\
             (defhandler swap-refund (Refund [amount] (<- answer effect) (<- other (Refund 1)) (resume other)))\n\
             (defhandler maybe-refund (Refund [amount] (if (> amount 9) (resume 0) (do (<- answer effect) (resume answer)))))\n\
             (defhandler broken-ship (Ship [amount] (resume 0)))\n\
             (defhandler sim-clock (Now [] (resume 0)))\n"
                .to_string(),
        ),
        (
            "app/billing/entry/translate.hy",
            tags("billing", "entry") + "(import app.billing.intent.effects [Charge])\n(defhandler charge-reads (Charge [amount] (resume 0)))\n",
        ),
        ("tables/COUNTEREXAMPLES/ship.txt", "app/sim/fake_billing.hy::broken-ship::app.billing.intent.effects.Ship\nA broken handler that returns 0 for a shipment\n".to_string()),
    ];
    let dir = intent_fake_repo(&files, None);
    let (_, report) = editor(dir.path());
    assert_eq!(report["errors"], serde_json::json!([]), "{}", report["errors"]);
    let key = |handler: &str, effect: &str| format!("app/sim/fake_billing.hy::DOEFF206::verification:{}::app.billing.intent.effects.{}", handler, effect);
    let mut expected = vec![key("bend-settle", "Settle"), key("fake-charge", "Charge"), key("maybe-refund", "Refund")];
    expected.push(key("swap-refund", "Refund"));
    expected.sort();
    assert_eq!(keys(&report, "DOEFF206"), expected, "{}", report);
    let found = violation(&report, &key("fake-charge", "Charge"));
    assert_eq!(found["level"], "critical", "{}", found);
    assert!(found["message"].as_str().unwrap().contains("by itself"), "{}", found);
}

/// Failure case: merely replacing the effect's import spelling with an entry that re-exports from the defining module (the root of `app.billing` —
/// the `X as X` under TYPE_CHECKING and the `__getattr__` name -> module table) leaves the counterexample table row (keyed by the defining spelling) still hitting, and
/// the layer judgment (whether it is an intent effect) does not change either. An implementation keyed by spelling would fail to match broken-ship's entry spelling to the table and give an old row (DOEFF176) and a
/// DOEFF206 hit, and the entry-spelled Charge would not be read as intent, so fake-charge's DOEFF206 would vanish.
#[test]
fn reimporting_an_effect_through_a_reexporting_entry_keeps_table_rows_and_layers() {
    let entry = "from importlib import import_module\nfrom typing import TYPE_CHECKING\n\nif TYPE_CHECKING:\n    \
                 from app.billing.intent.effects import Charge as Charge\n\n\
                 _LAZY_EXPORTS = {\"Charge\": \"app.billing.intent.effects\", \"Ship\": \"app.billing.intent.effects\"}\n\n\n\
                 def __getattr__(name):\n    return getattr(import_module(_LAZY_EXPORTS[name]), name)\n";
    for spelled in ["app.billing.intent.effects", "app.billing"] {
        let files = [
            ("app/billing/__init__.py", entry.to_string()),
            (
                "app/sim/fake_billing.hy",
                format!(
                    "(import {} [Charge Ship])\n(defhandler fake-charge (Charge [amount] (resume 0)))\n(defhandler broken-ship (Ship [amount] (resume 0)))\n",
                    spelled
                ),
            ),
            ("tables/COUNTEREXAMPLES/ship.txt", "app/sim/fake_billing.hy::broken-ship::app.billing.intent.effects.Ship\nA broken handler that returns 0 for a shipment\n".to_string()),
        ];
        let dir = intent_fake_repo_enabling(&files, None, "[\"DOEFF143\", \"DOEFF176\", \"DOEFF206\"]");
        let (_, report) = editor(dir.path());
        assert_eq!(report["errors"], serde_json::json!([]), "{}: {}", spelled, report["errors"]);
        // The notice detail stays as the clause's written spelling. Reading it as intent (fake-charge fires) and hitting the table row (broken-ship does not fire) do not depend on the spelling.
        assert_eq!(
            keys(&report, "DOEFF206"),
            vec![format!("app/sim/fake_billing.hy::DOEFF206::verification:fake-charge::{}.Charge", spelled)],
            "{}: {}",
            spelled,
            report
        );
        let fakes = keys(&report, "DOEFF143");
        assert!(fakes.iter().all(|k| !k.contains("broken-ship")), "{}: {:?}", spelled, fakes);
        assert_eq!(keys(&report, "DOEFF176"), Vec::<String>::new(), "{}: {}", spelled, report);
    }
}

/// An effect name that cannot be resolved (the defining module's file is missing) is matched by its spelling, and the failure to resolve is put in errors (it does not silently fall back to the spelling).
#[test]
fn an_effect_whose_origin_cannot_be_traced_is_reported() {
    let files = [(
        "app/sim/fake_billing.hy",
        "(import app.gone.effects [Charge])\n(defhandler fake-charge (Charge [amount] (resume 0)))\n".to_string(),
    )];
    let dir = intent_fake_repo(&files, None);
    let (_, report) = editor(dir.path());
    let errors: Vec<&str> = report["errors"].as_array().unwrap().iter().filter_map(Value::as_str).collect();
    assert!(
        errors.iter().any(|e| e.contains("app.gone.effects.Charge") && e.contains("cannot resolve the defining origin") && e.contains("fake-charge")),
        "{:?}",
        errors
    );
}

/// DOEFF206: even if a key is listed in the registry (the table of known hits), DOEFF206's hits are not lowered — error, critical, not registered.
#[test]
fn intent_fakes_in_verification_are_not_lowered_by_the_registry() {
    let files = [(
        "app/sim/fake_billing.hy",
        "(import app.billing.intent.effects [Charge])\n(defhandler fake-charge (Charge [amount] (resume 0)))\n".to_string(),
    )];
    let key = "app/sim/fake_billing.hy::DOEFF206::verification:fake-charge::app.billing.intent.effects.Charge";
    let dir = intent_fake_repo(&files, Some(("charge.txt", key)));
    let (_, report) = editor(dir.path());
    assert_eq!(keys(&report, "DOEFF206"), vec![key], "{}", report);
    let found = violation(&report, key);
    assert_eq!(found["severity"], "error", "{}", found);
    assert_eq!(found["level"], "critical", "{}", found);
    assert_eq!(found["registered"], false, "{}", found);
}
