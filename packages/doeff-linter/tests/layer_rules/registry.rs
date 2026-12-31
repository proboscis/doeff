//! Registry rows that no longer hit, the rules a run judged, and the comparison with a baseline (--baseline-report).

use super::*;

/// The DOEFF166 repo: it judges DOEFF110 and 111 (111 builds its key with the law name bare-needs-reason), and the registry is a one-key-per-file dir plus a one-key-per-line file.
fn stale_registry_repo(dir_keys: &[&str], listed: &str, enable: &str) -> tempfile::TempDir {
    let dir = tempfile::TempDir::new().unwrap();
    std::fs::write(dir.path().join("architecture.hy"), "(defarchitecture s :root \"app\" :layers [(layer core)])\n").unwrap();
    std::fs::write(
        dir.path().join("pyproject.toml"),
        format!(
            "[tool.doeff-linter]\nenable = [{}]\n[tool.doeff-linter.definitions]\n[tool.doeff-linter.registry]\ndirs = [\"reg/BREACHES\"]\nfiles = [\"known.txt\"]\n\n[[tool.doeff-linter.laws]]\nname = \"bare-needs-reason\"\nrules = [\"DOEFF111\"]\nstatement = \"write a reason for a plain function\"\n",
            enable
        ),
    )
    .unwrap();
    std::fs::create_dir_all(dir.path().join("reg/BREACHES")).unwrap();
    for (i, key) in dir_keys.iter().enumerate() {
        std::fs::write(dir.path().join(format!("reg/BREACHES/k{}.txt", i)), format!("{}\nreason\n", key)).unwrap();
    }
    std::fs::write(dir.path().join("known.txt"), listed).unwrap();
    std::fs::create_dir_all(dir.path().join("app/core")).unwrap();
    std::fs::write(dir.path().join("app/core/x.hy"), "(deff bare [row] row)\n(defn helper [] 1)\n").unwrap();
    dir
}

#[test]
fn registry_keys_that_no_longer_hit_are_errors_only_for_rules_judged_on_the_whole_repo() {
    let enable = "\"DOEFF110\", \"DOEFF111\", \"DOEFF166\"";
    // Keys that still hit (law name, rule ID), keys that no longer hit (a dir file and a list line), a key of a rule not in enable, and a key of another check whose rule cannot be looked up.
    // A rule not in enable (DOEFF119) is also judged in the same run because the key names it (previously it was not judged and missed).
    let dir = stale_registry_repo(
        &["app/core/x.hy::bare-needs-reason::bare", "app/core/x.hy::bare-needs-reason::gone", "app/core/x.hy::DOEFF119::Old"],
        "app/core/x.hy::DOEFF110::helper\napp/core/x.hy::DOEFF110::removed\nlayer/imports.hy::some-other-checker::x\n",
        enable,
    );
    let (code, report) = editor(dir.path());
    assert_eq!(
        keys(&report, "DOEFF166"),
        vec![
            "known.txt::DOEFF166::app/core/x.hy::DOEFF110::removed",
            "reg/BREACHES/k1.txt::DOEFF166::app/core/x.hy::bare-needs-reason::gone",
            "reg/BREACHES/k2.txt::DOEFF166::app/core/x.hy::DOEFF119::Old",
        ]
    );
    assert!(keys(&report, "DOEFF119").is_empty(), "hits of a rule not in enable are not reported: {:?}", keys(&report, "DOEFF119"));
    let gone = violation(&report, "reg/BREACHES/k1.txt::DOEFF166::app/core/x.hy::bare-needs-reason::gone");
    assert_eq!(gone["severity"], "error");
    assert!(gone["message"].as_str().unwrap().contains("DOEFF111"), "{}", gone["message"]);
    assert_eq!(code, 1, "a row that does not hit is an error — exit code 1");
    // A key that still hits drops to warning as before.
    assert_eq!(violation(&report, "app/core/x.hy::bare-needs-reason::bare")["severity"], "warning");

    // Counterexample: removing the old row makes DOEFF166 not appear.
    let clean = stale_registry_repo(&["app/core/x.hy::bare-needs-reason::bare"], "app/core/x.hy::DOEFF110::helper\n", enable);
    let (_, report) = editor(clean.path());
    assert!(keys(&report, "DOEFF166").is_empty(), "{:?}", keys(&report, "DOEFF166"));

    // A run with only named files, and a run that does not enable DOEFF166, do not judge.
    let (_, stdout, _) = run(dir.path(), &["--output-format", "editor-json", "--no-log", "app/core/x.hy"], None);
    let named: Value = serde_json::from_str(&stdout).unwrap();
    assert!(keys(&named, "DOEFF166").is_empty(), "{:?}", keys(&named, "DOEFF166"));
    let off = stale_registry_repo(&["app/core/x.hy::bare-needs-reason::gone"], "", "\"DOEFF110\", \"DOEFF111\"");
    let (_, report) = editor(off.path());
    assert!(keys(&report, "DOEFF166").is_empty());
}

#[test]
fn a_single_file_run_names_the_rules_it_judged_and_leaves_out_rules_judged_only_on_the_whole_repo() {
    // A single-file run (--stdin --path) does not judge DOEFF166 — it is not listed in judged_rules, and the editor leaves that violation as the result of the whole
    // run. A whole run lists it. In both kinds of runs, the rules of the violations emitted are all in judged_rules.
    let dir = stale_registry_repo(&["app/core/x.hy::bare-needs-reason::gone"], "", "\"DOEFF110\", \"DOEFF111\", \"DOEFF166\"");
    let (_, whole) = editor(dir.path());
    assert!(!keys(&whole, "DOEFF166").is_empty(), "a whole run emits rows that do not hit: {}", whole);
    let whole_judged = judged_rules(&whole);
    for rule in ["DOEFF110", "DOEFF111", "DOEFF166"] {
        assert!(whole_judged.iter().any(|r| r == rule), "a whole run judges {}: {:?}", rule, whole_judged);
    }

    let path = dir.path().join("app/core/x.hy");
    let text = std::fs::read_to_string(&path).unwrap();
    let (_, stdout, stderr) = run(dir.path(), &["--output-format", "editor-json", "--no-log", "--stdin", "--path", path.to_str().unwrap()], Some(&text));
    let single: Value = serde_json::from_str(&stdout).unwrap_or_else(|e| panic!("not JSON ({}): {}\n{}", e, stdout, stderr));
    let single_judged = judged_rules(&single);
    assert!(!single_judged.iter().any(|r| r == "DOEFF166"), "a single-file run does not judge 166: {:?}", single_judged);
    assert!(single_judged.iter().any(|r| r == "DOEFF110") && single_judged.iter().any(|r| r == "DOEFF111"), "{:?}", single_judged);
    assert!(!keys(&single, "DOEFF110").is_empty(), "a single-file run also judges and emits 110: {}", single);
    // rules[] stays the list of enabled rules (166 is also listed as wired) — whether it was judged is claimed by judged_rules.
    assert!(single["rules"].as_array().unwrap().iter().any(|r| r["rule"] == "DOEFF166" && r["wired"] == true), "{}", single["rules"]);
    // A whole run with named paths also does not judge only 166.
    let (_, stdout, _) = run(dir.path(), &["--output-format", "editor-json", "--no-log", "app/core/x.hy"], None);
    let named: Value = serde_json::from_str(&stdout).unwrap();
    assert!(!judged_rules(&named).iter().any(|r| r == "DOEFF166"), "{:?}", judged_rules(&named));
    for report in [&whole, &single, &named] {
        let judged = judged_rules(report);
        for v in report["violations"].as_array().unwrap() {
            assert!(judged.iter().any(|r| r == v["rule"].as_str().unwrap()), "the violation's rule {} is not in judged_rules: {:?}", v["rule"], judged);
        }
    }
}

/// Run the whole repo with editor-json, passing rules to `--enable`.
fn editor_enabling(root: &Path, rules: &str) -> (i32, Value) {
    let (code, stdout, stderr) = run(root, &["--output-format", "editor-json", "--no-log", "--enable", rules], None);
    let value: Value = serde_json::from_str(&stdout).unwrap_or_else(|e| panic!("not JSON ({}): {}\n{}", e, stdout, stderr));
    (code, value)
}

#[test]
fn registry_rows_are_judged_by_the_rules_they_name_even_when_only_166_is_enabled() {
    // Even with only `--enable DOEFF166`, the rules named by the registry rows (DOEFF110 and DOEFF111 of the law bare-needs-reason) are judged in the same run, and
    // rows that do not hit become errors. Before the fix the named rules did not run, and 166 silently gave 0 hits (the miss of #1992).
    let dir = stale_registry_repo(
        &["app/core/x.hy::bare-needs-reason::bare", "app/core/x.hy::bare-needs-reason::gone"],
        "app/core/x.hy::DOEFF110::helper\napp/core/x.hy::DOEFF110::removed\nlayer/imports.hy::some-other-checker::x\n",
        "\"DOEFF110\", \"DOEFF111\", \"DOEFF166\"",
    );
    let (code, report) = editor_enabling(dir.path(), "DOEFF166");
    assert_eq!(
        keys(&report, "DOEFF166"),
        vec![
            "known.txt::DOEFF166::app/core/x.hy::DOEFF110::removed",
            "reg/BREACHES/k1.txt::DOEFF166::app/core/x.hy::bare-needs-reason::gone",
        ]
    );
    assert_eq!(code, 1, "a row that does not hit is an error — exit code 1");
    // The named rules are used only for 166's judgment — hits of rules not in enable (including rows that still hit) are not reported.
    assert!(keys(&report, "DOEFF110").is_empty(), "{:?}", keys(&report, "DOEFF110"));
    assert!(keys(&report, "DOEFF111").is_empty(), "{:?}", keys(&report, "DOEFF111"));

    // Hits of rules in enable do not change even when 166 is added (hits of 111 added by being named are not mixed in either).
    let (_, alone) = editor_enabling(dir.path(), "DOEFF110");
    let (_, with_166) = editor_enabling(dir.path(), "DOEFF110,DOEFF166");
    assert!(!keys(&alone, "DOEFF110").is_empty(), "{:?}", keys(&alone, "DOEFF110"));
    assert_eq!(keys(&with_166, "DOEFF110"), keys(&alone, "DOEFF110"));
    assert!(keys(&with_166, "DOEFF111").is_empty(), "{:?}", keys(&with_166, "DOEFF111"));
    assert_eq!(keys(&with_166, "DOEFF166"), keys(&report, "DOEFF166"));
}

/// The config of a temporary repo with DOEFF110 as critical (the registry is empty — comparison with the baseline does not depend on the registry).
const CRITICAL_110: &str = "[tool.doeff-linter.rules.DOEFF110]\nlevel = \"critical\"\n";

/// Run editor-json compared with the baseline file, and return (exit code, list of new critical identifiers).
fn against_baseline(root: &Path, baseline: &Path) -> (i32, Vec<String>) {
    let (code, stdout, stderr) =
        run(root, &["--output-format", "editor-json", "--no-log", "--baseline-report", baseline.to_str().unwrap()], None);
    let report: Value = serde_json::from_str(&stdout).unwrap_or_else(|e| panic!("not JSON ({}): {}\n{}", e, stdout, stderr));
    let fresh = report["new_critical"].as_array().unwrap_or_else(|| panic!("new_critical is missing: {}", report));
    (code, fresh.iter().map(|v| v.as_str().unwrap().to_string()).collect())
}

#[test]
fn baseline_a_new_critical_is_named_and_changes_the_exit_code() {
    // Increased: a critical identifier not in the baseline appears in new_critical, and the exit code becomes 4 (new critical present).
    let dir = definition_repo(&[("app/a.hy", "(defn old [x] x)\n")], CRITICAL_110);
    let baseline = baseline_file(dir.path());
    std::fs::write(dir.path().join("app/a.hy"), "(defn old [x] x)\n(defn new-one [x] x)\n").unwrap();
    let (code, fresh) = against_baseline(dir.path(), &baseline);
    assert_eq!(fresh, vec!["app/a.hy::DOEFF110::new_one".to_string()]);
    assert_eq!(code, 4);
}

#[test]
fn baseline_fixing_three_and_adding_one_is_still_a_new_critical() {
    // Compare by the set of identifiers, not the count: a commit that fixes 3 and adds 1 is red even if the count decreased.
    let dir = definition_repo(&[("app/a.hy", "(defn a1 [x] x)\n(defn a2 [x] x)\n(defn a3 [x] x)\n")], CRITICAL_110);
    let baseline = baseline_file(dir.path());
    std::fs::write(dir.path().join("app/a.hy"), "(defn b1 [x] x)\n").unwrap();
    let (code, fresh) = against_baseline(dir.path(), &baseline);
    assert_eq!(fresh, vec!["app/a.hy::DOEFF110::b1".to_string()]);
    assert_eq!(code, 4);
}

#[test]
fn baseline_fewer_or_same_criticals_are_not_new() {
    // Decreased or same: new_critical is empty, and the exit code is the same as when there is no baseline comparison (here 1 because there is an error violation).
    let dir = definition_repo(&[("app/a.hy", "(defn old [x] x)\n(defn gone [x] x)\n")], CRITICAL_110);
    let baseline = baseline_file(dir.path());
    let (code, fresh) = against_baseline(dir.path(), &baseline);
    assert!(fresh.is_empty(), "{:?}", fresh);
    assert_eq!(code, 1);
    std::fs::write(dir.path().join("app/a.hy"), "(defn old [x] x)\n").unwrap();
    let (code, fresh) = against_baseline(dir.path(), &baseline);
    assert!(fresh.is_empty(), "{:?}", fresh);
    assert_eq!(code, 1);
}

#[test]
fn baseline_a_moved_file_keeps_its_criticals() {
    // File move: if rule and name are the same, only the path differs, and the same identifier in the baseline has vanished, it is regarded as the same breach (one to one).
    let dir = definition_repo(&[("app/a.hy", "(defn old [x] x)\n")], CRITICAL_110);
    let baseline = baseline_file(dir.path());
    std::fs::remove_file(dir.path().join("app/a.hy")).unwrap();
    std::fs::write(dir.path().join("app/b.hy"), "(defn old [x] x)\n").unwrap();
    let (_, fresh) = against_baseline(dir.path(), &baseline);
    assert!(fresh.is_empty(), "{:?}", fresh);
    // If the baseline identifier remains and the same name is added at a different path, it is a new breach, not a move.
    std::fs::write(dir.path().join("app/a.hy"), "(defn old [x] x)\n").unwrap();
    let (code, fresh) = against_baseline(dir.path(), &baseline);
    assert_eq!(fresh, vec!["app/b.hy::DOEFF110::old".to_string()]);
    assert_eq!(code, 4);
}

#[test]
fn baseline_only_criticals_are_compared_and_a_bad_file_is_an_argument_error() {
    // A new breach of a non-critical rule does not enter new_critical. An unreadable baseline file is an argument error (2).
    let dir = definition_repo(&[("app/a.hy", "(defn old [x] x)\n")], "");
    let baseline = baseline_file(dir.path());
    std::fs::write(dir.path().join("app/a.hy"), "(defn old [x] x)\n(defn new-one [x] x)\n").unwrap();
    let (code, fresh) = against_baseline(dir.path(), &baseline);
    assert!(fresh.is_empty(), "{:?}", fresh);
    assert_eq!(code, 1);
    std::fs::write(&baseline, "not json").unwrap();
    let (code, _, stderr) =
        run(dir.path(), &["--output-format", "editor-json", "--no-log", "--baseline-report", baseline.to_str().unwrap()], None);
    assert_eq!(code, 2, "{}", stderr);
}
