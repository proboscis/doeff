//! Declarations that confine or count a spelling, a name, an effect, a field holder, a call site or a broad catch.

use super::*;

/// DOEFF146: a file that reads the group's vocabulary (regular expressions) outside :except of :single-point-vocabulary is emitted
/// once per group, as critical. The :except file itself does not hit.
#[test]
fn vocabulary_outside_its_single_point_is_red() {
    let files = [
        ("app/foundation/host.hy", tags("shared", "foundation") + "(defk with-host [body] body)\n"),
        (
            "app/billing/glue/slice.hy",
            "(setv JOB-PHASE-RUNNING \"Running\")\n(defn slice-of [job] (= job.phase JOB-PHASE-RUNNING))\n".to_string(),
        ),
        (
            "app/billing/glue/queue.hy",
            "(setv a 1)\n(when (= phase JOB-PHASE-RUNNING) (print 1))\n(when (= phase JOB-PHASE-ENDED) (print 2))\n".to_string(),
        ),
        ("app/billing/glue/rows.hy", "(setv b (+ 1 2))\n".to_string()),
    ];
    let dir = world_repo_with(&files, "", "[\"DOEFF146\"]");
    let arch_path = dir.path().join("architecture.hy");
    let text = std::fs::read_to_string(&arch_path).unwrap().replace(
        ":foundation foundation",
        ":foundation foundation\n  :single-point-vocabulary [(vocabulary-scope \"job-phase\" \
         :patterns [r\"\\bJOB-PHASE-[A-Z]+\\b\"] :files [\"app/billing/glue/**\"] \
         :except [\"app/billing/glue/slice.hy\"] :instead \"read the answer of app/billing/glue/slice.hy\")]",
    );
    std::fs::write(&arch_path, text).unwrap();
    let (_, report) = editor(dir.path());
    assert_eq!(keys(&report, "DOEFF146"), vec!["app/billing/glue/queue.hy::DOEFF146::job-phase"], "{}", report);
    let hit = violation(&report, "app/billing/glue/queue.hy::DOEFF146::job-phase");
    assert!(hit["message"].as_str().unwrap().contains("2 lines"), "{}", hit["message"]);
    assert!(hit["message"].as_str().unwrap().contains("read the answer of app/billing/glue/slice.hy"), "{}", hit["message"]);
    assert_eq!(hit["range"]["start"]["line"], 1);
    assert_eq!(hit["level"], "critical");
}

/// If a required key of :single-point-vocabulary is missing, it is a read error (with a position).
#[test]
fn single_point_vocabulary_requires_patterns_files_except_and_instead() {
    let files = [("app/foundation/host.hy", tags("shared", "foundation") + "(defk with-host [body] body)\n")];
    let dir = world_repo_with(&files, "", "[\"DOEFF146\"]");
    let arch_path = dir.path().join("architecture.hy");
    let text = std::fs::read_to_string(&arch_path).unwrap().replace(
        ":foundation foundation",
        ":foundation foundation\n  :single-point-vocabulary [(vocabulary-scope \"a\")]",
    );
    std::fs::write(&arch_path, text).unwrap();
    let (code, stdout, stderr) = run(dir.path(), &["--no-log"], None);
    let all = format!("{}{}", stdout, stderr);
    assert_ne!(code, 0, "{}", all);
    assert!(all.contains("vocabulary-scope a has no :patterns"), "{}", all);
    assert!(all.contains("vocabulary-scope a has no :files"), "{}", all);
    assert!(all.contains("vocabulary-scope a has no :except (the single point of judgment)"), "{}", all);
    assert!(all.contains("vocabulary-scope a has no :instead (how to fix it)"), "{}", all);
}

/// DOEFF148: if a file outside :except writes a spelling of :confined-spellings, it is emitted once per file and group,
/// as critical. Inside strings is counted (the verbs of outside ports, route spellings), and comments are not. Python files are read too. A group with no file matching :files is
/// reported as missing at the architecture.hy position.
#[test]
fn spelling_outside_its_files_is_red() {
    let files = [
        ("app/foundation/host.hy", tags("shared", "foundation") + "(defk with-host [body] body)\n"),
        ("app/billing/protocol/peer.hy", "(defk send [x] (HttpRequest \"POST\" \"/api/rows\" x))\n".to_string()),
        (
            "app/billing/core/glue.hy",
            "; \"/api/intake\" was retired\n(setv a 1)\n(defk go [x] (HttpRequest \"GET\" \"/api/intake\" x))\n".to_string(),
        ),
        ("app/billing/entry/values.py", "# comment on /api/intake\nROUTE = \"/api/intake\"\n".to_string()),
    ];
    let dir = world_repo_with(&files, "", "[\"DOEFF148\"]");
    let arch_path = dir.path().join("architecture.hy");
    let text = std::fs::read_to_string(&arch_path).unwrap().replace(
        ":foundation foundation",
        ":foundation foundation\n  :confined-spellings [(confined-spelling \"http\" :patterns [r\"\\(HttpRequest\\s\"] \
         :files [\"app/billing/**\"] :except [\"app/billing/protocol/*.hy\"] :why \"the outside port is only layer protocol\") \
         (confined-spelling \"acp-intake\" :patterns [r\"/api/intake\"] :files [\"app/billing/**\"] :why \"the mail-drop receiver is the queue\") \
         (confined-spelling \"gone\" :patterns [r\"x\"] :files [\"app/gone/**\"] :why \"gone\")]",
    );
    std::fs::write(&arch_path, text).unwrap();
    let (_, report) = editor(dir.path());
    assert_eq!(
        keys(&report, "DOEFF148"),
        vec![
            "app/billing/core/glue.hy::DOEFF148::acp-intake",
            "app/billing/core/glue.hy::DOEFF148::http",
            "app/billing/entry/values.py::DOEFF148::acp-intake",
            "architecture.hy::DOEFF148::gone:missing",
        ],
        "{}",
        report
    );
    let hit = violation(&report, "app/billing/core/glue.hy::DOEFF148::acp-intake");
    assert!(hit["message"].as_str().unwrap().contains("1 occurrence(s)"), "{}", hit["message"]);
    assert_eq!(hit["range"]["start"]["line"], 2);
    assert_eq!(hit["level"], "critical");
    let python = violation(&report, "app/billing/entry/values.py::DOEFF148::acp-intake");
    assert_eq!(python["range"]["start"]["line"], 1);
}

/// If a required key of :confined-spellings is missing, it is a read error (with a position). :except need not be written.
#[test]
fn confined_spelling_requires_patterns_files_and_why() {
    let files = [("app/foundation/host.hy", tags("shared", "foundation") + "(defk with-host [body] body)\n")];
    let dir = world_repo_with(&files, "", "[\"DOEFF148\"]");
    let arch_path = dir.path().join("architecture.hy");
    let text = std::fs::read_to_string(&arch_path).unwrap().replace(
        ":foundation foundation",
        ":foundation foundation\n  :confined-spellings [(confined-spelling \"a\") (confined-spelling \"b\" :patterns [r\"(\"] :files [\"x/**\"] :why \"y\")]",
    );
    std::fs::write(&arch_path, text).unwrap();
    let (code, stdout, stderr) = run(dir.path(), &["--no-log"], None);
    let all = format!("{}{}", stdout, stderr);
    assert_ne!(code, 0, "{}", all);
    assert!(all.contains("confined-spelling a has no :patterns"), "{}", all);
    assert!(all.contains("confined-spelling a has no :files"), "{}", all);
    assert!(all.contains("confined-spelling a has no :why (why only these files)"), "{}", all);
    assert!(!all.contains("confined-spelling a has no :except"), "{}", all);
    assert!(all.contains("cannot read the regular expression ( of confined-spelling b"), "{}", all);
}

/// A name bound to a group spelling is also a group spelling (:names-bound-in — the group web-push-private-key in agora-controllers kept the names of secret-key references as a copy of regular expressions, and
/// reading an old key reference name from key rotation in another file did not turn red).
/// Failure case: if core reads a new reference name added to the declaration's :environ as a string, reads it by a translation's val name, or reads it by a name Python mangled, or
/// reads it by a name in a list where a translation lined up the reference names, it turns red without rewriting architecture.hy. A group that holds the names as a copy (bill-key-copied) lets the same 4 through.
/// A name bound to a value that does not match a group spelling, and a name bound inside a function, are not counted.
#[test]
fn a_name_bound_to_a_confined_spelling_is_confined_too() {
    let files = [
        ("app/foundation/host.hy", tags("shared", "foundation") + "(defk with-host [body] body)\n"),
        (
            "app/billing/entry/system.hy",
            "(defsystem billing-system [foundation]\n  \"Billing system\"\n  (billing (billing-job foundation) :needs #{\"node-h\"} :replicas 1\n    \
             :environ {\"BILL_KEY_REF\" \"secret:ns/bill-vapid/private_key\"\n              \
             \"BILL_PREVIOUS_KEY_REF\" \"secret:ns/bill-vapid/previous_private_key\"\n              \
             \"BILL_CONTACT\" \"https://example.org\"}))\n"
                .to_string(),
        ),
        (
            "app/billing/protocol/keys.hy",
            "(val BILL-KEY-REF-ENV \"BILL_KEY_REF\")\n(val BILL-PREVIOUS-KEY-REF-ENV \"BILL_PREVIOUS_KEY_REF\")\n\
             (val BILL-KEY-REFS #(BILL-KEY-REF-ENV BILL-PREVIOUS-KEY-REF-ENV))\n\
             (val CONTACT-ENV \"BILL_CONTACT\")\n(defk read-key [] (val ref \"BILL_KEY_REF\") (supplied-setting BILL-KEY-REF-ENV))\n"
                .to_string(),
        ),
        (
            "app/billing/core/by_list.hy",
            "(import app.billing.protocol.keys [BILL-KEY-REFS])\n(defk read-all [] (lfor r BILL-KEY-REFS (supplied-setting r)))\n".to_string(),
        ),
        ("app/billing/core/previous.hy", "(defk read-previous [] (supplied-setting \"BILL_PREVIOUS_KEY_REF\"))\n".to_string()),
        (
            "app/billing/core/by_name.hy",
            "(import app.billing.protocol.keys [BILL-PREVIOUS-KEY-REF-ENV])\n(defk read-previous [] (supplied-setting BILL-PREVIOUS-KEY-REF-ENV))\n"
                .to_string(),
        ),
        ("app/billing/core/by_python.py", "from app.billing.protocol.keys import BILL_KEY_REF_ENV\n".to_string()),
        (
            "app/billing/core/contact.hy",
            "(defk contact [] (supplied-setting \"BILL_CONTACT\"))\n(defk doc [] \"BILL_KEY_REFERENCE is another name\")\n(defk mine [ref] ref)\n".to_string(),
        ),
    ];
    let dir = world_repo_with(&files, "", "[\"DOEFF148\"]");
    let arch_path = dir.path().join("architecture.hy");
    let text = std::fs::read_to_string(&arch_path).unwrap().replace(
        ":foundation foundation",
        ":foundation foundation\n  :confined-spellings [(confined-spelling \"bill-key\" :patterns [r\"bill-vapid\"] \
         :names-bound-in [\"app/billing/entry/system.hy\" \"app/billing/protocol/keys.hy\"] :files [\"app/billing/**\"] \
         :except [\"app/billing/entry/system.hy\" \"app/billing/protocol/keys.hy\"] :why \"only keys.hy reads the secret key\") \
         (confined-spelling \"bill-key-copied\" :patterns [r\"bill-vapid\" r\"\\bBILL_KEY_REF\\b\" r\"\\bBILL-KEY-REF-ENV\\b\"] \
         :files [\"app/billing/**\"] :except [\"app/billing/entry/system.hy\" \"app/billing/protocol/keys.hy\"] :why \"copy\")]",
    );
    std::fs::write(&arch_path, text).unwrap();
    let (_, report) = editor(dir.path());
    assert_eq!(
        keys(&report, "DOEFF148"),
        vec![
            "app/billing/core/by_list.hy::DOEFF148::bill-key",
            "app/billing/core/by_name.hy::DOEFF148::bill-key",
            "app/billing/core/by_python.py::DOEFF148::bill-key",
            "app/billing/core/previous.hy::DOEFF148::bill-key",
        ],
        "{}",
        report
    );
    let hit = violation(&report, "app/billing/core/by_name.hy::DOEFF148::bill-key");
    let message = hit["message"].as_str().unwrap();
    assert!(message.contains("2 occurrence(s) outside the files allowed to write it (first match BILL-PREVIOUS-KEY-REF-ENV)"), "{}", message);
    let reason = hit["explanation"]["reason"].as_str().unwrap();
    assert!(reason.contains("derived names: BILL_KEY_REF, BILL_PREVIOUS_KEY_REF, BILL-KEY-REF-ENV, BILL-PREVIOUS-KEY-REF-ENV, BILL-KEY-REFS"), "{}", reason);
}

/// A :names-bound-in file is a readable Hy file where the group's spelling may be written (matches :except), and each file has at least one name bound to a value matching a group spelling
/// (so a file whose constant was moved into a function does not silently drop out of the group — a review after the blind test). If violated, a position-attached read error.
#[test]
fn names_bound_in_must_be_hy_files_the_group_lets_write() {
    let files = [
        ("app/foundation/host.hy", tags("shared", "foundation") + "(defk with-host [body] body)\n"),
        ("app/billing/core/other.hy", "(val OTHER \"bill-vapid\")\n".to_string()),
        ("app/billing/protocol/keyed.hy", "(val KEY-REF \"secret:ns/bill-vapid/k\")\n".to_string()),
        ("app/billing/protocol/plain.hy", "(val CONTACT-ENV \"BILL_CONTACT\")\n(defk read [] (val moved \"secret:ns/bill-vapid/k\") moved)\n".to_string()),
    ];
    let dir = world_repo_with(&files, "", "[\"DOEFF148\"]");
    let arch_path = dir.path().join("architecture.hy");
    let text = std::fs::read_to_string(&arch_path).unwrap().replace(
        ":foundation foundation",
        ":foundation foundation\n  :confined-spellings [(confined-spelling \"a\" :patterns [r\"bill-vapid\"] \
         :names-bound-in [\"app/billing/core/other.hy\" \"app/billing/protocol/gone.hy\" \"/abs.hy\"] :files [\"app/billing/**\"] \
         :except [\"app/billing/protocol/*.hy\"] :why \"y\") \
         (confined-spelling \"b\" :patterns [r\"bill-vapid\"] :names-bound-in [\"app/billing/protocol/keyed.hy\" \"app/billing/protocol/plain.hy\"] \
         :files [\"app/billing/**\"] :except [\"app/billing/protocol/*.hy\"] :why \"y\") \
         (confined-spelling \"c\" :patterns [r\"bill-vapid\"] :names-bound-in [] :files [\"app/billing/**\"] :except [\"app/billing/protocol/*.hy\"] :why \"y\")]",
    );
    std::fs::write(&arch_path, text).unwrap();
    let (code, stdout, stderr) = run(dir.path(), &["--no-log"], None);
    let all = format!("{}{}", stdout, stderr);
    assert_ne!(code, 0, "{}", all);
    assert!(all.contains("app/billing/core/other.hy in :names-bound-in of confined-spelling a does not match :except"), "{}", all);
    assert!(all.contains("cannot read app/billing/protocol/gone.hy"), "{}", all);
    assert!(all.contains("/abs.hy in :names-bound-in of confined-spelling a must be the path of a Hy file from the repo root"), "{}", all);
    assert!(all.contains("app/billing/protocol/plain.hy in :names-bound-in of confined-spelling b has no name bound to a value matching the group's spelling"), "{}", all);
    assert!(!all.contains("app/billing/protocol/keyed.hy in :names-bound-in of confined-spelling b"), "{}", all);
    assert!(all.contains(":names-bound-in of confined-spelling c is empty"), "{}", all);
}

/// DOEFF161: if the number of hits of :counted-spellings does not match :count / :at-least, it is emitted once, as critical.
/// :within counts per named definition, and a missing definition is missing. Hy comments are not counted, and yaml is read as is regardless of extension.
#[test]
fn spelling_count_differs_is_red() {
    let files = [
        ("app/foundation/host.hy", tags("shared", "foundation") + "(defk with-host [body] body)\n"),
        (
            "app/billing/protocol/peer.hy",
            "(defk send [x] (Req \"POST\" x)) ; \"POST\" is a comment\n\n(defk read [x] (Req \"POST\" (Req \"POST\" x)))\n".to_string(),
        ),
        ("app/billing/rules.yaml", "rules:\n  - id: one\n".to_string()),
    ];
    let dir = world_repo_with(&files, "", "[\"DOEFF161\"]");
    let arch_path = dir.path().join("architecture.hy");
    let text = std::fs::read_to_string(&arch_path).unwrap().replace(
        ":foundation foundation",
        ":foundation foundation\n  :counted-spellings [(counted-spelling \"posts\" :pattern r\"\\x22POST\\x22\" \
         :files [\"app/billing/protocol/peer.hy\"] :count 2 :why \"two writes\") \
         (counted-spelling \"seats\" :pattern r\"\\x22POST\\x22\" :files [\"app/billing/protocol/peer.hy\"] \
         :within [\"send\" \"read\" \"gone\"] :count 1 :why \"one per seat\") \
         (counted-spelling \"rule-one\" :pattern r\"id: one\" :files [\"app/billing/rules.yaml\"] :at-least 1 :why \"the rule exists\") \
         (counted-spelling \"rule-two\" :pattern r\"id: two\" :files [\"app/billing/rules.yaml\"] :at-least 1 :why \"the rule exists\")]",
    );
    std::fs::write(&arch_path, text).unwrap();
    let (_, report) = editor(dir.path());
    assert_eq!(
        keys(&report, "DOEFF161"),
        vec![
            "app/billing/protocol/peer.hy::DOEFF161::posts",
            "app/billing/protocol/peer.hy::DOEFF161::seats:read",
            "app/billing/rules.yaml::DOEFF161::rule-two",
            "architecture.hy::DOEFF161::seats:gone:missing",
        ],
        "{}",
        report
    );
    let posts = violation(&report, "app/billing/protocol/peer.hy::DOEFF161::posts");
    assert!(posts["message"].as_str().unwrap().contains("3 occurrence(s) ("), "{}", posts["message"]);
    assert_eq!(posts["level"], "critical");
    let seat = violation(&report, "app/billing/protocol/peer.hy::DOEFF161::seats:read");
    assert_eq!(seat["range"]["start"]["line"], 2);
}

/// If a required key of :counted-spellings is missing, it is a read error. Exactly one of :count and :at-least.
#[test]
fn counted_spelling_requires_pattern_files_one_count_and_why() {
    let files = [("app/foundation/host.hy", tags("shared", "foundation") + "(defk with-host [body] body)\n")];
    let dir = world_repo_with(&files, "", "[\"DOEFF161\"]");
    let arch_path = dir.path().join("architecture.hy");
    let text = std::fs::read_to_string(&arch_path).unwrap().replace(
        ":foundation foundation",
        ":foundation foundation\n  :counted-spellings [(counted-spelling \"a\") \
         (counted-spelling \"b\" :pattern r\"x\" :files [\"x.hy\"] :count 1 :at-least 1 :why \"y\") \
         (counted-spelling \"c\" :pattern r\"x\" :files [\"x.hy\"] :count many :why \"y\")]",
    );
    std::fs::write(&arch_path, text).unwrap();
    let (code, stdout, stderr) = run(dir.path(), &["--no-log"], None);
    let all = format!("{}{}", stdout, stderr);
    assert_ne!(code, 0, "{}", all);
    assert!(all.contains("counted-spelling a has no :pattern"), "{}", all);
    assert!(all.contains("counted-spelling a has no :files"), "{}", all);
    assert!(all.contains("counted-spelling a must have exactly one of :count or :at-least"), "{}", all);
    assert!(all.contains("counted-spelling a has no :why (why this count)"), "{}", all);
    assert!(all.contains("counted-spelling b must have exactly one of :count or :at-least"), "{}", all);
    assert!(all.contains(":count of counted-spelling c must be an integer of 0 or more"), "{}", all);
}

/// DOEFF149: if a class having a field of the :field-holders type differs from :holders, a holder outside the list is emitted at the class position as critical, and a listed class
/// that lacks the field and a class not in :classes are emitted at the architecture.hy position as critical. Docstrings, method bodies, and strings of default values are not counted.
#[test]
fn field_holders_differ_is_red() {
    let files = [
        ("app/foundation/host.hy", tags("shared", "foundation") + "(defk with-host [body] body)\n"),
        (
            "app/billing/core/types.py",
            "class RecordCache:\n    \"\"\"RecordCache is the container for the body.\"\"\"\n    rows: tuple\n\n\
             class Sent:\n    cache: RecordCache | None = None\n\n\
             class Sneaky:\n    spare: list[RecordCache]\n\n\
             class State:\n    note: str = \"Record\"\n    def f(self) -> None:\n        x: Record = None\n"
                .to_string(),
        ),
    ];
    let dir = world_repo_with(&files, "", "[\"DOEFF149\"]");
    let arch_path = dir.path().join("architecture.hy");
    let text = std::fs::read_to_string(&arch_path).unwrap().replace(
        ":foundation foundation",
        ":foundation foundation\n  :field-holders [(field-holders \"cache\" :type \"RecordCache\" :files [\"app/billing/core/*.py\"] \
         :holders [\"Sent\" \"Page\"] :why \"one container\") \
         (field-holders \"state\" :type \"Record\" :files [\"app/billing/core/*.py\"] :classes [\"State\" \"Gone\"] :holders [] :why \"state does not hold the body\")]",
    );
    std::fs::write(&arch_path, text).unwrap();
    let (_, report) = editor(dir.path());
    assert_eq!(
        keys(&report, "DOEFF149"),
        vec![
            "app/billing/core/types.py::DOEFF149::cache:Sneaky",
            "architecture.hy::DOEFF149::cache:Page:absent",
            "architecture.hy::DOEFF149::state:Gone:missing",
        ],
        "{}",
        report
    );
    let sneaky = violation(&report, "app/billing/core/types.py::DOEFF149::cache:Sneaky");
    assert!(sneaky["message"].as_str().unwrap().contains("class Sneaky has fields of RecordCache"), "{}", sneaky["message"]);
    assert_eq!(sneaky["level"], "critical");
    assert_eq!(sneaky["range"]["start"]["line"], 7);
}

/// If a required key of :field-holders is missing, it is a read error. :holders may be an empty list but must be written. If :classes is written, :holders are names within it.
#[test]
fn field_holders_requires_type_files_holders_and_why() {
    let files = [("app/foundation/host.hy", tags("shared", "foundation") + "(defk with-host [body] body)\n")];
    let dir = world_repo_with(&files, "", "[\"DOEFF149\"]");
    let arch_path = dir.path().join("architecture.hy");
    let text = std::fs::read_to_string(&arch_path).unwrap().replace(
        ":foundation foundation",
        ":foundation foundation\n  :field-holders [(field-holders \"a\") \
         (field-holders \"b\" :type \"T\" :files [\"x.py\"] :classes [\"A\"] :holders [\"B\"] :why \"y\")]",
    );
    std::fs::write(&arch_path, text).unwrap();
    let (code, stdout, stderr) = run(dir.path(), &["--no-log"], None);
    let all = format!("{}{}", stdout, stderr);
    assert_ne!(code, 0, "{}", all);
    assert!(all.contains("field-holders a has no :type (the type spelling to count)"), "{}", all);
    assert!(all.contains("field-holders a has no :files"), "{}", all);
    assert!(all.contains("field-holders a has no :holders"), "{}", all);
    assert!(all.contains("field-holders a has no :why (why this roster)"), "{}", all);
    assert!(all.contains("B in :holders of field-holders b is not in :classes"), "{}", all);
}

/// DOEFF162: if the declarations of classes inheriting EffectBase in :files of :effect-census differ from the :effects list,
/// one hit per difference is emitted as critical (outside the list, declared twice, a listed effect with no declaration).
#[test]
fn effect_outside_census_is_red() {
    let files = [
        ("app/foundation/host.hy", tags("shared", "foundation") + "(defk with-host [body] body)\n"),
        ("app/billing/effects.py", "# class Old(EffectBase):\nclass Send(EffectBase):\n    pass\n\nclass Sneaky(EffectBase):\n    pass\n".to_string()),
        ("app/billing/intent/socket.hy", "(defclass [(dataclass :frozen True)] Close [EffectBase])\n".to_string()),
    ];
    let dir = world_repo_with(&files, "", "[\"DOEFF162\"]");
    let arch_path = dir.path().join("architecture.hy");
    let text = std::fs::read_to_string(&arch_path).unwrap().replace(
        ":foundation foundation",
        ":foundation foundation\n  :effect-census [(effect-census \"billing\" :files [\"app/billing/effects.py\" \"app/billing/intent/socket.hy\"] \
         :effects [\"Send\" \"Close\" \"Log\"] :why \"requests to the outside are closed by the list\")]",
    );
    std::fs::write(&arch_path, text).unwrap();
    let (_, report) = editor(dir.path());
    assert_eq!(
        keys(&report, "DOEFF162"),
        vec!["app/billing/effects.py::DOEFF162::billing:Sneaky", "architecture.hy::DOEFF162::billing:Log:missing"],
        "{}",
        report
    );
    let sneaky = violation(&report, "app/billing/effects.py::DOEFF162::billing:Sneaky");
    assert_eq!(sneaky["range"]["start"]["line"], 4);
    assert_eq!(sneaky["level"], "critical");
}

/// If a required key of :effect-census is missing, it is a read error.
#[test]
fn effect_census_requires_files_effects_and_why() {
    let files = [("app/foundation/host.hy", tags("shared", "foundation") + "(defk with-host [body] body)\n")];
    let dir = world_repo_with(&files, "", "[\"DOEFF162\"]");
    let arch_path = dir.path().join("architecture.hy");
    let text = std::fs::read_to_string(&arch_path).unwrap().replace(
        ":foundation foundation",
        ":foundation foundation\n  :effect-census [(effect-census \"a\")]",
    );
    std::fs::write(&arch_path, text).unwrap();
    let (code, stdout, stderr) = run(dir.path(), &["--no-log"], None);
    let all = format!("{}{}", stdout, stderr);
    assert_ne!(code, 0, "{}", all);
    assert!(all.contains("effect-census a has no :files"), "{}", all);
    assert!(all.contains("effect-census a has no :effects"), "{}", all);
    assert!(all.contains("effect-census a has no :why (why the list is closed)"), "{}", all);
}

/// The records client only emits HttpRequest effects — real HTTP is counted on the side of the real handler
/// that answers HttpRequest (the inventory's http-production-handler). Ordinary clients and clients narrowed by a table are not listed in the inventory.
/// Places that merely name RecordsEndpoint as a value (a type annotation) are not counted either.
#[test]
fn records_client_is_counted_by_its_outer_http_handler() {
    let files = [
        ("app/foundation/host.hy", tags("shared", "foundation") + "(defk with-host [body] body)\n"),
        (
            "app/billing/core/ports.hy",
            tags("billing", "judgment")
                + "(import doeff_records.http_client [RecordsEndpoint http-records-handler http-table-records-handler])\n\
                   (import doeff_core_effects._http_handlers [http-production-handler])\n\
                   (defk effect-port [url] (http-records-handler (RecordsEndpoint url \"t\")))\n\
                   (defk table-port [url] (http-table-records-handler (RecordsEndpoint url \"t\") (frozenset [\"orders\"])))\n\
                   (defk answered-port [url body] (with-handlers [(http-production-handler) (effect-port url)] body))\n\
                   (defk answered-table-port [url body] (with-handlers [(http-production-handler) (table-port url)] body))\n\
                   (defk named-port [endpoint] {:pre [(: endpoint RecordsEndpoint)]} endpoint)\n",
        ),
        (
            "app/billing/tests/test_ports.hy",
            "(import app.billing.core.ports [effect-port table-port answered-port answered-table-port named-port])\n\
             (deftest test-effect-port-unmarked (<- h (effect-port \"http://x\")) (assert h))\n\
             (deftest test-table-port-unmarked (<- h (table-port \"http://x\")) (assert h))\n\
             (deftest test-answered-port-unmarked (<- h (answered-port \"http://x\" 1)) (assert h))\n\
             (deftest test-answered-table-port-unmarked (<- h (answered-table-port \"http://x\" 1)) (assert h))\n\
             (deftest test-named-port-unmarked (<- h (named-port 1)) (assert h))\n"
                .to_string(),
        ),
    ];
    let dir = world_repo_with(&files, "", "[\"DOEFF133\"]");
    let arch_path = dir.path().join("architecture.hy");
    let text = std::fs::read_to_string(&arch_path).unwrap().replace(":foundation foundation", ":foundation foundation\n  :edge-mark \"real_world\"");
    std::fs::write(&arch_path, text).unwrap();
    let (_, report) = editor(dir.path());
    let expected = vec![
        "app/billing/tests/test_ports.hy::DOEFF133::test_answered_port_unmarked::edge",
        "app/billing/tests/test_ports.hy::DOEFF133::test_answered_table_port_unmarked::edge",
    ];
    assert_eq!(keys(&report, "DOEFF133"), expected, "{}", report);
    for key in expected {
        let answered = violation(&report, key);
        assert!(answered["message"].as_str().unwrap().contains("http-production-handler"), "{}", answered["message"]);
    }
}

/// The inventory row kept only during migration has been removed. An old declaration that lists a records client
/// that only emits effects in the real I/O :wraps is stopped by the usual "not in the inventory" config error.
#[test]
fn records_clients_cannot_be_declared_as_world_handler_wraps() {
    let files = [("app/foundation/host.hy", tags("shared", "foundation") + "(defk with-host [body] body)\n(defk with-records [body] body)\n")];
    for name in ["http-records-handler", "http-table-records-handler"] {
        let target = format!("doeff_records.http_client:{name}");
        let extra = format!("\n(world-handler \"app.foundation.host:with-records\" :touches [http] :wraps [\"{target}\"])");
        let dir = world_repo_with(&files, &extra, "[\"DOEFF131\"]");
        let (code, _, stderr) = run(dir.path(), &["--no-log"], None);
        assert_eq!(code, 2, "{}", stderr);
        assert!(stderr.contains(&format!("{target} is not in the catalog of real I/O handlers")), "{}", stderr);
    }
}

/// C7b: definitions judged only by decided material (:blind-definitions) — a definition reached by calls from a declared definition is red if it reads a word that must not be used,
/// even across helpers and other modules (one per reached definition and word). Words in comments and words in unreached definitions are not counted. With :no-imports, a module's
/// import is red, and a macro require in :allow-requires is allowed. If the named definition is missing, it is red at the architecture.hy position (an empty population is never green).
#[test]
fn blind_definitions_read_only_their_inputs() {
    let files = [
        ("app/foundation/host.hy", tags("shared", "foundation") + "(defk with-host [body] body)\n"),
        (
            "app/billing/core/entrance.hy",
            "(require doeff-hy.macros [defk])\n(import app.billing.core.routes [peek])\n\
             (defk decide [said] (helper said))\n\
             (defk helper [x]\n  ;; view.policy is not read (comments are not counted)\n  (peek x))\n"
                .to_string(),
        ),
        ("app/billing/core/routes.hy", "(defk peek [x] (get x \"view.policy\"))\n(defk unrelated [] \"message-class\")\n".to_string()),
        ("app/billing/core/clean.hy", "(require doeff-hy.macros [defk])\n(defk decide [said] (if (is said None) True said))\n".to_string()),
    ];
    let dir = world_repo_with(&files, "", "[\"DOEFF141\"]");
    let arch_path = dir.path().join("architecture.hy");
    let text = std::fs::read_to_string(&arch_path).unwrap().replace(
        ":foundation foundation",
        ":foundation foundation\n  :blind-definitions [(blind \"app.billing.core.entrance:decide\" :forbid-words [\"view.policy\" \"message-class\"]\n                         :no-imports True :allow-requires [\"doeff-hy.macros\"] :why \"the guarantee is decided only from the requester's words\")\n                       (blind \"app.billing.core.clean:decide\" :forbid-words [\"view.policy\"] :no-imports True\n                         :allow-requires [\"doeff-hy.macros\"] :why \"same\")\n                       (blind \"app.billing.core.gone:decide\" :no-imports True :why \"removed definition\")]",
    );
    std::fs::write(&arch_path, text).unwrap();
    let (_, report) = editor(dir.path());
    assert_eq!(
        keys(&report, "DOEFF141"),
        vec![
            "app/billing/core/entrance.hy::DOEFF141::import:app.billing.core.routes",
            "app/billing/core/routes.hy::DOEFF141::peek:view.policy",
            "architecture.hy::DOEFF141::missing",
        ],
        "{}",
        report
    );
    let reached = violation(&report, "app/billing/core/routes.hy::DOEFF141::peek:view.policy");
    assert_eq!(reached["level"], "critical", "{}", reached);
    assert!(reached["message"].as_str().unwrap().contains("The definition peek reached from app.billing.core.entrance:decide"), "{}", reached["message"]);
    assert_eq!(reached["range"]["start"]["line"], 0);
}

/// Misreads of a declaration (a declaration that asks for nothing, :allow-requires without :no-imports, a declaration without :why, the spelling shape) are config errors.
#[test]
fn blind_declaration_misreadings_are_config_errors() {
    let dir = world_repo_with(&[], "", "[\"DOEFF141\"]");
    let arch_path = dir.path().join("architecture.hy");
    let text = std::fs::read_to_string(&arch_path).unwrap().replace(
        ":foundation foundation",
        ":foundation foundation\n  :blind-definitions [(blind \"a.b:c\" :why \"x\")\n                       (blind \"a.b:d\" :forbid-words [\"w\"] :allow-requires [\"m\"] :why \"x\")\n                       (blind \"a.b:e\" :forbid-words [\"w\"])\n                       (blind \"no-colon\" :forbid-words [\"w\"] :why \"x\")]",
    );
    std::fs::write(&arch_path, text).unwrap();
    let (code, stdout, stderr) = run(dir.path(), &["--no-log"], None);
    let all = format!("{}{}", stdout, stderr);
    assert_ne!(code, 0, "{}", all);
    assert!(all.contains("blind a.b:c has neither :forbid-words nor :no-imports True"), "{}", all);
    assert!(all.contains(":allow-requires of blind a.b:d is effective only with :no-imports True"), "{}", all);
    assert!(all.contains("blind a.b:e has no :why"), "{}", all);
    assert!(all.contains("no-colon in blind must be a spelling \"module.path:NAME\""), "{}", all);
}

/// A definition with decided allowed heads (:allowed-heads) — if the head of a `( … )` inside the definition (including nested ones) is outside the list,
/// one hit per head (where it first appears). Spellings inside strings, comments, `#_`, and tuples do not count as heads. Heads of other definitions in the same module are not looked at.
/// If the named definition is missing, it is red at the architecture.hy position (an empty population is never green).
#[test]
fn allowed_heads_confine_what_a_definition_may_call() {
    let files = [
        ("app/foundation/host.hy", tags("shared", "foundation") + "(defk with-host [body] body)\n"),
        (
            "app/billing/entry/server.hy",
            "(require doeff-hy.macros [defk <-])\n\
             (defk confined [conn text]\n  {:pre [(: text str)]}\n  ;; (decode text) is a comment so it is not counted\n  (<- r (Try (on-text conn text)))\n  \"(parse text)\"\n  #_(explode)\n  \
             (when (isinstance r Err)\n    (return (refuse conn (decode r))))\n  (setv pair #(first second))\n  (decode r))\n\
             (defk refuse [conn fault] (Send conn fault))\n\
             (defk other [x] (anything-goes x))\n"
                .to_string(),
        ),
    ];
    let dir = world_repo_with(&files, "", "[\"DOEFF147\"]");
    let arch_path = dir.path().join("architecture.hy");
    let text = std::fs::read_to_string(&arch_path).unwrap().replace(
        ":foundation foundation",
        ":foundation foundation\n  :allowed-heads [(allowed-heads \"app.billing.entry.server:confined\"\n                    :heads [\"defk\" \":\" \"<-\" \"Try\" \"on-text\" \"when\" \"isinstance\" \"return\" \"refuse\" \"setv\"]\n                    :why \"do not raise exceptions outside Try\")\n                  (allowed-heads \"app.billing.entry.server:refuse\" :heads [\"defk\" \"Send\"] :why \"the single point of refusal\")\n                  (allowed-heads \"app.billing.entry.server:gone\" :heads [\"defk\"] :why \"removed definition\")]",
    );
    std::fs::write(&arch_path, text).unwrap();
    let (_, report) = editor(dir.path());
    assert_eq!(
        keys(&report, "DOEFF147"),
        vec!["app/billing/entry/server.hy::DOEFF147::decode", "architecture.hy::DOEFF147::missing"],
        "{}",
        report
    );
    let unlisted = violation(&report, "app/billing/entry/server.hy::DOEFF147::decode");
    assert_eq!(unlisted["level"], "critical", "{}", unlisted);
    assert!(unlisted["message"].as_str().unwrap().contains("app.billing.entry.server:confined calls (decode …), which is outside the list of heads it may call"), "{}", unlisted["message"]);
    assert_eq!(unlisted["range"]["start"]["line"], 8, "where it first appears (inside the when branch): {}", unlisted);
}

/// Only heads in the list is green. Misreads of a declaration (a declaration without :heads, without :why, declared twice, the spelling shape) are config errors.
#[test]
fn allowed_heads_pass_when_listed_and_misreadings_are_config_errors() {
    let files = [
        ("app/foundation/host.hy", tags("shared", "foundation") + "(defk with-host [body] body)\n"),
        ("app/billing/entry/server.hy", "(defk refuse [conn fault] (Send conn fault))\n".to_string()),
    ];
    let dir = world_repo_with(&files, "", "[\"DOEFF147\"]");
    let arch_path = dir.path().join("architecture.hy");
    let original = std::fs::read_to_string(&arch_path).unwrap();
    let clean = original.replace(
        ":foundation foundation",
        ":foundation foundation\n  :allowed-heads [(allowed-heads \"app.billing.entry.server:refuse\" :heads [\"defk\" \"Send\"] :why \"the single point of refusal\")]",
    );
    std::fs::write(&arch_path, clean).unwrap();
    let (_, report) = editor(dir.path());
    assert_eq!(keys(&report, "DOEFF147"), Vec::<String>::new(), "{}", report);
    let broken = original.replace(
        ":foundation foundation",
        ":foundation foundation\n  :allowed-heads [(allowed-heads \"a.b:c\" :why \"x\")\n                  (allowed-heads \"a.b:d\" :heads [\"defk\"])\n                  (allowed-heads \"a.b:e\" :heads [\"defk\"] :why \"x\")\n                  (allowed-heads \"a.b:e\" :heads [\"defk\"] :why \"x\")\n                  (allowed-heads \"no-colon\" :heads [\"defk\"] :why \"x\")]",
    );
    std::fs::write(&arch_path, broken).unwrap();
    let (code, stdout, stderr) = run(dir.path(), &["--no-log"], None);
    let all = format!("{}{}", stdout, stderr);
    assert_ne!(code, 0, "{}", all);
    assert!(all.contains("allowed-heads a.b:c has no :heads"), "{}", all);
    assert!(all.contains("allowed-heads a.b:d has no :why"), "{}", all);
    assert!(all.contains("allowed-heads a.b:e is declared twice"), "{}", all);
    assert!(all.contains("no-colon in allowed-heads must be a spelling \"module.path:NAME\""), "{}", all);
}

/// Where and how many times a head may be called (:call-sites). The correct shape is green. A call outside the sites, a count mismatch, a mismatch of the immediately
/// enclosing form, a call outside a branch, a vanished site, and a declaration with no matching file are each red by their own key (files in :except and anything inside comments and strings are not counted).
#[test]
fn call_sites_confine_where_a_head_is_called() {
    let server = "(require doeff-hy.macros [defk <-])\n\
                  (defk confined [conn text] (<- r (Try (on-text conn text))) (when (isinstance r Err) (refuse conn r)))\n\
                  (defk serve [config]\n  (cond (isinstance arrival Text) (confined arrival.conn arrival.text)\n        (isinstance arrival AnswerFailed) (refuse arrival.conn arrival.failure)))\n\
                  (defk refuse [conn fault] (Send conn fault))\n";
    let service = "(defk process [config] (run (watching (try-handler (serve config)))))\n";
    let declare = "\n  :call-sites [(call-site \"Try\" :files [\"app/billing/**/*.hy\"] :except [\"app/billing/**/tests/**\"]\n                 :sites [(site \"app.billing.entry.server:confined\" :count 1)] :why \"confinement is at one point\")\n               (call-site \"refuse\" :files [\"app/billing/entry/server.hy\"]\n                 :sites [(site \"app.billing.entry.server:confined\" :count 1) (site \"app.billing.entry.server:serve\" :count 1 :branch \"AnswerFailed\")]\n                 :why \"refusal is at two places\")\n               (call-site \"serve\" :files [\"app/billing/entry/service.hy\"]\n                 :sites [(site \"app.billing.entry.service:process\" :count 1 :parent \"try-handler\")] :why \"try-handler is the innermost\")]";
    let build = |server: &str, service: &str, extra: &str| {
        let files = [
            ("app/foundation/host.hy", tags("shared", "foundation") + "(defk with-host [body] body)\n"),
            ("app/billing/entry/server.hy", server.to_string()),
            ("app/billing/entry/service.hy", service.to_string()),
            ("app/billing/core/react.hy", "(defk react [x] ;; (Try x) is a comment\n  \"(Try x)\" x)\n".to_string()),
            ("app/billing/core/tests/test_react.hy", "(defk t [] (Try (x)))\n".to_string()),
        ];
        let dir = world_repo_with(&files, "", "[\"DOEFF159\"]");
        let arch_path = dir.path().join("architecture.hy");
        let text = std::fs::read_to_string(&arch_path).unwrap().replace(":foundation foundation", &format!(":foundation foundation{}{}", declare, extra));
        std::fs::write(&arch_path, text).unwrap();
        dir
    };
    let (_, report) = editor(build(server, service, "").path());
    assert_eq!(keys(&report, "DOEFF159"), Vec::<String>::new(), "{}", report);

    let broken_server = server
        .replace("(defk serve [config]", "(defk widen [] (Try (x)))\n(defk serve [config]")
        .replace("(isinstance arrival AnswerFailed)", "(isinstance arrival AnswerLost)");
    let broken_service = service.replace("(watching (try-handler (serve config)))", "(try-handler (watching (serve config)))");
    let (_, report) = editor(build(&broken_server, &broken_service, "").path());
    assert_eq!(
        keys(&report, "DOEFF159"),
        vec![
            "app/billing/entry/server.hy::DOEFF159::Try:outside",
            "app/billing/entry/server.hy::DOEFF159::refuse:branch:serve",
            "app/billing/entry/service.hy::DOEFF159::serve:parent:process",
        ],
        "{}",
        report
    );
    let outside = violation(&report, "app/billing/entry/server.hy::DOEFF159::Try:outside");
    assert_eq!(outside["level"], "critical", "{}", outside);
    assert_eq!(outside["range"]["start"]["line"], 2, "{}", outside);

    // Rename the site definition (a vanished site) + call itself from within the single point of refusal (a call outside the sites).
    let renamed = server.replace("(Send conn fault)", "(refuse conn fault)").replace("(defk confined", "(defk kept");
    let (_, report) = editor(build(&renamed, service, "").path());
    assert_eq!(
        keys(&report, "DOEFF159"),
        vec![
            "app/billing/entry/server.hy::DOEFF159::Try:outside",
            "app/billing/entry/server.hy::DOEFF159::refuse:outside",
            "architecture.hy::DOEFF159::Try:missing:confined",
            "architecture.hy::DOEFF159::refuse:missing:confined",
        ],
        "{}",
        report
    );
}

/// A count mismatch, and a declaration with no matching file. Misreads of a declaration (a declaration without :files, :sites, or :why, declared twice, a non-integer :count) are config errors.
#[test]
fn call_site_counts_and_misreadings() {
    let files = [
        ("app/foundation/host.hy", tags("shared", "foundation") + "(defk with-host [body] body)\n"),
        ("app/billing/entry/server.hy", "(defk serve [] (go 1) (go 2))\n".to_string()),
    ];
    let dir = world_repo_with(&files, "", "[\"DOEFF159\"]");
    let arch_path = dir.path().join("architecture.hy");
    let original = std::fs::read_to_string(&arch_path).unwrap();
    let counted = original.replace(
        ":foundation foundation",
        ":foundation foundation\n  :call-sites [(call-site \"go\" :files [\"app/billing/entry/server.hy\"] :sites [(site \"app.billing.entry.server:serve\" :count 1)] :why \"once\")\n               (call-site \"stop\" :files [\"app/nowhere/**/*.hy\"] :sites [(site \"app.billing.entry.server:serve\")] :why \"empty\")]",
    );
    std::fs::write(&arch_path, counted).unwrap();
    let (_, report) = editor(dir.path());
    assert_eq!(keys(&report, "DOEFF159"), vec!["app/billing/entry/server.hy::DOEFF159::go:count:serve", "architecture.hy::DOEFF159::stop:empty"], "{}", report);
    let count = violation(&report, "app/billing/entry/server.hy::DOEFF159::go:count:serve");
    assert!(count["message"].as_str().unwrap().contains("inside app.billing.entry.server:serve, (go …) appears 2 times (the declaration says exactly 1)"), "{}", count["message"]);

    let broken = original.replace(
        ":foundation foundation",
        ":foundation foundation\n  :call-sites [(call-site \"a\" :sites [(site \"x.y:z\")] :why \"x\")\n               (call-site \"b\" :files [\"x/*.hy\"] :why \"x\")\n               (call-site \"c\" :files [\"x/*.hy\"] :sites [(site \"x.y:z\" :count many)])\n               (call-site \"d\" :files [\"x/*.hy\"] :sites [(site \"x.y:z\")] :why \"x\")\n               (call-site \"d\" :files [\"x/*.hy\"] :sites [(site \"x.y:z\")] :why \"x\")]",
    );
    std::fs::write(&arch_path, broken).unwrap();
    let (code, stdout, stderr) = run(dir.path(), &["--no-log"], None);
    let all = format!("{}{}", stdout, stderr);
    assert_ne!(code, 0, "{}", all);
    assert!(all.contains("call-site a has no :files"), "{}", all);
    assert!(all.contains("call-site b has no :sites"), "{}", all);
    assert!(all.contains(":count must be an integer of 0 or more"), "{}", all);
    assert!(all.contains("call-site c has no :why"), "{}", all);
    assert!(all.contains("call-site d is declared twice"), "{}", all);
}

/// The foundation carried by a system value (the definition of a defsystem and the argument of :carriers in :systems) is reached only from tests that
/// reach the entry that runs the system (:runners in :systems) — a test that merely reads the system value, and a test that merely assembles with tools, are local. A test that calls the foundation directly is an edge as before.
#[test]
fn a_system_value_reaches_the_world_only_when_a_runner_runs_it() {
    let files = [
        ("app/foundation/host.hy", tags("shared", "foundation") + "(defk with-host [body] body)\n"),
        ("app/billing/core/helpers.hy", tags("billing", "judgment") + "(import app.foundation.host [with-host])\n(defk hosted [body] (with-host body))\n"),
        (
            "app/billing/core/systems.hy",
            tags("billing", "judgment")
                + "(import app.billing.core.helpers [hosted])\n\
                   (defsystem billing-system [foundation] (hosted foundation))\n\
                   (defk part [name foundation] #(name foundation))\n\
                   (defk run-system [system] system)\n",
        ),
        (
            "app/billing/tests/test_systems.hy",
            "(import app.billing.core.systems [billing-system part run-system])\n(import app.billing.core.helpers [hosted])\n\
             (deftest test-reads-the-system (<- s (billing-system 1)) (assert s))\n\
             (deftest test-runs-the-system (<- s (run-system (billing-system 1))) (assert s))\n\
             (deftest test-builds-a-part (<- p (part \"a\" hosted)) (assert p))\n\
             (deftest test-calls-the-foundation (<- n (hosted 1)) (assert n))\n"
                .to_string(),
        ),
    ];
    let dir = world_repo_with(&files, "", "[\"DOEFF133\"]");
    let arch_path = dir.path().join("architecture.hy");
    let text = std::fs::read_to_string(&arch_path).unwrap().replace(
        ":foundation foundation",
        ":foundation foundation\n  :edge-mark \"real_world\"\n  :systems {:carriers [\"app.billing.core.systems:part\"] :runners [\"app.billing.core.systems:run-system\"]}",
    );
    std::fs::write(&arch_path, text).unwrap();
    let (_, report) = editor(dir.path());
    assert_eq!(report["errors"], serde_json::json!([]), "{}", report);
    assert_eq!(
        keys(&report, "DOEFF133"),
        vec![
            "app/billing/tests/test_systems.hy::DOEFF133::test_calls_the_foundation::edge",
            "app/billing/tests/test_systems.hy::DOEFF133::test_runs_the_system::edge",
        ],
        "{}",
        report
    );
}

/// DOEFF160: a broad exception catch in the Hy and Python files of :files in :broad-catches is allowed only if it binds the exception by name inside a :carriers definition
/// and passes it to the :event event — one per file for an outside catch, and one per boundary for a boundary that does not pass the name, as critical.
#[test]
fn broad_catches_are_confined_to_declared_carriers() {
    let deferred = "(defk carry [inbox program]\n  (try (<- a program)\n    (except [TaskCancelledError] (raise))\n    (except [error Exception] (<- (PutChannel inbox (Queued :arrival None :failure error))))))\n";
    let react = "(defk react [x] ;; (except [Exception] x) is a comment\n  \"(except [] x)\" (try (x) (except [ValueError] None)))\n";
    let worker = "def work():\n    try:\n        run()\n    except (KeyError, ValueError):\n        pass\n";
    let declare = "\n  :broad-catches [(broad-catch \"screen\" :files [\"app/billing/**/*.hy\" \"app/billing/**/*.py\"] :except [\"app/billing/**/tests/**\"]\n                   :carriers [(carrier \"app.billing.core.deferred:carry\" :event \"Queued\")] :why \"do not swallow contract violations\")]";
    let build = |deferred: &str, react: &str, worker: &str| {
        let files = [
            ("app/foundation/host.hy", tags("shared", "foundation") + "(defk with-host [body] body)\n"),
            ("app/billing/core/deferred.hy", deferred.to_string()),
            ("app/billing/core/react.hy", react.to_string()),
            ("app/billing/core/worker.py", worker.to_string()),
            ("app/billing/core/tests/test_react.hy", "(defk t [] (try (x) (except [] None)))\n".to_string()),
        ];
        let dir = world_repo_with(&files, "", "[\"DOEFF160\"]");
        let arch_path = dir.path().join("architecture.hy");
        let text = std::fs::read_to_string(&arch_path).unwrap().replace(":foundation foundation", &format!(":foundation foundation{}", declare));
        std::fs::write(&arch_path, text).unwrap();
        dir
    };
    let (_, report) = editor(build(deferred, react, worker).path());
    assert_eq!(keys(&report, "DOEFF160"), Vec::<String>::new(), "{}", report);

    // A broad catch in Hy in react, `except Exception:` and `except:` in Python, and a boundary that does not pass the exception to the event (swallowing).
    let swallowing = deferred.replace(":failure error", ":failure None");
    let broad_react = react.replace("(except [ValueError] None)", "(except [e Exception] None)");
    let broad_worker = worker.replace("except (KeyError, ValueError):", "except (KeyError, Exception):") + "\ndef other():\n    try:\n        run()\n    except:\n        pass\n";
    let (_, report) = editor(build(&swallowing, &broad_react, &broad_worker).path());
    assert_eq!(
        keys(&report, "DOEFF160"),
        vec![
            "app/billing/core/deferred.hy::DOEFF160::screen:unbound:carry",
            "app/billing/core/react.hy::DOEFF160::screen:outside",
            "app/billing/core/worker.py::DOEFF160::screen:outside",
        ],
        "{}",
        report
    );
    let worker_hit = violation(&report, "app/billing/core/worker.py::DOEFF160::screen:outside");
    assert_eq!(worker_hit["level"], "critical", "{}", worker_hit);
    assert_eq!(worker_hit["range"]["start"]["line"], 3, "{}", worker_hit);
    assert!(worker_hit["message"].as_str().unwrap().contains("2 broad exception catch(es)"), "{}", worker_hit);

    // A broad catch that does not bind hits even inside a boundary. If the boundary's definition vanishes, the catch inside becomes an outside catch, and there is no boundary.
    let unbound = deferred.replace("(except [error Exception]", "(except [Exception]");
    let (_, report) = editor(build(&unbound, react, worker).path());
    assert_eq!(keys(&report, "DOEFF160"), vec!["app/billing/core/deferred.hy::DOEFF160::screen:unbound:carry"], "{}", report);
    let renamed = deferred.replace("(defk carry", "(defk kept");
    let (_, report) = editor(build(&renamed, react, worker).path());
    assert_eq!(
        keys(&report, "DOEFF160"),
        vec!["app/billing/core/deferred.hy::DOEFF160::screen:outside", "architecture.hy::DOEFF160::screen:missing:carry"],
        "{}",
        report
    );
}

/// An empty population for :broad-catches is red, and a misreading is a read error.
#[test]
fn broad_catches_empty_population_and_misreadings() {
    let files = [("app/foundation/host.hy", tags("shared", "foundation") + "(defk with-host [body] body)\n")];
    let dir = world_repo_with(&files, "", "[\"DOEFF160\"]");
    let arch_path = dir.path().join("architecture.hy");
    let original = std::fs::read_to_string(&arch_path).unwrap();
    let text = original.replace(
        ":foundation foundation",
        ":foundation foundation\n  :broad-catches [(broad-catch \"gone\" :files [\"app/gone/**/*.hy\"] :why \"empty population\")]",
    );
    std::fs::write(&arch_path, text).unwrap();
    let (_, report) = editor(dir.path());
    assert_eq!(keys(&report, "DOEFF160"), vec!["architecture.hy::DOEFF160::gone:empty"], "{}", report);

    let text = original.replace(
        ":foundation foundation",
        ":foundation foundation\n  :broad-catches [(broad-catch \"a\" :carriers [(carrier \"app.x:y\")]) (broad-catch \"b\" :files [\"app/**/*.hy\"] :why \"x\") (broad-catch \"b\" :files [\"app/**/*.hy\"] :why \"x\")]",
    );
    std::fs::write(&arch_path, text).unwrap();
    let (code, stdout, stderr) = run(dir.path(), &["--no-log"], None);
    let all = format!("{}{}", stdout, stderr);
    assert_ne!(code, 0, "{}", all);
    assert!(all.contains("carrier app.x:y has no :event (the event that carries the exception)"), "{}", all);
    assert!(all.contains("broad-catch a has no :files"), "{}", all);
    assert!(all.contains("broad-catch a has no :why (why broad catches are not placed)"), "{}", all);
    assert!(all.contains("broad-catch b is declared twice"), "{}", all);
}
