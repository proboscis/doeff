//! The translation layer, the shape of the assembly that installs it, and what a domain layer may use of the lower layers.

use super::*;

/// The DOEFF130 repo — two services with layers core, intent, and protocol (kanban depends on shared), and pyproject.toml (`toml_extra` appended at the end).
fn translation_repo(files: &[(&str, &str)], toml_extra: &str) -> tempfile::TempDir {
    let dir = tempfile::TempDir::new().unwrap();
    std::fs::write(
        dir.path().join("architecture.hy"),
        r#"(defarchitecture sample
  :root "app"
  :layers [(layer core :roles [judgment program type])
           (layer intent :roles [intent type])
           (layer protocol :roles [protocol])])
(defservice kanban "Board" {:depends-on [shared] :layers [core intent protocol]})
(defservice shared "Shared" {:layers [core]})
"#,
    )
    .unwrap();
    std::fs::write(
        dir.path().join("pyproject.toml"),
        format!(
            "[tool.doeff-linter]\nenable = [\"DOEFF130\"]\n\n[[tool.doeff-linter.laws]]\nname = \"translation-targets-only-generic-foundation-effects\"\nadr = \"ADR-TEST\"\nrules = [\"DOEFF130\"]\nlayers = [\"protocol\"]\nstatement = \"protocol handlers emit only doeff's generic effects\"\n{}",
            toml_extra
        ),
    )
    .unwrap();
    for (rel, text) in files {
        let path = dir.path().join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
    dir
}

/// The DOEFF130 file set — two business intents (a defclass and a defeffect), a shared core judgment (one that emits an intent, one that forms a cycle), and a kanban protocol handler.
const TRANSLATION_FILES: [(&str, &str); 4] = [
    (
        "app/kanban/intent/board.hy",
        "(defclass ReadBoard [])\n(defeffect CreateCard \"Creates a card\" {:fields [(: title str)]})\n",
    ),
    (
        // The counterexample shape handed over by #955: a shared core function emits ReadBoard (an intent), and a protocol handler imports and calls it.
        "app/shared/core/board_view.hy",
        "(import app.kanban.intent.board [ReadBoard])\n(defk view [c] (<- b (ReadBoard)) b)\n(defk deep [c] (<- v (view c)) v)\n(defk ping [n] (<- x (pong n)) x)\n(defk pong [n] (<- x (ping n)) x)\n",
    ),
    (
        // A business flow (a layer-core program) emitting an intent is correct — it is outside protocol, so it does not hit.
        "app/kanban/core/flow.hy",
        "(import app.kanban.intent.board [CreateCard])\n(defk open-card [t] (<- c (CreateCard t)) c)\n",
    ),
    (
        "app/kanban/protocol/reads.hy",
        r#"(import doeff_http [HttpRequest])
(import doeff_records.effects [PutRow])
(import app.kanban.intent.board [CreateCard ReadBoard])
(import app.shared.core.board_view [view deep ping])

;; Positive example: only re-emits the received intent into doeff's generic effects (HttpRequest, record writes).
(defk put-card [t] (<- r (PutRow "cards" t)) r)
(defhandler http-reads
  (ReadBoard []
    (<- r (HttpRequest "https://example.invalid/board"))
    (resume r))
  (CreateCard [t]
    (<- r (put-card t))
    (resume r)))

;; Counterexample: emits ReadBoard via an imported shared core function (invisible from the names in the body alone).
(defhandler board-reads
  (Lookup [c]
    (<- b (view c))
    (resume b)))

;; Counterexample: a two-step route.
(defhandler deep-reads
  (Deep [c]
    (<- b (deep c))
    (resume b)))

;; Counterexample: emits an intent directly in the body.
(defhandler card-writes
  (NewCard [t]
    (<- x (CreateCard t))
    (resume x)))

;; Counterexample: a handler of a function that takes [effect k].
(defk raw-handler [effect k]
  (<- (CreateCard "x"))
  (k effect))

;; It also stops at a cyclic call (ping <-> pong), and does not hit if the intent is not reached.
(defhandler loops
  (Spin [n]
    (<- x (ping n))
    (resume x)))
"#,
    ),
];

#[test]
fn a_translation_handler_that_emits_a_business_intent_is_an_error() {
    // A layer-protocol handler emits only doeff's generic effects, and does not emit layer-intent types (business intents).
    // Inference follows through imported defks — closing a shape that slips past a check on names in the body alone (DOEFF201, check_business_fakes.hy).
    let dir = translation_repo(&TRANSLATION_FILES, "");
    let (code, report) = editor(dir.path());
    assert_eq!(
        keys(&report, "DOEFF130"),
        vec![
            "app/kanban/protocol/reads.hy::translation-targets-only-generic-foundation-effects::board_reads::app.kanban.intent.board.ReadBoard",
            "app/kanban/protocol/reads.hy::translation-targets-only-generic-foundation-effects::card_writes::app.kanban.intent.board.CreateCard",
            "app/kanban/protocol/reads.hy::translation-targets-only-generic-foundation-effects::deep_reads::app.kanban.intent.board.ReadBoard",
            "app/kanban/protocol/reads.hy::translation-targets-only-generic-foundation-effects::raw_handler::app.kanban.intent.board.CreateCard",
        ]
    );
    assert_eq!(code, 1);
    let via = violation(&report, "app/kanban/protocol/reads.hy::translation-targets-only-generic-foundation-effects::board_reads::app.kanban.intent.board.ReadBoard");
    assert_eq!(via["severity"], "error");
    // Location = in the handler body, the first call that leads to the intent (view in (view c) — line 18, 0-based).
    assert_eq!(via["range"]["start"]["line"], 18);
    assert!(via["message"].as_str().unwrap().contains("handler board-reads (layer protocol) goes through view and emits, from layer intent, the business intent ReadBoard"), "{}", via["message"]);
    assert_eq!(via["explanation"]["subject"], "handler board-reads (layer protocol) emits intent ReadBoard of layer intent via view");
    assert_eq!(via["explanation"]["law_statement"], "protocol handlers emit only doeff's generic effects");
    let deep = violation(&report, "app/kanban/protocol/reads.hy::translation-targets-only-generic-foundation-effects::deep_reads::app.kanban.intent.board.ReadBoard");
    assert!(deep["message"].as_str().unwrap().contains("goes through deep → view and emits"), "{}", deep["message"]);
    let direct = violation(&report, "app/kanban/protocol/reads.hy::translation-targets-only-generic-foundation-effects::card_writes::app.kanban.intent.board.CreateCard");
    assert!(direct["message"].as_str().unwrap().contains("handler card-writes (layer protocol) emits, from layer intent, the business intent CreateCard"), "{}", direct["message"]);

    // A pre-save single-file run (editor) also gives the same 4 hits.
    let source = TRANSLATION_FILES[3].1;
    let (_, stdout, stderr) = run(dir.path(), &["--output-format", "editor-json", "--no-log", "--stdin", "--path", "app/kanban/protocol/reads.hy"], Some(source));
    let single: Value = serde_json::from_str(&stdout).unwrap_or_else(|e| panic!("{}: {}\n{}", e, stdout, stderr));
    assert_eq!(keys(&single, "DOEFF130"), keys(&report, "DOEFF130"));
}

#[test]
fn a_translation_handler_may_emit_another_services_public_intent() {
    // Decision (aligned with DOEFF156's "other services' public effects"): what is stopped is only the intent of the same service as the handler.
    // Emitting another service's intent (a public contract) is the translation's job — e.g. a durable translation emits the mail intake intent (#1508).
    let files = [
        ("app/kanban/intent/board.hy", "(defclass ReadBoard [])\n"),
        ("app/orders/intent/orders.hy", "(defclass PlaceOrder [])\n"),
        (
            "app/kanban/protocol/reads.hy",
            r#"(import app.kanban.intent.board [ReadBoard])
(import app.orders.intent.orders [PlaceOrder])

;; Positive example: emits another service's (orders) public intent.
(defhandler order-bridge
  (Bridge [x]
    (<- r (PlaceOrder))
    (resume r)))

;; Counterexample: emits its own service's (kanban) intent — an error as before.
(defhandler own-reads
  (Lookup [c]
    (<- b (ReadBoard))
    (resume b)))
"#,
        ),
    ];
    let dir = translation_repo(&files, "");
    std::fs::write(
        dir.path().join("architecture.hy"),
        r#"(defarchitecture sample
  :root "app"
  :layers [(layer core :roles [judgment program type])
           (layer intent :roles [intent type])
           (layer protocol :roles [protocol])])
(defservice kanban "Board" {:depends-on [orders] :layers [core intent protocol]})
(defservice orders "Orders" {:layers [core intent protocol]})
"#,
    )
    .unwrap();
    let (_, report) = editor(dir.path());
    assert_eq!(
        keys(&report, "DOEFF130"),
        vec!["app/kanban/protocol/reads.hy::translation-targets-only-generic-foundation-effects::own_reads::app.kanban.intent.board.ReadBoard"]
    );
}

#[test]
fn translation_effects_depth_and_layers_are_configured() {
    // The limit on the steps followed is a setting — with 0, only the intent emitted directly in the handler body.
    let dir = translation_repo(&TRANSLATION_FILES, "\n[tool.doeff-linter.translation_effects]\nmax_depth = 1\n");
    let (_, report) = editor(dir.path());
    assert_eq!(
        keys(&report, "DOEFF130"),
        vec![
            "app/kanban/protocol/reads.hy::translation-targets-only-generic-foundation-effects::board_reads::app.kanban.intent.board.ReadBoard",
            "app/kanban/protocol/reads.hy::translation-targets-only-generic-foundation-effects::card_writes::app.kanban.intent.board.CreateCard",
            "app/kanban/protocol/reads.hy::translation-targets-only-generic-foundation-effects::raw_handler::app.kanban.intent.board.CreateCard",
        ]
    );
    let dir = translation_repo(&TRANSLATION_FILES, "\n[tool.doeff-linter.translation_effects]\nmax_depth = 0\n");
    let (_, report) = editor(dir.path());
    assert_eq!(
        keys(&report, "DOEFF130"),
        vec![
            "app/kanban/protocol/reads.hy::translation-targets-only-generic-foundation-effects::card_writes::app.kanban.intent.board.CreateCard",
            "app/kanban/protocol/reads.hy::translation-targets-only-generic-foundation-effects::raw_handler::app.kanban.intent.board.CreateCard",
        ]
    );
    // If a layer name written in the section does not exist, it is a config error (so it does not silently stop hitting).
    let dir = translation_repo(&TRANSLATION_FILES, "\n[tool.doeff-linter.translation_effects]\nhandler_layers = [\"ghost\"]\n");
    let (code, _, stderr) = run(dir.path(), &["--output-format", "editor-json", "--no-log"], None);
    assert_eq!(code, 2, "{}", stderr);
    assert!(stderr.contains("translation_effects.handler_layers: layer ghost is not among the declared layers"), "{}", stderr);
}

/// A temporary repo with the DOEFF155 and 158 declarations (:business-fakes and :assembly-shape). The billing service's layers are
/// core, intent, protocol (translation layer), and entry (assembly layer). Production entry = a definition in an assembly file (app/*/entry/handler_sets.hy) whose name starts
/// with production. The intent effects are Charge and Refund (app/billing/intent/effects.hy).
fn assembly_repo(files: &[(&str, String)], enable: &str) -> tempfile::TempDir {
    let intent = |name: &str| {
        format!("(defeffect {} \"{}\" {{:fields [amount] :answer int :tags {{:context \"billing\" :role \"intent\"}}}})\n", name, name)
    };
    let mut all: Vec<(&str, String)> = vec![
        ("app/foundation/host.hy", tags("shared", "foundation") + "(defk with-host [body] body)\n"),
        ("app/billing/intent/effects.hy", intent("Charge") + &intent("Refund")),
    ];
    all.extend(files.iter().cloned());
    let dir = world_repo_with(&all, "", enable);
    let arch_path = dir.path().join("architecture.hy");
    let declarations = ":foundation foundation\n  :verification-environment \"sim\"\n  \
                        :business-fakes {:simulation [\"app/sim/**\"] :assembly [\"app/*/entry/**\"] :tests [\"**/tests/**\"] \
                        :production [\"app/**\"] :business-modules [\"app.billing\"] :sets [\"app/*/entry/handler_sets.hy\"] \
                        :production-prefix \"production\" :simulation-prefix \"emulated\"}\n  \
                        :assembly-shape {:translation-point \"with-*-translation\" :retired-function \"handlers-of\" \
                        :translations \"TRANSLATION-HANDLERS\" :translation-layer \"protocol\" :intent-layer \"intent\"}";
    let text = std::fs::read_to_string(&arch_path)
        .unwrap()
        .replace(":foundation foundation", declarations)
        .replace(
            "(layer entry",
            "(layer intent :roles [intent] :imports [core intent])\n           (layer protocol :roles [protocol] :imports [intent protocol])\n           (layer entry",
        )
        .replace("(defservice billing \"Billing\" {:layers [core entry]})", "(defservice billing \"Billing\" {:layers [core intent protocol entry]})");
    std::fs::write(&arch_path, text).unwrap();
    dir
}

/// A file placing the handler charge-reads that answers Charge (under a layer dir, billing context).
fn charge_handler(layer: &str, name: &str) -> String {
    tags("billing", layer)
        + &format!(
            "(require doeff-hy.macros [defhandler])\n(import app.billing.intent.effects [Charge])\n(defhandler {} []\n  (Charge [amount] (resume amount)))\n",
            name
        )
}

/// The production entry (production-handlers of the assembly file) lines up the handlers.
fn production_set(imports: &str, handlers: &str) -> String {
    tags("billing", "entry") + &format!("{}\n(defk production-handlers [] [{}])\n", imports, handlers)
}

/// DOEFF158: red if an answerer of an intent effect reached from the production entry is outside the translation layer; both red if two are in the translation layer
/// (firing examples). If only one translation-layer handler answers, it does not fire (silent example).
#[test]
fn intent_answerers_outside_or_doubled_in_the_translation_layer_are_red() {
    let outside = [
        ("app/billing/core/answer.hy", charge_handler("judgment", "charge-reads")),
        ("app/billing/entry/handler_sets.hy", production_set("(import app.billing.core.answer [charge-reads])", "charge-reads")),
    ];
    let dir = assembly_repo(&outside, "[\"DOEFF158\"]");
    let (_, report) = editor(dir.path());
    let hits = keys(&report, "DOEFF158");
    assert_eq!(hits.len(), 1, "{:?}\n{}", hits, report);
    assert!(hits[0].contains("outside:charge-reads"), "{:?}", hits);
    assert_eq!(violation(&report, &hits[0])["severity"], "error");

    let doubled = [
        ("app/billing/protocol/first.hy", charge_handler("protocol", "charge-reads")),
        ("app/billing/protocol/second.hy", charge_handler("protocol", "charge-again")),
        (
            "app/billing/entry/handler_sets.hy",
            production_set("(import app.billing.protocol.first [charge-reads])\n(import app.billing.protocol.second [charge-again])", "charge-reads charge-again"),
        ),
    ];
    let dir = assembly_repo(&doubled, "[\"DOEFF158\"]");
    let (_, report) = editor(dir.path());
    let hits = keys(&report, "DOEFF158");
    assert_eq!(hits.len(), 2, "{:?}\n{}", hits, report);
    assert!(hits.iter().all(|k| k.contains("shared:")), "{:?}", hits);

    let single = [
        ("app/billing/protocol/first.hy", charge_handler("protocol", "charge-reads")),
        ("app/billing/entry/handler_sets.hy", production_set("(import app.billing.protocol.first [charge-reads])", "charge-reads")),
    ];
    let dir = assembly_repo(&single, "[\"DOEFF158\"]");
    let (_, report) = editor(dir.path());
    assert!(keys(&report, "DOEFF158").is_empty(), "{:?}\n{}", keys(&report, "DOEFF158"), report);
}

/// The translation layer (protocol) places the Charge translation charge-reads and the file with its list constant TRANSLATION-HANDLERS.
fn translation_module() -> String {
    charge_handler("protocol", "charge-reads") + "(require doeff-hy.macros [val])\n(val TRANSLATION-HANDLERS [charge-reads])\n"
}

/// DOEFF155: both are red (firing examples) if the assembly layer still has a retired assembly function (:retired-function), or if the single point of the translation list lines up
/// a handler that is not a translation-list handler. If the single point of the translation list lines up only the translation layer's constant list, it does not fire (silent example).
#[test]
fn assembly_shape_breaks_are_red() {
    let retired = [
        ("app/billing/protocol/translate.hy", translation_module()),
        ("app/billing/entry/assembly.hy", tags("billing", "entry") + "(defk handlers-of [foundation] [foundation])\n"),
    ];
    let dir = assembly_repo(&retired, "[\"DOEFF155\"]");
    let (_, report) = editor(dir.path());
    let hits = keys(&report, "DOEFF155");
    assert!(hits.iter().any(|k| k.ends_with("::retired")), "{:?}\n{}", hits, report);
    assert!(hits.iter().all(|k| violation(&report, k)["severity"] == "error"), "{:?}", hits);

    let stray = [
        ("app/billing/protocol/translate.hy", translation_module()),
        (
            "app/billing/core/answer.hy",
            charge_handler("judgment", "charge-direct") + "(require doeff-hy.macros [val])\n(val DIRECT-HANDLERS [charge-direct])\n",
        ),
        (
            "app/billing/entry/assembly.hy",
            tags("billing", "entry")
                + "(import app.billing.core.answer [DIRECT-HANDLERS])\n\
                   (defk with-billing-translation [body] (with-handlers [#* DIRECT-HANDLERS] body))\n",
        ),
    ];
    let dir = assembly_repo(&stray, "[\"DOEFF155\"]");
    let (_, report) = editor(dir.path());
    let hits = keys(&report, "DOEFF155");
    assert!(hits.iter().any(|k| k.contains("stray:")), "{:?}\n{}", hits, report);

    let shaped = [
        ("app/billing/protocol/translate.hy", translation_module()),
        (
            "app/billing/entry/assembly.hy",
            tags("billing", "entry")
                + "(import app.billing.protocol.translate [TRANSLATION-HANDLERS])\n\
                   (defk with-billing-translation [body] (with-handlers [#* TRANSLATION-HANDLERS] body))\n",
        ),
    ];
    let dir = assembly_repo(&shaped, "[\"DOEFF155\"]");
    let (_, report) = editor(dir.path());
    assert!(keys(&report, "DOEFF155").is_empty(), "{:?}\n{}", keys(&report, "DOEFF155"), report);
}

/// DOEFF155 — the simulation assembly's translation handlers are the same as production's: both are red (firing examples) if the single point of the translation list takes the list as an argument, or if the
/// verification environment (:verification-environment) or a test file opens the translation list outside the single point and lines it up. If the simulation and tests call the production
/// single point, it does not fire (silent example).
#[test]
fn simulations_that_build_their_own_translation_list_are_red() {
    let point = |params: &str, extra: &str| {
        tags("billing", "entry")
            + &format!(
                "(import app.billing.protocol.translate [TRANSLATION-HANDLERS])\n\
                 (defk with-billing-translation [{}] (with-handlers [#* TRANSLATION-HANDLERS{}] body))\n",
                params, extra
            )
    };
    let given = [("app/billing/protocol/translate.hy", translation_module()), ("app/billing/entry/assembly.hy", point("translations body", " #* translations"))];
    let dir = assembly_repo(&given, "[\"DOEFF155\"]");
    let (_, report) = editor(dir.path());
    let hits = keys(&report, "DOEFF155");
    assert_eq!(hits.len(), 1, "{:?}\n{}", hits, report);
    assert!(hits[0].starts_with("app/billing/entry/assembly.hy::") && hits[0].ends_with("parameter:translations"), "{:?}", hits);
    assert_eq!(violation(&report, &hits[0])["severity"], "error");

    let own_list = "(require doeff-hy.macros [defk])\n(import app.billing.protocol.translate [TRANSLATION-HANDLERS])\n\
                    (defk emulated-world [body] (with-handlers [#* TRANSLATION-HANDLERS] body))\n";
    let loose = [
        ("app/billing/protocol/translate.hy", translation_module()),
        ("app/billing/entry/assembly.hy", point("body", "")),
        ("app/sim/world.hy", tags("sim", "foundation") + own_list),
        ("app/billing/tests/test_world.hy", tags("billing", "test") + own_list),
    ];
    let dir = assembly_repo(&loose, "[\"DOEFF155\"]");
    let (_, report) = editor(dir.path());
    let mut hits = keys(&report, "DOEFF155");
    hits.sort();
    assert_eq!(hits.len(), 2, "{:?}\n{}", hits, report);
    let list = "loose:app.billing.protocol.translate.TRANSLATION_HANDLERS";
    assert!(hits[0].starts_with("app/billing/tests/test_world.hy::") && hits[0].ends_with(list), "{:?}", hits);
    assert!(hits[1].starts_with("app/sim/world.hy::") && hits[1].ends_with(list), "{:?}", hits);

    // It is red even if the simulation opens and lines up a list in which the assembly layer bundled translation-layer handlers (part of the list the single point lines up).
    let bundled = [
        ("app/billing/protocol/translate.hy", translation_module()),
        (
            "app/billing/entry/assembly.hy",
            point("body", "")
                + "(import app.billing.protocol.translate [charge-reads])\n(require doeff-hy.macros [val])\n(val BILLING-TRANSLATIONS [charge-reads])\n",
        ),
        (
            "app/sim/world.hy",
            tags("sim", "foundation")
                + "(require doeff-hy.macros [defk])\n(import app.billing.entry.assembly [BILLING-TRANSLATIONS])\n\
                   (defk emulated-world [body] (with-handlers [#* BILLING-TRANSLATIONS] body))\n",
        ),
    ];
    let dir = assembly_repo(&bundled, "[\"DOEFF155\"]");
    let (_, report) = editor(dir.path());
    let hits = keys(&report, "DOEFF155");
    assert_eq!(hits, vec!["app/sim/world.hy::DOEFF155::loose:app.billing.entry.assembly.BILLING_TRANSLATIONS".to_string()], "{}", report);

    let calls_the_point = "(require doeff-hy.macros [defk])\n(import app.billing.entry.assembly [with-billing-translation])\n\
                           (defk emulated-world [body] (with-billing-translation body))\n";
    let quiet = [
        ("app/billing/protocol/translate.hy", translation_module()),
        ("app/billing/entry/assembly.hy", point("body", "")),
        ("app/sim/world.hy", tags("sim", "foundation") + calls_the_point),
        ("app/billing/tests/test_world.hy", tags("billing", "test") + calls_the_point),
    ];
    let dir = assembly_repo(&quiet, "[\"DOEFF155\"]");
    let (_, report) = editor(dir.path());
    assert!(keys(&report, "DOEFF155").is_empty(), "{:?}\n{}", keys(&report, "DOEFF155"), report);
}

/// A file that lines up the translation list TRANSLATION-HANDLERS of the translation layer (protocol) in `order`. charge-reads answers Charge and re-performs the effect LegacyRow of the old location
/// (a business module that is not intent). legacy-reads answers LegacyRow. refund-reads answers Refund and
/// has `refund_body` as its body.
fn reissuing_translations(order: &str, refund_body: &str) -> String {
    tags("billing", "protocol")
        + "(require doeff-hy.macros [defhandler val])\n\
           (import app.billing.intent.effects [Charge Refund])\n\
           (import app.billing.legacy.effects [LegacyRow])\n\
           (defhandler legacy-reads []\n  (LegacyRow [amount] (resume amount)))\n\
           (defhandler charge-reads []\n  (Charge [amount] (resume (LegacyRow amount))))\n"
        + &format!("(defhandler refund-reads []\n  (Refund [amount] (resume {})))\n(val TRANSLATION-HANDLERS [{}])\n", refund_body, order)
}

/// The single point of the translation list (assembly layer) lines up only the translation layer's list.
fn translation_point() -> String {
    tags("billing", "entry")
        + "(import app.billing.protocol.translate [TRANSLATION-HANDLERS])\n\
           (defk with-billing-translation [body] (with-handlers [#* TRANSLATION-HANDLERS] body))\n"
}

const LEGACY_EFFECTS: &str = "(import doeff [EffectBase])\n(defclass LegacyRow [EffectBase])\n";

/// Check DOEFF156 (location of the answer) by naming it by rule ID. Firing examples = a translation handler re-performs an intent effect
/// (refund-reads -> Charge), a handler of the same list that answers the re-performed effect is inside (legacy-reads, which answers charge-reads' LegacyRow, is
/// behind), and a foundation handler that the assembly function of the assembly file lines up answers a business effect. Silent example = re-performing a non-intent
/// effect that a handler outside (in front of) the same list answers (the "may re-perform" side of the row is_shape() == false in the unit test).
#[test]
fn assembly_answers_in_the_wrong_place_are_red() {
    let misplaced = [
        ("app/billing/legacy/effects.hy", LEGACY_EFFECTS.to_string()),
        ("app/billing/protocol/translate.hy", reissuing_translations("charge-reads legacy-reads refund-reads", "(Charge amount)")),
        ("app/billing/entry/assembly.hy", translation_point()),
        ("app/billing/core/answer.hy", charge_handler("judgment", "charge-direct")),
        ("app/billing/entry/handler_sets.hy", production_set("(import app.billing.core.answer [charge-direct])", "charge-direct")),
    ];
    let dir = assembly_repo(&misplaced, "[\"DOEFF156\"]");
    let (_, report) = editor(dir.path());
    assert_eq!(report["errors"], serde_json::json!([]), "{}", report["errors"]);
    let translate = "app/billing/protocol/translate.hy::DOEFF156";
    assert_eq!(
        keys(&report, "DOEFF156"),
        vec![
            "app/billing/entry/handler_sets.hy::DOEFF156::foundation:production_handlers:charge-direct:app.billing.intent.effects.Charge".to_string(),
            format!("{}::inner:charge_reads:app.billing.legacy.effects.LegacyRow", translate),
            format!("{}::target:refund_reads:app.billing.intent.effects.Charge", translate),
        ],
        "{}",
        report
    );
    assert!(keys(&report, "DOEFF156").iter().all(|k| violation(&report, k)["severity"] == "error"), "{}", report);

    let placed = [
        ("app/billing/legacy/effects.hy", LEGACY_EFFECTS.to_string()),
        ("app/billing/protocol/translate.hy", reissuing_translations("legacy-reads charge-reads refund-reads", "amount")),
        ("app/billing/entry/assembly.hy", translation_point()),
    ];
    let dir = assembly_repo(&placed, "[\"DOEFF156\"]");
    let (_, report) = editor(dir.path());
    assert_eq!(report["errors"], serde_json::json!([]), "{}", report["errors"]);
    assert!(keys(&report, "DOEFF156").is_empty(), "{:?}\n{}", keys(&report, "DOEFF156"), report);
}

/// The sample repo for DOEFF174 — service billing and shared with layers core, intent, protocol, foundation. `lower_layer` = whether to write :lower-layer-modules in architecture.hy's
/// :business-fakes (it is not judged in a repo that does not write it).
fn lower_layer_repo(lower_layer: bool) -> tempfile::TempDir {
    let dir = tempfile::TempDir::new().unwrap();
    let declared = if lower_layer { " :lower-layer-modules [\"doeff_records.effects\"]" } else { "" };
    std::fs::write(
        dir.path().join("architecture.hy"),
        format!(
            r#"(defarchitecture sample
  :root "app"
  :layers [(layer core :roles [judgment program type])
           (layer intent :roles [intent type])
           (layer protocol :roles [protocol])
           (layer foundation :roles [foundation])]
  :foundation foundation
  :business-fakes {{:simulation ["app/sim/**"] :tests ["**/tests/**"] :production ["app/**"] :business-modules ["app.billing"]{}}})
(defservice billing "Billing" {{:depends-on [shared] :layers [core intent protocol]}})
(defservice shared "Shared" {{:layers [core]}})
"#,
            declared
        ),
    )
    .unwrap();
    std::fs::write(dir.path().join("pyproject.toml"), "[tool.doeff-linter]\nenable = [\"DOEFF174\"]\n").unwrap();
    let files = [
        (
            // Does not hit: the intent layer imports and uses value types (ChangedRow, Row, RowType).
            "app/billing/intent/orders.hy",
            "(import doeff_records.event_source [ChangedRow])\n(import doeff_records.values [Row])\n(import doeff_records.typed [RowType])\n\
             (defclass ReadOrder [])\n(defclass OrderMoved [] (setv #^ ChangedRow changed None) (setv #^ RowType kind None))\n",
        ),
        (
            // A shared core defk emits a raw effect (this itself is also a definition of business layer core, so it hits).
            "app/shared/core/rows.hy",
            "(import doeff_records.effects [ReadRow])\n(defk read-order-row [key] (<- row (ReadRow \"orders\" key)) row)\n",
        ),
        (
            "app/billing/core/flow.hy",
            r#"(import doeff [with_handlers])
(import doeff_events [timer-handler])
(import doeff_records.effects [ReadRow PutRow])
(import doeff_records.event_source [ChangedRow read-signal-handler])
(import doeff_records.values [Row])
(import doeff_records.typed [RowType typed-row read-typed])
(import app.billing.intent.orders [ReadOrder])
(import app.shared.core.rows [read-order-row])

;; Hits: emits a raw effect directly.
(defk direct-read [key] (<- row (ReadRow "orders" key)) row)

;; Hits: calls a shared defk, which emits a raw effect.
(defk via-shared [key] (<- row (read-order-row key)) row)

;; Hits: wraps a signal-source handler (doeff_records.event_source) with with_handlers.
(defk watch [tables body] (with_handlers [(timer-handler) (read-signal-handler tables "billing")] body))

;; Hits: runs a defk outside the repo in the same package (read-typed, which wraps an effect).
(defk typed-read [kind key] (<- row (read-typed kind key)) row)

;; Does not hit: use of value types (ChangedRow, Row, RowType; typed-row is not run).
(defk changed-key [changed] {:pre [(: changed ChangedRow)]} (. changed key))
(defk as-typed [#^ RowType kind #^ Row row] (typed-row kind row))

;; Does not hit: emits only domain effects.
(defk domain-read [key] (<- order (ReadOrder)) order)

;; Does not hit (the name is not statically decided): wraps a handler received as an answer, as a value.
(defk given-handlers [opened body] (with_handlers (list opened.handlers) body))
"#,
        ),
        (
            // Does not hit: a translation-layer handler emits a raw effect and wraps a signal source.
            "app/billing/protocol/reads.hy",
            r#"(import doeff [with_handlers])
(import doeff_records.effects [ReadRow])
(import doeff_records.event_source [read-signal-handler])
(import app.billing.intent.orders [ReadOrder])
(defhandler order-reads
  (ReadOrder []
    (<- row (ReadRow "orders" "k"))
    (resume row)))
(defk with-signals [tables body] (with_handlers [(read-signal-handler tables "billing")] body))
"#,
        ),
        (
            // Does not hit: the foundation layer wraps a records client handler and emits a raw effect.
            "app/foundation/records.hy",
            "(import doeff [with_handlers])\n(import doeff_records.http_client [http-records-handler])\n(import doeff_records.effects [PutRow])\n\
             (defk with-records [body] (with_handlers [(http-records-handler \"http://r\")] body))\n(defk put-one [row] (<- (PutRow \"t\" row)))\n",
        ),
    ];
    for (rel, text) in files {
        let path = dir.path().join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
    dir
}

/// Only handlers (protocol and foundation layers) use the records service's raw operations. A business layer
/// (core, intent) definition that emits an effect of :lower-layer-modules (directly, by following a defk, or by running a defk outside the repo in the same package), and
/// a place that wraps that package's handler, are critical. Use of value types, domain effects, and the translation and foundation layers do not hit.
#[test]
fn domain_layers_do_not_use_lower_layer_effects_or_handlers() {
    let dir = lower_layer_repo(true);
    let (code, report) = editor(dir.path());
    assert_eq!(report["errors"], serde_json::json!([]), "{}", report["errors"]);
    assert!(report["rules"].as_array().unwrap().iter().any(|r| r["rule"] == "DOEFF174" && r["wired"] == true), "{}", report["rules"]);
    assert_eq!(
        keys(&report, "DOEFF174"),
        vec![
            "app/billing/core/flow.hy::DOEFF174::direct_read::doeff_records.effects.ReadRow",
            "app/billing/core/flow.hy::DOEFF174::typed_read::doeff_records.typed.read_typed",
            "app/billing/core/flow.hy::DOEFF174::via_shared::doeff_records.effects.ReadRow",
            "app/billing/core/flow.hy::DOEFF174::watch::doeff_records.event_source.read_signal_handler",
            "app/shared/core/rows.hy::DOEFF174::read_order_row::doeff_records.effects.ReadRow",
        ]
    );
    assert_eq!(code, 1);
    let via = violation(&report, "app/billing/core/flow.hy::DOEFF174::via_shared::doeff_records.effects.ReadRow");
    assert_eq!(via["level"], "critical", "{}", via);
    assert!(via["message"].as_str().unwrap().contains("goes through read_order_row and emits the lower-layer effect ReadRow"), "{}", via["message"]);
    let handler = violation(&report, "app/billing/core/flow.hy::DOEFF174::watch::doeff_records.event_source.read_signal_handler");
    assert!(handler["message"].as_str().unwrap().contains("lower-layer handler"), "{}", handler["message"]);
    assert!(!handler["explanation"]["reason"].as_str().unwrap_or("").is_empty(), "{}", handler);

    // A pre-save single-file run (editor) gives the same hits.
    let source = std::fs::read_to_string(dir.path().join("app/billing/core/flow.hy")).unwrap();
    let (_, stdout, stderr) = run(dir.path(), &["--output-format", "editor-json", "--no-log", "--stdin", "--path", "app/billing/core/flow.hy"], Some(&source));
    let single: Value = serde_json::from_str(&stdout).unwrap_or_else(|e| panic!("{}: {}\n{}", e, stdout, stderr));
    let whole: Vec<String> = keys(&report, "DOEFF174").into_iter().filter(|k| k.starts_with("app/billing/core/flow.hy")).collect();
    assert_eq!(keys(&single, "DOEFF174"), whole);
}

/// Do not judge DOEFF174 when :lower-layer-modules is not written (the population is empty — shown as wired false in the rule list).
#[test]
fn lower_layer_uses_are_not_judged_without_the_declaration() {
    let dir = lower_layer_repo(false);
    let (_, report) = editor(dir.path());
    assert!(keys(&report, "DOEFF174").is_empty(), "{:?}", keys(&report, "DOEFF174"));
    assert!(report["rules"].as_array().unwrap().iter().any(|r| r["rule"] == "DOEFF174" && r["wired"] == false), "{}", report["rules"]);
}
