//! Tests for the layer rules (DOEFF101 to 108) and `--output-format editor-json` — build a temporary repo, run the binary, and inspect the output JSON.
//! Each rule has bad examples (a violation appears) and good examples (none appears), in both Hy and Python.
//!
//! One test binary: this file holds the temporary repos and the readers of the report that more than one group uses, and each group of rules is a module.

mod architecture;
mod boundary;
mod confined;
mod definitions;
mod intent_fakes;
mod layers;
mod registry;
mod retired;
mod services;
mod translation;
mod typed_values;
mod world;

use serde_json::Value;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

/// Settings used by the tests (4 layers, laws, registry, environment words). `extra` can be appended at the end.
fn config(extra: &str) -> String {
    format!(
        r#"
[tool.doeff-linter]
enable = ["DOEFF101", "DOEFF102", "DOEFF103", "DOEFF104", "DOEFF105", "DOEFF106", "DOEFF107", "DOEFF108", "DOEFF016"]

[tool.doeff-linter.layers]
order = ["core", "intent", "foundation", "entry"]
paths = {{ core = "app/core", intent = "app/intent", foundation = "app/foundation", entry = "app/entry" }}
exclude = ["tests"]
types_only = ["intent"]

[tool.doeff-linter.layers.allow_imports]
core = ["core", "intent"]
intent = ["intent"]
foundation = ["foundation"]
entry = ["core", "intent", "foundation", "entry"]

[tool.doeff-linter.layers.forbid_modules]
core = ["httpx", "subprocess", "urllib.request"]

[tool.doeff-linter.roles]
names = ["judgment", "type", "intent", "foundation", "entry"]
[tool.doeff-linter.roles.by_layer]
core = ["judgment", "type"]
intent = ["intent", "type"]
foundation = ["foundation"]
entry = ["entry"]
[tool.doeff-linter.roles.describe]
translation = "translation handler"

[tool.doeff-linter.layers.describe.core]
summary = "business judgment"
knows = "business judgment"
does_not_know = "means of communication"
question = "Does it stay the same when communication changes?"

[tool.doeff-linter.layers.describe.foundation]
knows = "real I/O"

[tool.doeff-linter.raw_side_effects]
allowed_layers = ["foundation", "entry"]

[tool.doeff-linter.environment_names]
words = ["fake", "local", "wire"]
paths = ["app/core", "app/billing"]
exclude_parts = ["tests"]
assembly_files = ["handler_sets.hy"]

[[tool.doeff-linter.laws]]
name = "core-imports-only-intent"
adr = "ADR-TEST"
rules = ["DOEFF101", "DOEFF102"]
layers = ["core"]
statement = "core reads only intent"

[[tool.doeff-linter.laws]]
name = "no-environment-name"
adr = "ADR-TEST"
rules = ["DOEFF108"]
statement = "no environment words in business names"

[[tool.doeff-linter.laws]]
name = "not-wired-yet"
adr = "ADR-TEST"
statement = "a law with no hook yet"

[[tool.doeff-linter.laws]]
name = "absolute-imports"
rules = ["DOEFF016"]
statement = "do not use relative imports"

[tool.doeff-linter.registry]
dirs = ["registry/BREACHES"]
files = ["registry/keys.txt"]
{extra}
"#
    )
}

/// Build a temporary repo (pyproject.toml and a list of files).
fn repo(files: &[(&str, &str)], extra_config: &str) -> tempfile::TempDir {
    let dir = tempfile::TempDir::new().unwrap();
    std::fs::write(dir.path().join("pyproject.toml"), config(extra_config)).unwrap();
    std::fs::create_dir_all(dir.path().join("registry/BREACHES")).unwrap();
    std::fs::write(dir.path().join("registry/keys.txt"), "").unwrap();
    for (rel, text) in files {
        let path = dir.path().join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
    dir
}

/// Run the binary at the root and return (exit code, stdout, stderr). Can pass stdin.
fn run(root: &Path, args: &[&str], stdin: Option<&str>) -> (i32, String, String) {
    let mut child = Command::new(env!("CARGO_BIN_EXE_doeff-linter"))
        .args(args)
        .current_dir(root)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(stdin.unwrap_or("").as_bytes()).unwrap();
    let output = child.wait_with_output().unwrap();
    (output.status.code().unwrap_or(-1), String::from_utf8_lossy(&output.stdout).into_owned(), String::from_utf8_lossy(&output.stderr).into_owned())
}

/// Run editor-json over the whole repo and return (exit code, JSON).
fn editor(root: &Path) -> (i32, Value) {
    let (code, stdout, stderr) = run(root, &["--output-format", "editor-json", "--no-log"], None);
    let value: Value = serde_json::from_str(&stdout).unwrap_or_else(|e| panic!("not JSON ({}): {}\n{}", e, stdout, stderr));
    (code, value)
}

/// From the list of violations, list the keys of rule `rule`.
fn keys(report: &Value, rule: &str) -> Vec<String> {
    let mut keys: Vec<String> = report["violations"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|v| v["rule"] == rule)
        .map(|v| v["key"].as_str().unwrap_or("").to_string())
        .collect();
    keys.sort();
    keys
}

/// Take the violation with key `key`.
fn violation<'a>(report: &'a Value, key: &str) -> &'a Value {
    report["violations"].as_array().unwrap().iter().find(|v| v["key"] == key).unwrap_or_else(|| panic!("key {} is missing: {}", key, report))
}

const FOUNDATION_HY: &str = "(val MODULE-TAGS {:context \"io\" :role \"foundation\"})\n(defn send [x] x)\n";

/// Look up a violation's explanation (subject, reason, law_statement) by key.
fn explanation<'a>(report: &'a Value, key: &str) -> &'a Value {
    &violation(report, key)["explanation"]
}

/// The head lines of the tag (context and role).
fn tags(context: &str, role: &str) -> String {
    format!("(val MODULE-TAGS {{:context \"{}\" :role \"{}\"}})\n", context, role)
}

/// A repo with only the definition-writing rules (DOEFF110 to 112).
fn definition_repo(files: &[(&str, &str)], extra: &str) -> tempfile::TempDir {
    let dir = tempfile::TempDir::new().unwrap();
    let config = format!(
        r#"
[tool.doeff-linter]
enable = ["DOEFF110", "DOEFF111", "DOEFF112"]
[tool.doeff-linter.definitions]
exclude = ["vendor/macros"]
exclude_parts = ["tests"]
[tool.doeff-linter.registry]
files = ["known.txt"]
{extra}
"#
    );
    std::fs::write(dir.path().join("pyproject.toml"), config).unwrap();
    std::fs::write(dir.path().join("known.txt"), "").unwrap();
    for (rel, text) in files {
        let path = dir.path().join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
    dir
}

/// The DOEFF120 repo — architecture.hy (with foundation and :wire-modules), a TOML with only DOEFF120, and a registry of known breaches.
fn json_value_repo(files: &[(&str, &str)], registry: &str) -> tempfile::TempDir {
    let dir = tempfile::TempDir::new().unwrap();
    std::fs::write(
        dir.path().join("architecture.hy"),
        r#"(defarchitecture sample
  :root "app"
  :layers [(layer core :roles [judgment type])
           (layer intent :roles [intent type])
           (layer protocol :roles [translation])
           (layer foundation :roles [foundation])]
  :foundation foundation
  :wire-modules ["app.foundation.records_client" app.billing.protocol.wire_*])
(defservice billing "Billing" {:layers [core intent protocol]})
"#,
    )
    .unwrap();
    std::fs::write(
        dir.path().join("pyproject.toml"),
        "[tool.doeff-linter]\nenable = [\"DOEFF120\"]\n[tool.doeff-linter.registry]\nfiles = [\"known.txt\"]\n[tool.doeff-linter.rules.DOEFF120]\nregistered_severity = \"info\"\n",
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

/// A world_repo with elements added to the list (`extra` is the element appended at the end of the :world-handlers list; `enable` is the list of rules).
fn world_repo_with(files: &[(&str, String)], extra: &str, enable: &str) -> tempfile::TempDir {
    let dir = tempfile::TempDir::new().unwrap();
    let architecture = r#"
(defarchitecture sample
  :root "app"
  :layers [(layer core :roles [judgment] :imports [core])
           (layer foundation :roles [foundation] :imports [foundation])
           (layer entry :roles [entry] :imports [core foundation entry])]
  :foundation foundation
  :world-handlers [(world-handler "app.foundation.host:with-host" :touches [http file]
                     :wraps ["doeff_core_effects._os_file:os-file-handler"])EXTRA])
(defservice billing "Billing" {:layers [core entry]})
"#
    .replace("EXTRA", extra);
    std::fs::write(dir.path().join("architecture.hy"), architecture).unwrap();
    std::fs::write(dir.path().join("pyproject.toml"), format!("[tool.doeff-linter]\nenable = {}\n", enable)).unwrap();
    for (rel, text) in files {
        let path = dir.path().join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
    dir
}

/// A temporary repo with DOEFF150 and DOEFF151 declarations added to architecture.hy. The words and calls are test material in the shape of a
/// downstream repo's declarations — the linter itself holds no table of words. The CJK word 席 and the Japanese form of the
/// conversation-means-agent pattern check that a word with no ASCII word boundary stands alone and that a Japanese-form pattern hits.
fn retired_repo(files: &[(&str, String)]) -> tempfile::TempDir {
    let dir = world_repo_with(files, "", "[\"DOEFF150\", \"DOEFF151\"]");
    let arch_path = dir.path().join("architecture.hy");
    let declarations = r#":foundation foundation
  :retired-words [(retired-words "vocabulary" :words ["席" "mailbox" "letter" "auth home" "mail" "sweep"]
                    :files ["README.md" "app/**/*.hy" "app/**/*.md" "app/**/*.json" "app/**/*.py" "app/**/*.sh"] :except ["app/terms.json"]
                    :rule-lines ["do not use" "do not place"] :instead "chat, agent / Message / retired / reconcile")
                  (retired-words "conversation-means-agent"
                    :patterns [r"会話\s*[（(]\s*(?:意味は|=)\s*agent" r"(?i)\bconversation\s+(?:means|is|=)\s+(?:an?\s+|one\s+)?agent\b"]
                    :files ["docs/**/*.md" "docs/**/*.txt"] :instead "write the chat id for a conversation id, and agent for a participant")
                  (retired-words "conversation-names" :patterns [r"(?i)conversation"] :files ["app/chat/**/*.hy" "app/chat/**/*.py"]
                    :in names :instead "chat・agent・participation")]
  :retired-calls [(retired-calls "clock" :calls ["Now" "Elapsed" "EpochMillis" "ReadClock" "time.time"]
                    :files ["app/**/*.hy"] :except ["app/**/tests/**"] :instead "(GetMonotonic) or (GetTime) (doeff-time)")]"#;
    let text = std::fs::read_to_string(&arch_path).unwrap().replace(":foundation foundation", declarations);
    std::fs::write(&arch_path, text).unwrap();
    dir
}

/// Read the top-level field judged_rules of editor-json (the IDs of the rules judged in this run).
fn judged_rules(report: &Value) -> Vec<String> {
    report["judged_rules"].as_array().unwrap_or_else(|| panic!("judged_rules is missing: {}", report)).iter().map(|r| r.as_str().unwrap().to_string()).collect()
}

/// Write the output of editor-json run at root to the baseline file, and return its path.
fn baseline_file(root: &Path) -> std::path::PathBuf {
    let (_, stdout, stderr) = run(root, &["--output-format", "editor-json", "--no-log"], None);
    assert!(serde_json::from_str::<Value>(&stdout).is_ok(), "the baseline output is not JSON: {}\n{}", stdout, stderr);
    let path = root.join("baseline.json");
    std::fs::write(&path, stdout).unwrap();
    path
}
