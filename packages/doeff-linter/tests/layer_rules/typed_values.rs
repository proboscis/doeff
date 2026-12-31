//! Typed values (DOEFF144) and the stubs of records.

use super::*;

/// A temporary repo with the DOEFF144 and 145 declarations added to architecture.hy (the globs of the files to read have the same shape as agora-controllers' declarations).
fn typed_repo(files: &[(&str, String)]) -> tempfile::TempDir {
    let dir = world_repo_with(files, "", "[\"DOEFF144\", \"DOEFF145\"]");
    let arch_path = dir.path().join("architecture.hy");
    let declarations = r#":foundation foundation
  :typed-values {:files ["app/**/*.hy" "app/**/*.py"] :except ["**/tests/**" "**/adr/**" "**/__pycache__/**"]}
  :record-stubs {:files ["app/**/*.pyi"] :except ["**/__pycache__/**"]}"#;
    let text = std::fs::read_to_string(&arch_path).unwrap().replace(":foundation foundation", declarations);
    std::fs::write(&arch_path, text).unwrap();
    dir
}

/// A plain mapping or plain tuple in a public type annotation hits once per place, by 4 kinds of keys: field, return value, :post, and answer tuple.
/// Internal names, nested functions, files in :except, and files outside the declaration do not hit. The fixed shape (a record with field names and types) emits nothing.
#[test]
fn typed_values_red_on_counterexamples_and_empty_on_typed_forms() {
    let bad = "(defrecord Charge (#^ dict meta) (#^ (get dict #(str Row)) index))\n\
               (defclass Plain [] #^ (get tuple #(str int)) pair)\n\
               (defk decide [x] {:pre [(: x int)] :post [(: % tuple)]} x)\n\
               (deff #^ Row named [x] {:post [(: % tuple)]} x)\n\
               (deff #^ Row mapped [x] {:post [(: % Mapping)]} x)\n\
               (defn #^ JsonValue load [x] x)\n\
               (defn split [x] (defn inner [] #(1 2)) (when x (return #(x x))) x)\n\
               (defn #^ dict _private [] 1)\n";
    let py = "from typing import Any\nclass Row:\n    meta: dict[str, Any]\n    ok: dict[str, int]\n    def pair(self) -> tuple[int, str]: ...\ndef rows() -> 'list[dict]': ...\n";
    let good = "(defrecord Charge (#^ Meta meta) (#^ (get dict #(str Row)) index))\n(defk decide [x] {:post [(: % Decision)]} (Decision :x x))\n(defn #^ (get tuple #(Row ...)) rows [] #())\n";
    let dir = typed_repo(&[
        ("app/core/bad.hy", bad.to_string()),
        ("app/core/bad_py.py", py.to_string()),
        ("app/core/good.hy", good.to_string()),
        ("app/core/tests/test_x.hy", "(defn #^ dict helper [] 1)\n".to_string()),
        ("other/outside.hy", "(defn #^ dict helper [] 1)\n".to_string()),
    ]);
    let (code, report) = editor(dir.path());
    let mut expected: Vec<String> = [
        "app/core/bad.hy::DOEFF144::field:Charge.meta",
        "app/core/bad.hy::DOEFF144::field:Plain.pair",
        "app/core/bad.hy::DOEFF144::post:decide",
        "app/core/bad.hy::DOEFF144::post:mapped",
        "app/core/bad.hy::DOEFF144::return:load",
        "app/core/bad.hy::DOEFF144::pair:split",
        "app/core/bad_py.py::DOEFF144::field:Row.meta",
        "app/core/bad_py.py::DOEFF144::return:Row.pair",
        "app/core/bad_py.py::DOEFF144::return:rows",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    expected.sort();
    assert_eq!(keys(&report, "DOEFF144"), expected, "{}", report);
    assert_ne!(code, 0, "a new hit is an error");
    let decide = violation(&report, "app/core/bad.hy::DOEFF144::post:decide");
    assert_eq!(decide["level"], "critical", "{}", decide);
    assert!(decide["message"].as_str().unwrap().contains("answer (:post, no annotation on the name) decide has type bare tuple tuple"), "{}", decide["message"]);
    assert_eq!(report["errors"], serde_json::json!([]), "{}", report);
}

/// A .pyi that declares a kw-only record of a .hy with @dataclass lacking kw_only=True hits once per class. A fixed .pyi,
/// a .pyi with no .hy of the same name, and a class without @dataclass do not hit.
#[test]
fn record_stubs_red_when_kw_only_record_stub_lacks_kw_only() {
    let hy = "(defrecord Row (#^ str a))\n(defclass [(dataclass :frozen True :kw-only True)] Manual [] (#^ int n))\n(defrecord Fine (#^ str b))\n(defrecord Bare (#^ str c))\n";
    let stub = "from dataclasses import dataclass\n@dataclass(frozen=True)\nclass Row:\n    a: str\n@dataclass\nclass Manual:\n    n: int\n\
                @dataclass(frozen=True, kw_only=True)\nclass Fine:\n    b: str\nclass Bare:\n    c: str\n";
    let dir = typed_repo(&[
        ("app/core/rows.hy", hy.to_string()),
        ("app/core/rows.pyi", stub.to_string()),
        ("app/core/lonely.pyi", "from dataclasses import dataclass\n@dataclass\nclass Row:\n    a: str\n".to_string()),
    ]);
    let (_, report) = editor(dir.path());
    assert_eq!(keys(&report, "DOEFF145"), vec!["app/core/rows.pyi::DOEFF145::Manual".to_string(), "app/core/rows.pyi::DOEFF145::Row".to_string()], "{}", report);
    let row = violation(&report, "app/core/rows.pyi::DOEFF145::Row");
    assert_eq!(row["level"], "critical", "{}", row);
    assert_eq!(row["range"]["start"]["line"], 1, "the position is the @dataclass decorator: {}", row);
    // The fixed shape emits nothing.
    std::fs::write(dir.path().join("app/core/rows.pyi"), stub.replace("@dataclass(frozen=True)\nclass Row", "@dataclass(frozen=True, kw_only=True)\nclass Row").replace("@dataclass\nclass Manual", "@dataclass(kw_only=True)\nclass Manual")).unwrap();
    let (_, fixed) = editor(dir.path());
    assert!(keys(&fixed, "DOEFF145").is_empty(), "{}", fixed);
}

/// Condition: DOEFF144 and 145 are judged per file, so if a named path is given they read only the files under it (they do not read the whole
/// repo). A whole run reads all the declared files — whether an unreadable file (not UTF-8) appears in the reasons distinguishes the population read.
#[test]
fn typed_value_rules_read_only_the_named_files() {
    let dir = typed_repo(&[("app/core/named.hy", "(defn #^ dict load [] 1)\n".to_string())]);
    std::fs::write(dir.path().join("app/core/broken.hy"), [0xffu8, 0xfe, b'\n']).unwrap();
    std::fs::write(dir.path().join("app/core/broken.pyi"), [0xffu8, 0xfe, b'\n']).unwrap();
    let (_, whole_out, whole_err) = run(dir.path(), &["--no-log"], None);
    assert!(whole_err.contains("app/core/broken.hy: "), "a whole run reads all declared files: {}\n{}", whole_err, whole_out);
    assert!(whole_err.contains("app/core/broken.pyi: "), "a whole run reads all declared .pyi files: {}\n{}", whole_err, whole_out);
    let (code, named_out, named_err) = run(dir.path(), &["--no-log", "app/core/named.hy"], None);
    assert!(!named_err.contains("broken"), "a named run reads only the named file: {}", named_err);
    assert!(named_out.contains("DOEFF144") && named_out.contains("named.hy"), "a hit in the named file appears: {}\n{}", named_out, named_err);
    assert_ne!(code, 0, "a new hit is an error");
}

/// Misreads of :typed-values and :record-stubs (not a dictionary, no :files, an unknown key) become config errors with a position.
#[test]
fn typed_value_declaration_misreadings_are_config_errors() {
    let dir = world_repo_with(&[], "", "[\"DOEFF144\", \"DOEFF145\"]");
    let arch_path = dir.path().join("architecture.hy");
    let text = std::fs::read_to_string(&arch_path)
        .unwrap()
        .replace(":foundation foundation", ":foundation foundation\n  :typed-values [\"app/**\"]\n  :record-stubs {:except [\"x/**\"]}");
    std::fs::write(&arch_path, text).unwrap();
    let (code, stdout, stderr) = run(dir.path(), &["--no-log"], None);
    let all = format!("{}{}", stdout, stderr);
    assert_ne!(code, 0, "{}", all);
    assert!(all.contains(":typed-values must be a dictionary {:files [..] :except [..]}"), "{}", all);
    assert!(all.contains(":record-stubs has no :files (globs of the files to read)"), "{}", all);
}

/// Review finding (#1191): even a run that names only the .hy judges the adjacent .pyi of the same name (one matching the declaration's glob) and emits with the .pyi's key.
#[test]
fn record_stubs_judge_the_stub_next_to_a_named_hy() {
    let dir = typed_repo(&[
        ("app/core/rows.hy", "(defrecord Row (#^ str a))\n".to_string()),
        ("app/core/rows.pyi", "from dataclasses import dataclass\n@dataclass(frozen=True)\nclass Row:\n    a: str\n".to_string()),
        ("app/core/other.hy", "(defrecord Other (#^ str a))\n".to_string()),
        ("app/core/other.pyi", "from dataclasses import dataclass\n@dataclass\nclass Other:\n    a: str\n".to_string()),
    ]);
    let (code, stdout, stderr) = run(dir.path(), &["--no-log", "--output-format", "editor-json", "--whole-repo-rules", "app/core/rows.hy"], None);
    let report: Value = serde_json::from_str(&stdout).unwrap_or_else(|e| panic!("{}: {}\n{}", e, stdout, stderr));
    assert_eq!(keys(&report, "DOEFF145"), vec!["app/core/rows.pyi::DOEFF145::Row".to_string()], "{}", report);
    assert_ne!(code, 0);
}

/// A pre-save single-file run (--stdin): the .hy contents come from stdin, the adjacent .pyi is read from disk, and the hit is emitted with the .pyi's path. DOEFF144 also
/// judges by the stdin contents (not the disk contents).
#[test]
fn stdin_run_judges_unsaved_hy_for_typed_values_and_record_stubs() {
    let dir = typed_repo(&[
        ("app/core/rows.hy", "(defclass Row [] (#^ str a))\n".to_string()),
        ("app/core/rows.pyi", "from dataclasses import dataclass\n@dataclass(frozen=True)\nclass Row:\n    a: str\n".to_string()),
    ]);
    let unsaved = "(defrecord Row (#^ str a))\n(defn #^ dict load [] 1)\n";
    let (_, stdout, stderr) = run(dir.path(), &["--output-format", "editor-json", "--no-log", "--stdin", "--path", "app/core/rows.hy"], Some(unsaved));
    let report: Value = serde_json::from_str(&stdout).unwrap_or_else(|e| panic!("{}: {}\n{}", e, stdout, stderr));
    assert_eq!(keys(&report, "DOEFF145"), vec!["app/core/rows.pyi::DOEFF145::Row".to_string()], "{}", report);
    assert_eq!(keys(&report, "DOEFF144"), vec!["app/core/rows.hy::DOEFF144::return:load".to_string()], "{}", report);
    // The .hy on disk is a defclass (not kw-only), so DOEFF145 does not hit in a whole run.
    let (_, whole) = editor(dir.path());
    assert!(keys(&whole, "DOEFF145").is_empty(), "{}", whole);
}

/// A .pyi matching :except of :record-stubs is not read.
#[test]
fn record_stubs_except_is_honoured() {
    let hy = "(defrecord Row (#^ str a))\n".to_string();
    let stub = "from dataclasses import dataclass\n@dataclass\nclass Row:\n    a: str\n".to_string();
    let dir = typed_repo(&[
        ("app/core/rows.hy", hy),
        ("app/core/rows.pyi", stub),
    ]);
    let (_, report) = editor(dir.path());
    assert_eq!(keys(&report, "DOEFF145"), vec!["app/core/rows.pyi::DOEFF145::Row".to_string()], "{}", report);
    let arch_path = dir.path().join("architecture.hy");
    let text = std::fs::read_to_string(&arch_path).unwrap().replace(":except [\"**/__pycache__/**\"]}", ":except [\"**/__pycache__/**\" \"app/core/**\"]}");
    std::fs::write(&arch_path, text).unwrap();
    let (_, excepted) = editor(dir.path());
    assert!(keys(&excepted, "DOEFF145").is_empty(), "{}", excepted);
}
