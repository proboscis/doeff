//! Retired words, paths and calls, and which files a named run of the one-file rules reads.

use super::*;

/// C11: each word decided not to be used hits once per word (counterexample = one per word), and part of another word, a line that states the rule, a file outside the declaration, and a
/// file in :except do not hit. A semantic spelling is a regular expression, and the group of definition names looks only at definition names. New hits are critical.
#[test]
fn retired_words_hit_once_per_word_and_skip_rule_lines() {
    let words = ["席", "mailbox", "letter", "auth home", "mail", "sweep"];
    let mut files: Vec<(String, String)> = words.iter().enumerate().map(|(i, w)| (format!("app/billing/w{}.hy", i), format!(";; heading\n(setv note \"write {} in the body\")\n", w))).collect();
    files.extend([
        ("README.md".to_string(), "Write Message for the post. email address and mail-box are different words.\nwords we do not use = 席 / mail\n".to_string()),
        ("docs/README.md".to_string(), "mail is not the root README, so it is outside the declaration\n".to_string()),
        ("app/terms.json".to_string(), "{\"terms\": [{\"term\": \"mail\"}]}\n".to_string()),
        ("docs/design/turns.txt".to_string(), "会話(意味は agent) receives the chat\nconversation means agent\n会話 holds the agent's turns\n".to_string()),
        (
            "app/chat/rows.hy".to_string(),
            "(defrecord ConversationSlice (#^ str chat))\n(setv CHAT-KIND \"conversation\") ; the spelling conversation is only in values and comments\n(defk chat-of [row] row.chat)\n"
                .to_string(),
        ),
    ]);
    let refs: Vec<(&str, String)> = files.iter().map(|(p, t)| (p.as_str(), t.clone())).collect();
    let dir = retired_repo(&refs);
    let (_, report) = editor(dir.path());
    let mut expected: Vec<String> = words.iter().enumerate().map(|(i, w)| format!("app/billing/w{}.hy::DOEFF150::{}", i, w)).collect();
    // The semantic spelling hits 2 lines (the Japanese form and the English form), and both become keys of the group name.
    expected.extend([
        "app/chat/rows.hy::DOEFF150::conversation-names".to_string(),
        "docs/design/turns.txt::DOEFF150::conversation-means-agent".to_string(),
        "docs/design/turns.txt::DOEFF150::conversation-means-agent".to_string(),
    ]);
    expected.sort();
    assert_eq!(keys(&report, "DOEFF150"), expected, "{}", report);
    let turns: Vec<&Value> = report["violations"].as_array().unwrap().iter().filter(|v| v["key"] == "docs/design/turns.txt::DOEFF150::conversation-means-agent").collect();
    assert_eq!(turns.len(), 2, "one hit per line for a semantic spelling: {:?}", turns);
    let mail = violation(&report, "app/billing/w4.hy::DOEFF150::mail");
    assert_eq!(mail["level"], "critical", "{}", mail);
    assert_eq!(mail["range"]["start"]["line"], 1);
    assert!(mail["message"].as_str().unwrap().contains("retired spelling mail (group vocabulary, instead:"), "{}", mail["message"]);
    let names = violation(&report, "app/chat/rows.hy::DOEFF150::conversation-names");
    assert!(names["message"].as_str().unwrap().contains("definition name ConversationSlice"), "{}", names["message"]);
}

/// `:in lines` counts only spellings in code that is actually used — Hy symbols, field names, command
/// strings, other strings, and Python and shell code fire; comments (Hy `;`, Python and shell `#`), definition docstrings, and `.md` bodies do not.
#[test]
fn retired_words_count_code_not_comments_docstrings_or_markdown() {
    let dir = retired_repo(&[
        ("app/billing/symbol.hy", ";; comment on mail\n(setv mail 1)\n".to_string()),
        ("app/billing/field.hy", "(defrecord Row (#^ str letter))\n".to_string()),
        ("app/billing/command.hy", "(defk run [] (RunProcess \"cd x && mail -s hi\"))\n".to_string()),
        ("app/billing/code.py", "\"\"\"the mail module\"\"\"\nimport os  # mail is a comment\nsend = os.environ[\"mail\"]\n".to_string()),
        ("app/billing/run.sh", "# comment on mail\nexec mail -s hi\n".to_string()),
        (
            "app/billing/quiet.hy",
            ";;; head comment on mail\n(defk send [x]\n  \"to send mail\"\n  x) ; letter is a comment\n(defclass Box [] \"the mail box\" (setv n 1))\n\
             (setv note \"email address and mail-box are different words\")\n(setv rule \"mail\") ; an example of a word we do not use\n"
                .to_string(),
        ),
        ("app/billing/prose.md", "# mail\nmail and letter in the body\n```sh\nexec mail -s hi\n```\n".to_string()),
        ("app/billing/quiet.py", "def f():\n    '''function of mail'''\n    return 1  # letter\n".to_string()),
        ("app/billing/quiet.sh", "#!/bin/sh\n# comment on mail\necho $# ${#x}  # letter\n".to_string()),
    ]);
    let (_, report) = editor(dir.path());
    assert_eq!(
        keys(&report, "DOEFF150"),
        vec![
            "app/billing/code.py::DOEFF150::mail",
            "app/billing/command.hy::DOEFF150::mail",
            "app/billing/field.hy::DOEFF150::letter",
            "app/billing/run.sh::DOEFF150::mail",
            "app/billing/symbol.hy::DOEFF150::mail",
        ],
        "{}",
        report
    );
    let symbol = violation(&report, "app/billing/symbol.hy::DOEFF150::mail");
    assert_eq!(symbol["range"]["start"]["line"], 1, "the line of code, not of the comment: {}", symbol);
}

/// A `:in paths` group looks only at the file name (before the last `.`) — a file with a retired name hits once per word; contents, dir names, and
/// part of another word do not hit. :rule-lines takes effect only for :in lines, so combining it with :in paths is a declaration problem.
#[test]
fn retired_paths_hit_the_file_name_only() {
    let dir = world_repo_with(
        &[
            ("app/operators/worker.hy", "(defk run [] 1)\n".to_string()),
            ("app/operators/design_request.hy", "(defk run [] 1)\n".to_string()),
            ("app/operators/worker_pool.hy", "(defk run [] 1)\n".to_string()),
            ("app/operators/probe.hy", "(setv worker 1) ; worker is content only\n".to_string()),
            ("app/worker/probe.hy", "(defk run [] 1)\n".to_string()),
        ],
        "",
        "[\"DOEFF150\"]",
    );
    let arch_path = dir.path().join("architecture.hy");
    let declarations = r#":foundation foundation
  :retired-words [(retired-words "retired-operators" :words ["worker" "design_request"] :files ["app/operators/*.hy"]
                    :in paths :instead "do not re-place retired operator files")]"#;
    let text = std::fs::read_to_string(&arch_path).unwrap().replace(":foundation foundation", declarations);
    std::fs::write(&arch_path, &text).unwrap();
    let (_, report) = editor(dir.path());
    assert_eq!(
        keys(&report, "DOEFF150"),
        vec!["app/operators/design_request.hy::DOEFF150::design_request", "app/operators/worker.hy::DOEFF150::worker"],
        "{}",
        report
    );
    let worker = violation(&report, "app/operators/worker.hy::DOEFF150::worker");
    assert!(worker["message"].as_str().unwrap().contains("retired spelling worker in a file name"), "{}", worker["message"]);
    assert_eq!(worker["level"], "critical", "{}", worker);
    std::fs::write(&arch_path, text.replace(":in paths", ":in paths :rule-lines [\"do not use\"]")).unwrap();
    let (code, _, stderr) = run(dir.path(), &["--no-log"], None);
    assert!(stderr.contains(":rule-lines of retired-words"), "{}", stderr);
    assert_ne!(code, 0, "a declaration error stops without running");
}

/// C11: a retired call hits once per call (counterexample = one per call), and comments, strings, discarded forms, test files in :except,
/// and places that merely name it as a value do not hit.
#[test]
fn retired_calls_hit_once_per_call() {
    let calls = ["Now", "Elapsed", "EpochMillis", "ReadClock", "time.time"];
    let mut files: Vec<(String, String)> = calls.iter().enumerate().map(|(i, c)| (format!("app/billing/c{}.hy", i), format!("(defk stamp [] ({}))\n", c))).collect();
    files.extend([
        (
            "app/billing/quiet.hy".to_string(),
            ";; the effects (Now) and (Elapsed) are retired (elapsed time is (GetMonotonic))\n(setv note \"(time.time)\")\n#_(Now)\n(setv clock Now)\n(defk ok [] (GetMonotonic))\n"
                .to_string(),
        ),
        ("app/billing/tests/test_clock.hy".to_string(), "(deftest test-clock (Now))\n".to_string()),
    ]);
    let refs: Vec<(&str, String)> = files.iter().map(|(p, t)| (p.as_str(), t.clone())).collect();
    let dir = retired_repo(&refs);
    let (_, report) = editor(dir.path());
    let mut expected: Vec<String> = calls.iter().enumerate().map(|(i, c)| format!("app/billing/c{}.hy::DOEFF151::{}", i, c)).collect();
    expected.sort();
    assert_eq!(keys(&report, "DOEFF151"), expected, "{}", report);
    let now = violation(&report, "app/billing/c0.hy::DOEFF151::Now");
    assert_eq!(now["level"], "critical");
    assert_eq!(now["range"]["start"]["character"], 16, "the position is the head symbol of the call: {}", now);
}

/// Condition: a rule judged per file reads only the files under the named path if one is given (it does not read the whole repo).
/// A whole run reads all the declared files — whether an unreadable file (not UTF-8) appears in the reasons distinguishes the population of files read.
#[test]
fn retired_rules_read_only_the_named_files() {
    let dir = retired_repo(&[("app/billing/named.hy", "(setv note \"send mail\")\n".to_string())]);
    std::fs::write(dir.path().join("app/billing/broken.md"), [0xffu8, 0xfe, b'\n']).unwrap();
    let (_, whole_out, whole_err) = run(dir.path(), &["--no-log"], None);
    assert!(whole_err.contains("app/billing/broken.md: cannot read"), "a whole run reads all declared files: {}\n{}", whole_err, whole_out);
    let (code, named_out, named_err) = run(dir.path(), &["--no-log", "app/billing/named.hy"], None);
    assert!(!named_err.contains("broken.md"), "a named run reads only the named file: {}", named_err);
    assert!(named_out.contains("DOEFF150") && named_out.contains("named.hy"), "a hit in the named file appears: {}\n{}", named_out, named_err);
    assert_ne!(code, 0, "a new hit is an error");
}

/// Condition: DOEFF120 judges each file from its own contents, so a named run reads only the files under the named path (the commit hook does not read every Python and Hy file of the repo).
/// Whether an unreadable file (not UTF-8) outside the named path appears in the reasons distinguishes the population of files read; a hit in the named file still appears.
#[test]
fn json_value_rule_reads_only_the_named_files() {
    let decide = "(import doeff_hy.wire [JsonValue])\n(defk decide [#^ JsonValue payload] {:pre [] :post []}\n  \"Receives a JsonValue and decides\"\n  (get payload \"k\"))\n";
    let dir = json_value_repo(&[("app/billing/core/decide.hy", decide)], "");
    std::fs::write(dir.path().join("app/billing/core/broken.py"), [0xffu8, 0xfe, b'\n']).unwrap();
    let (_, whole_out, whole_err) = run(dir.path(), &["--no-log"], None);
    assert!(whole_err.contains("app/billing/core/broken.py: cannot read"), "a whole run reads every candidate file: {}\n{}", whole_err, whole_out);
    let (code, named_out, named_err) = run(dir.path(), &["--no-log", "app/billing/core/decide.hy"], None);
    assert!(!named_err.contains("broken.py"), "a named run reads only the named file: {}", named_err);
    assert!(named_out.contains("DOEFF120") && named_out.contains("decide.hy"), "a hit in the named file appears: {}\n{}", named_out, named_err);
    assert_ne!(code, 0, "a hit is an error");
}

/// Condition: the unreadable-file notice (DOEFF128) of a named run (the commit hook) reads and parses only the files under the named path, not every Hy file of the repo.
/// The count of files read is printed by the timing instrument (`DOEFF_LINTER_TIMING`); the notice of a whole run still covers every file.
#[test]
fn the_unreadable_file_notice_of_a_named_run_reads_only_the_named_files() {
    let files = [
        ("app/core/broken.hy", "(val MODULE-TAGS {:context \"c\" :role \"judgment\"})\n(defk f [x]\n  (print \"no end)\n"),
        ("app/core/fine.hy", "(val MODULE-TAGS {:context \"c\" :role \"judgment\"})\n(defk g [xs] (print f\"{(.join \"; \" xs)}\"))\n"),
    ];
    let dir = repo(&files, "");
    let timing_lines = |args: &[&str]| -> (i32, String, String) {
        let output = Command::new(env!("CARGO_BIN_EXE_doeff-linter"))
            .args(args)
            .current_dir(dir.path())
            .env("DOEFF_LINTER_TIMING", "1")
            .stdin(Stdio::null())
            .output()
            .unwrap();
        (output.status.code().unwrap_or(-1), String::from_utf8_lossy(&output.stdout).into_owned(), String::from_utf8_lossy(&output.stderr).into_owned())
    };
    let (_, whole_out, whole_err) = timing_lines(&["--output-format", "editor-json", "--no-log"]);
    assert!(whole_err.contains("doeff-linter-timing: unreadable-findings files=2"), "a whole run reads every Hy file: {}", whole_err);
    assert!(whole_out.contains("app/core/broken.hy::DOEFF128"), "{}", whole_out);
    let (_, named_out, named_err) = timing_lines(&["--output-format", "editor-json", "--no-log", "app/core/fine.hy"]);
    assert!(named_err.contains("doeff-linter-timing: unreadable-findings files=1"), "a named run reads only the named file: {}", named_err);
    assert!(!named_out.contains("broken.hy"), "the notice of a file outside the named path is not reported: {}", named_out);
}

/// Misreads of a declaration (an unreadable regular expression, a backslash in an ordinary string, no :files, a word outside :in) become config errors with a position.
#[test]
fn retired_declaration_misreadings_are_config_errors() {
    let dir = world_repo_with(&[], "", "[\"DOEFF150\"]");
    let arch_path = dir.path().join("architecture.hy");
    let text = std::fs::read_to_string(&arch_path).unwrap().replace(
        ":foundation foundation",
        ":foundation foundation\n  :retired-words [(retired-words \"a\" :patterns [r\"(\"] :files [\"x/**\"] :instead \"y\")\n                  (retired-words \"b\" :patterns [\"\\\\s+\"] :files [\"x/**\"] :instead \"y\")\n                  (retired-words \"c\" :words [\"z\"] :instead \"y\" :in everywhere)]",
    );
    std::fs::write(&arch_path, text).unwrap();
    let (code, stdout, stderr) = run(dir.path(), &["--no-log"], None);
    let all = format!("{}{}", stdout, stderr);
    assert_ne!(code, 0, "{}", all);
    assert!(all.contains("cannot read the regular expression ( of retired-words a"), "{}", all);
    assert!(all.contains("the regular expression of :patterns must be written as an r\"…\" string"), "{}", all);
    assert!(all.contains("retired-words c has no :files"), "{}", all);
    assert!(all.contains(":in must be lines, names, or paths"), "{}", all);
}

/// Contract file (the wire field carrier.mail and the stream-kind enum value mail — the shape of agora-controllers' agora-kinds.json and record-service.json).
/// letter appears nowhere (a spelling not in the contract).
const WIRE_CONTRACT: &str = r#"{"comment": "explanatory sentences about letter and mail are not collected",
  "kinds": {"conversation-input": {"schema": {"properties": {"status": {"properties": {"carrier": {"properties": {"mail": {"type": "string"}, "job": {"type": "string"}}}}}}}}},
  "$defs": {"storedEvent": {"properties": {"streamKind": {"enum": ["chat", "mail"]}}}},
  "examples": [{"note": "letter"}]}"#;

/// A temporary repo for the group that writes DOEFF150's :contract-files (and the DOEFF151 call group). contract_files is the contents of :contract-files, and contracts is
/// the contract files to place (path from the root and contents).
fn contract_repo(files: &[(&str, String)], contract_files: &str, contracts: &[(&str, &str)]) -> tempfile::TempDir {
    let dir = world_repo_with(files, "", "[\"DOEFF150\", \"DOEFF151\"]");
    let arch_path = dir.path().join("architecture.hy");
    let declarations = format!(
        r#":foundation foundation
  :retired-words [(retired-words "message" :words ["mail" "letter"] :files ["app/**/*.hy" "app/**/*.py"]
                    :contract-files [{}] :instead "Message")]
  :retired-calls [(retired-calls "clock" :calls ["Now"] :files ["app/**/*.hy"] :instead "(GetTime)")]"#,
        contract_files
    );
    let text = std::fs::read_to_string(&arch_path).unwrap().replace(":foundation foundation", &declarations);
    std::fs::write(&arch_path, text).unwrap();
    for (rel, text) in contracts {
        let path = dir.path().join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
    dir
}

/// Plan 2: words in the contract's spellings (key names, enum values) in :contract-files are not counted only when they are a Hy string whose contents are exactly that word,
/// the name of a defwire field definition, or a Python string whose contents are exactly that word. Internal names of the same spelling (variables, defrecord fields, loop
/// variables, Python names) and strings of a word not in the contract (letter) do hit. The hint does not recommend the registry, and makes the reader check the contract file.
#[test]
fn retired_words_skip_contract_strings_and_wire_fields_only() {
    let dir = contract_repo(
        &[
            ("app/billing/wire.hy", "(defwire InputCarrier \"taken mark\" {:names :camel} (#^ str job) (#^ str mail))\n".to_string()),
            ("app/billing/seen.hy", "(defwire InputSeen {:unknown :ignore} (setv #^ (| str None) mail None))\n".to_string()),
            ("app/billing/stream.hy", "(defk append [record] (.append record \"c\" \"id\" [] \"mail\"))\n".to_string()),
            ("app/billing/inner.hy", "(setv mail 1)\n".to_string()),
            ("app/billing/record.hy", "(defrecord Row (#^ str mail))\n".to_string()),
            ("app/billing/loop.hy", "(setv ids (lfor mail rows mail.id))\n".to_string()),
            ("app/billing/letter.hy", "(setv kind \"letter\")\n".to_string()),
            ("app/billing/vocab.py", "MESSAGE_SOURCE_MAIL = \"mail\"\nINPUT_CARRIER_MAIL = 'mail'\nmail = 1\n".to_string()),
            ("app/billing/clock.hy", "(defk stamp [] (Now))\n".to_string()),
        ],
        "\"docs/contracts/wire.json\"",
        &[("docs/contracts/wire.json", WIRE_CONTRACT)],
    );
    let (_, report) = editor(dir.path());
    assert_eq!(
        keys(&report, "DOEFF150"),
        vec![
            "app/billing/inner.hy::DOEFF150::mail",
            "app/billing/letter.hy::DOEFF150::letter",
            "app/billing/loop.hy::DOEFF150::mail",
            "app/billing/record.hy::DOEFF150::mail",
            "app/billing/vocab.py::DOEFF150::mail",
        ],
        "{}",
        report
    );
    let python = violation(&report, "app/billing/vocab.py::DOEFF150::mail");
    assert_eq!(python["range"]["start"]["line"], 2, "the line of the internal name, not of the 2-line contract value string: {}", python);
    for key in ["app/billing/inner.hy::DOEFF150::mail", "app/billing/clock.hy::DOEFF151::Now"] {
        let hint = violation(&report, key)["hint"].as_str().unwrap().to_string();
        assert!(!hint.contains("registry"), "the hint recommends the registry: {}", hint);
        assert!(!hint.contains(":rule-lines"), "the hint invites adding marks: {}", hint);
    }
    assert!(violation(&report, "app/billing/inner.hy::DOEFF150::mail")["hint"].as_str().unwrap().contains(":contract-files"));
}

/// When a :contract-files file is missing, is not JSON, has no contract spelling at all, or is written for a group that is not :in lines, it does not silently become empty
/// but becomes a declaration error with a position and stops without running.
#[test]
fn contract_files_misreadings_are_config_errors() {
    let dir = contract_repo(
        &[("app/billing/inner.hy", "(setv mail 1)\n".to_string())],
        "\"docs/contracts/missing.json\" \"docs/contracts/broken.json\" \"docs/contracts/empty.json\" \"../outside.json\"",
        &[("docs/contracts/broken.json", "{\"mail\": "), ("docs/contracts/empty.json", "[1, 2]")],
    );
    let (code, stdout, stderr) = run(dir.path(), &["--no-log"], None);
    let all = format!("{}{}", stdout, stderr);
    assert_eq!(code, 2, "a declaration error stops without running: {}", all);
    for needle in [
        "docs/contracts/missing.json (",
        "cannot be read:",
        "docs/contracts/broken.json (",
        "cannot be read as JSON",
        "docs/contracts/empty.json in :contract-files of retired-words message has no contract spelling at all (key names, enum / const values)",
        "../outside.json in :contract-files of retired-words message must be a path from the repo root",
    ] {
        assert!(all.contains(needle), "{} is missing:\n{}", needle, all);
    }
    assert!(!all.contains("DOEFF150"), "it was not run: {}", all);
    let arch_path = dir.path().join("architecture.hy");
    let text = std::fs::read_to_string(&arch_path).unwrap();
    let names = text
        .replace("\"docs/contracts/missing.json\" \"docs/contracts/broken.json\" \"docs/contracts/empty.json\" \"../outside.json\"", "\"docs/contracts/wire.json\"")
        .replace(":instead \"Message\")", ":in names :instead \"Message\")");
    std::fs::write(&arch_path, names).unwrap();
    std::fs::write(dir.path().join("docs/contracts/wire.json"), WIRE_CONTRACT).unwrap();
    let (code, stdout, stderr) = run(dir.path(), &["--no-log"], None);
    assert_eq!(code, 2, "{}{}", stdout, stderr);
    assert!(stderr.contains(":contract-files of retired-words message is effective only with :in lines"), "{}", stderr);
    std::fs::write(&arch_path, text.replace(":contract-files [\"docs/contracts/missing.json\" \"docs/contracts/broken.json\" \"docs/contracts/empty.json\" \"../outside.json\"]", ":contract-files []")).unwrap();
    let (code, _, stderr) = run(dir.path(), &["--no-log"], None);
    assert_eq!(code, 2, "{}", stderr);
    assert!(stderr.contains(":contract-files of retired-words message is empty"), "{}", stderr);
}
