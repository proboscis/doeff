//! `doeff-design-gate cohesion --base … --include-meso` over a small crate in a temporary git repo:
//!   * without the flag the JSON is the flagged JSON less its `meso-*` findings, and no `meso-*` word is written;
//!   * cutting `Doc` over `xml.rs` and a new `xml/scan.rs` (`use super::*;` and twelve `pub(super)` methods) gives `meso-split-impl` on both files and
//!     `meso-use-super-glob` and `meso-depth-degraded` on `scan.rs`, read from the work tree and from a commit (`--head`);
//!   * a change to a crate that already has that debt and does not deepen it gives no `meso-*` finding, and a test file's `use super::*;` is not one;
//!   * a table of `pub const`s of one type gaining a row is not `meso-depth-degraded`, while a module of thin `pub fn`s gaining one still is;
//!   * a shallow module that lost lines is not `meso-depth-degraded`, whatever another file gained, while one whose lines went to another file (of its crate
//!     or of another, under other names too) is;
//!   * a changed module holding a char literal outside ASCII is measured, not a panic.

use std::path::Path;
use std::process::Command;

use serde_json::Value;

const LIB: &str = "//! The crate.\npub mod xml;\n";

const WHOLE_XML: &str = r#"//! Reads the elements of an XML text.
pub struct Doc<'a> {
    text: &'a str,
    at: usize,
}

impl<'a> Doc<'a> {
    pub fn new(text: &'a str) -> Doc<'a> {
        Doc { text, at: 0 }
    }

    pub fn elements(&mut self) -> Vec<String> {
        let mut out = Vec::new();
        while let Some(name) = self.next_element() {
            out.push(name);
        }
        out
    }

    fn next_element(&mut self) -> Option<String> {
        self.skip_until('<');
        self.bump()?;
        Some(self.read_name())
    }
METHODS}
"#;

const SPLIT_XML: &str = r#"//! Reads the elements of an XML text.
mod scan;

pub struct Doc<'a> {
    text: &'a str,
    at: usize,
}

impl<'a> Doc<'a> {
    pub fn new(text: &'a str) -> Doc<'a> {
        Doc { text, at: 0 }
    }

    pub fn elements(&mut self) -> Vec<String> {
        let mut out = Vec::new();
        while let Some(name) = self.next_element() {
            out.push(name);
        }
        out
    }
}
"#;

const SPLIT_SCAN: &str = r#"//! The scanning half of Doc.
use super::*;

impl<'a> Doc<'a> {
    pub(super) fn next_element(&mut self) -> Option<String> {
        self.skip_until('<');
        self.bump()?;
        Some(self.read_name())
    }
METHODS}
"#;

/// Twelve one-line cursor methods (`pub(super)` in the split file, private in the whole one).
fn methods(vis: &str) -> String {
    let names = ["peek", "bump", "skip_space", "skip_until", "read_name", "at_end", "rest", "mark", "back", "line", "column", "offset"];
    names.iter().map(|n| format!("\n    {}fn {}(&mut self) -> Option<char> {{\n        self.text[self.at..].chars().next()\n    }}\n", vis, n)).collect()
}

fn git(dir: &Path, args: &[&str]) {
    let output = Command::new("git").args(args).current_dir(dir).output().unwrap();
    assert!(output.status.success(), "git {:?}: {}", args, String::from_utf8_lossy(&output.stderr));
}

fn write(root: &Path, files: &[(&str, &str)]) {
    for (rel, text) in files {
        let path = root.join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
}

fn repo_with(files: &[(&str, &str)]) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    git(root, &["init", "-q", "-b", "main"]);
    git(root, &["config", "user.email", "t@example.com"]);
    git(root, &["config", "user.name", "t"]);
    write(root, files);
    git(root, &["add", "-A"]);
    git(root, &["commit", "-q", "-m", "base"]);
    dir
}

fn measure(root: &Path, args: &[&str]) -> Value {
    let output = Command::new(env!("CARGO_BIN_EXE_doeff-design-gate")).arg("cohesion").args(args).current_dir(root).output().unwrap();
    assert_eq!(output.status.code(), Some(0), "stderr: {}", String::from_utf8_lossy(&output.stderr));
    serde_json::from_slice(&output.stdout).unwrap()
}

/// The `(path, kind, entity)` of every `meso-*` finding.
fn meso_findings(outcome: &Value) -> Vec<(String, String, String)> {
    let mut out = Vec::new();
    for entry in outcome["modules"].as_array().unwrap() {
        for f in entry["new_findings"].as_array().unwrap().iter().filter(|f| f["kind"].as_str().unwrap().starts_with("meso-")) {
            out.push((entry["path"].as_str().unwrap().to_string(), f["kind"].as_str().unwrap().to_string(), f["entity"].as_str().unwrap().to_string()));
        }
    }
    out.sort();
    out
}

fn without_meso(mut outcome: Value) -> Value {
    for entry in outcome["modules"].as_array_mut().unwrap() {
        entry["new_findings"].as_array_mut().unwrap().retain(|f| !f["kind"].as_str().unwrap().starts_with("meso-"));
    }
    outcome
}

fn split_crate() -> Vec<(&'static str, String)> {
    vec![("pkg/src/xml.rs", SPLIT_XML.to_string()), ("pkg/src/xml/scan.rs", SPLIT_SCAN.replace("METHODS", &methods("pub(super) ")))]
}

const PATHS: &[&str] = &["--paths", "pkg/src/xml.rs", "pkg/src/xml/scan.rs"];

fn expected_cut() -> Vec<(String, String, String)> {
    let at = |path: &str, kind: &str, entity: &str| (path.to_string(), kind.to_string(), entity.to_string());
    vec![
        at("pkg/src/xml.rs", "meso-split-impl", "type:Doc"),
        at("pkg/src/xml/scan.rs", "meso-depth-degraded", "module:pkg/src/xml/scan.rs"),
        at("pkg/src/xml/scan.rs", "meso-split-impl", "type:Doc"),
        at("pkg/src/xml/scan.rs", "meso-use-super-glob", "module:pkg/src/xml/scan.rs"),
    ]
}

#[test]
fn a_type_cut_over_a_parent_and_a_new_shallow_child_gives_the_three_meso_findings_only_with_the_flag() {
    let whole = WHOLE_XML.replace("METHODS", &methods(""));
    let dir = repo_with(&[("pkg/src/lib.rs", LIB), ("pkg/src/xml.rs", &whole)]);
    let root = dir.path();
    let cut = split_crate();
    write(root, &cut.iter().map(|(rel, text)| (*rel, text.as_str())).collect::<Vec<_>>());

    let mut flagged = vec!["--base", "main", "--include-meso"];
    flagged.extend(PATHS);
    let with = measure(root, &flagged);
    assert_eq!(meso_findings(&with), expected_cut(), "{}", with);
    let depth = with["modules"][1]["new_findings"].as_array().unwrap().iter().find(|f| f["kind"] == "meso-depth-degraded").unwrap();
    assert!(depth["detail"].as_str().unwrap().starts_with("effective_depth new → "), "{}", depth);

    let mut plain = vec!["--base", "main"];
    plain.extend(PATHS);
    let without = measure(root, &plain);
    assert!(meso_findings(&without).is_empty(), "{}", without);
    assert_eq!(without, without_meso(with), "the flag only adds meso-* findings");

    // The same change read from a commit.
    git(root, &["add", "-A"]);
    git(root, &["commit", "-q", "-m", "cut"]);
    let mut at_head = vec!["--base", "main~1", "--head", "main", "--include-meso"];
    at_head.extend(PATHS);
    assert_eq!(meso_findings(&measure(root, &at_head)), expected_cut());
}

#[test]
fn a_change_that_keeps_the_debt_of_the_base_gives_no_meso_finding() {
    let cut = split_crate();
    let mut files: Vec<(&str, &str)> = cut.iter().map(|(rel, text)| (*rel, text.as_str())).collect();
    files.push(("pkg/src/lib.rs", LIB));
    let dir = repo_with(&files);
    let root = dir.path();
    // One more line of code behind the same surface (deeper, not shallower), and a test file taking its parent's names.
    let scan = cut[1].1.replace("        self.skip_until('<');\n", "        self.skip_space();\n        self.skip_until('<');\n");
    assert_ne!(scan, cut[1].1);
    let tests = "use super::*;\n\n#[test]\nfn reads() {\n    assert!(Doc::new(\"<a>\").elements().is_empty());\n}\n";
    write(root, &[("pkg/src/xml/scan.rs", &scan), ("pkg/src/xml/tests.rs", tests)]);

    let outcome = measure(root, &["--base", "main", "--include-meso", "--paths", "pkg/src/xml/scan.rs", "pkg/src/xml/tests.rs"]);
    assert!(meso_findings(&outcome).is_empty(), "{}", outcome);
    assert_eq!(outcome["modules"].as_array().unwrap().len(), 2);
}

#[test]
fn the_flag_is_refused_without_a_base() {
    let dir = repo_with(&[("pkg/src/lib.rs", LIB)]);
    let output = Command::new(env!("CARGO_BIN_EXE_doeff-design-gate"))
        .args(["cohesion", "--include-meso", "--files", "pkg/src/lib.rs"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&output.stderr).contains("--include-meso needs --base"));
}

/// A module of `n` rows, each `row(i)`, under a module doc.
fn rows(doc: &str, n: usize, row: impl Fn(usize) -> String) -> String {
    format!("//! {}\n{}", doc, (0..n).map(row).collect::<String>())
}

/// The `meso-depth-degraded` findings of a change growing `pkg/src/table.rs` from `was` to `now`.
fn depth_findings_of_growing(was: &str, now: &str) -> Vec<(String, String, String)> {
    let lib = "//! The crate.\npub mod api;\npub mod table;\n";
    let api = "//! The API shape.\npub struct JobApi {\n    pub name: &'static str,\n    pub path: &'static str,\n}\n";
    let dir = repo_with(&[("pkg/src/lib.rs", lib), ("pkg/src/api.rs", api), ("pkg/src/table.rs", was)]);
    let root = dir.path();
    write(root, &[("pkg/src/table.rs", now)]);
    let outcome = measure(root, &["--base", "main", "--include-meso", "--paths", "pkg/src/table.rs"]);
    meso_findings(&outcome).into_iter().filter(|(_, kind, _)| kind == "meso-depth-degraded").collect()
}

#[test]
fn a_table_of_consts_of_one_type_gaining_a_row_of_the_same_shape_is_not_a_shallower_boundary() {
    let table = |n: usize| {
        let row = |i: usize| format!("/// The API {i}.\npub const API_{i}: JobApi = JobApi {{ name: \"api{i}\", path: \"/api/{i}\" }};\n");
        rows("The APIs of the service.\nuse crate::api::JobApi;", n, row)
    };
    assert_eq!(depth_findings_of_growing(&table(10), &table(11)), vec![]);
}

#[test]
fn a_module_of_thin_pub_fns_gaining_one_more_is_still_a_shallower_boundary() {
    let row = |i: usize| format!("pub fn path_{i}() -> String {{\n    format!(\"{{ROOT}}/{i}\")\n}}\n");
    let module = |n: usize| rows("The paths of the service.\nconst ROOT: &str = \"/api\";", n, row);
    let at = |kind: &str, entity: &str| ("pkg/src/table.rs".to_string(), kind.to_string(), entity.to_string());
    assert_eq!(depth_findings_of_growing(&module(10), &module(11)), vec![at("meso-depth-degraded", "module:pkg/src/table.rs")]);
}

/// A shallow module of `count` `pub fn`s, each with `body_lines` lines of bindings before returning `x`.
fn shallow_service(count: usize, body_lines: usize) -> String {
    let body: String = (0..body_lines).map(|_| "    let x = x + 1;\n").collect();
    let row = |i: usize| format!("pub fn op_{i}(x: i32) -> i32 {{\n{body}    x\n}}\n");
    rows("The operations of the service.", count, row)
}

fn depth_findings_of_change(base: &[(&str, &str)], after: &[(&str, &str)], paths: &[&str]) -> Vec<(String, String, String)> {
    let dir = repo_with(base);
    let root = dir.path();
    write(root, after);
    let mut args = vec!["--base", "main", "--include-meso", "--paths"];
    args.extend(paths);
    let outcome = measure(root, &args);
    meso_findings(&outcome).into_iter().filter(|(_, kind, _)| kind == "meso-depth-degraded").collect()
}

#[test]
fn a_shallow_module_that_only_deletes_lines_without_growing_another_file_is_not_a_shallower_boundary() {
    let lib = "//! The crate.\npub mod other;\npub mod service;\n";
    let other_was = "//! Helper.\npub fn dead() -> i32 {\n    let a = 1;\n    let b = 2;\n    a + b\n}\n";
    let other_now = "//! Helper.\npub fn dead() -> i32 {\n    0\n}\n";
    let test_added = "//! Test helper.\n#[test]\nfn check() {\n    assert_eq!(1, 1);\n}\n";
    let findings = depth_findings_of_change(
        &[("pkg/src/lib.rs", lib), ("pkg/src/service.rs", &shallow_service(10, 4)), ("pkg/src/other.rs", other_was)],
        &[("pkg/src/service.rs", &shallow_service(10, 2)), ("pkg/src/other.rs", other_now), ("pkg/src/other_test.rs", test_added)],
        &["pkg/src/service.rs", "pkg/src/other.rs", "pkg/src/other_test.rs"],
    );
    assert_eq!(findings, vec![]);
}

#[test]
fn a_changed_module_with_a_char_literal_outside_ascii_is_measured() {
    let service = |count: usize| format!("{}pub fn is_colon(c: char) -> bool {{\n    c == ':' || c == '：'\n}}\n", shallow_service(count, 4));
    let findings = depth_findings_of_change(
        &[("pkg/src/lib.rs", "//! The crate.\npub mod service;\n"), ("pkg/src/service.rs", &service(11))],
        &[("pkg/src/service.rs", &service(10))],
        &["pkg/src/service.rs"],
    );
    assert_eq!(findings, vec![]);
}

#[test]
fn a_changed_module_with_escaped_char_literals_and_lifetimes_is_measured() {
    // The multi byte literals reach the measured source as chars; the last four stay escapes in it.
    let marks = "pub fn mark<'a>(c: char, s: &'a str) -> &'a str {\n    \
        if matches!(c, '\u{2014}' | '\u{30fc}' | '\u{ff1a}' | '\\'' | '\\\\' | '\\n' | '\\u{2014}') { s } else { \"\" }\n}\n";
    let service = |count: usize| format!("{}{marks}", shallow_service(count, 4));
    let findings = depth_findings_of_change(
        &[("pkg/src/lib.rs", "//! The crate.\npub mod service;\n"), ("pkg/src/service.rs", &service(11))],
        &[("pkg/src/service.rs", &service(10))],
        &["pkg/src/service.rs"],
    );
    assert_eq!(findings, vec![]);
}

/// A shallow module of ten `pub fn`s, each with the lines `body` before returning `x`.
fn service_of(body: &str) -> String {
    rows("The operations of the service.", 10, |i| format!("pub fn op_{i}(x: i32) -> i32 {{\n{body}    x\n}}\n"))
}

/// The depth findings of a change of `pkg/src/service.rs` from `was` to `now` that also gives the file `to` the text `gained`, from `held` (None = a new file).
fn depth_findings_beside((was, now): (&str, &str), to: &str, (held, gained): (Option<&str>, &str)) -> Vec<(String, String, String)> {
    let mut base = vec![("pkg/src/lib.rs", "//! The crate.\npub mod service;\n"), ("pkg/src/service.rs", was)];
    base.extend(held.map(|text| (to, text)));
    depth_findings_of_change(&base, &[("pkg/src/service.rs", now), (to, gained)], &["pkg/src/service.rs", to])
}

/// The one finding of a `pkg/src/service.rs` made shallower.
fn service_is_shallower() -> Vec<(String, String, String)> {
    vec![("pkg/src/service.rs".to_string(), "meso-depth-degraded".to_string(), "module:pkg/src/service.rs".to_string())]
}

const HELPER: &str = "//! Helper.\npub fn run() -> i32 {\n    1\n}\n";
/// The lines the moves below take out of the service.
const STEPS: &str = "    let x = x.checked_mul(3).unwrap_or(i32::MAX);\n    let x = x.rotate_left(2);\n";
const HELPER_WITH_STEPS: &str = "//! Helper.\npub fn run(x: i32) -> i32 {\n    let x = x.checked_mul(3).unwrap_or(i32::MAX);\n    let x = x.rotate_left(2);\n    x\n}\n";

#[test]
fn moving_lines_to_another_file_in_the_same_crate_keeps_meso_depth_degraded() {
    let found = depth_findings_beside((&service_of(STEPS), &service_of("")), "pkg/src/helper.rs", (Some(HELPER), HELPER_WITH_STEPS));
    assert_eq!(found, service_is_shallower());
}

#[test]
fn moving_lines_to_a_new_file_in_the_same_crate_keeps_meso_depth_degraded() {
    let found = depth_findings_beside((&service_of(STEPS), &service_of("")), "pkg/src/moved.rs", (None, HELPER_WITH_STEPS));
    assert_eq!(found, service_is_shallower());
}

#[test]
fn moving_lines_to_a_file_in_another_crate_keeps_meso_depth_degraded() {
    let found = depth_findings_beside((&service_of(STEPS), &service_of("")), "other/src/lib.rs", (Some(HELPER), HELPER_WITH_STEPS));
    assert_eq!(found, service_is_shallower());
}

#[test]
fn moving_lines_under_other_names_and_indentation_keeps_meso_depth_degraded() {
    let renamed = "//! Helper.\npub fn run(count: i32) -> i32 {\n    if count > 0 {\n        let total = count.checked_mul(3).unwrap_or(i32::MAX);\n        return total;\n    }\n    0\n}\n";
    let found = depth_findings_beside((&service_of(STEPS), &service_of("")), "pkg/src/helper.rs", (Some(HELPER), renamed));
    assert_eq!(found, service_is_shallower());
}

#[test]
fn unrelated_lines_added_to_another_file_do_not_make_a_module_that_lost_lines_shallower() {
    let (was, now) = (shallow_service(10, 4), shallow_service(10, 2));
    let adding = "//! Helper.\npub fn run() -> i32 {\n    let a = 1;\n    a + 1\n}\n";
    for (to, held, gained) in [("pkg/src/helper.rs", Some(HELPER), adding), ("pkg/src/moved.rs", None, HELPER), ("other/src/lib.rs", Some(HELPER), adding)] {
        assert_eq!(depth_findings_beside((&was, &now), to, (held, gained)), vec![], "{to}");
    }
}

/// The budget type the rewrites below take, in a file the same change grows.
const BUDGET: &str = "//! Budget.\npub struct Spending {\n    left: usize,\n}\n\nimpl Spending {\n    pub fn take(&mut self, rows: usize) -> bool {\n        self.left = self.left.saturating_sub(rows);\n        self.left > 0\n    }\n}\n";

/// A shallow module of nine `pub fn`s and the item `last`.
fn store_with(last: &str) -> String {
    rows("The rows of the store.", 9, |i| format!("pub fn count_{i}(txn: &Txn) -> usize {{\n    txn.rows(TABLE_{i}).count()\n}}\n")) + last
}

#[test]
fn a_function_rewritten_in_place_with_fewer_parameters_is_not_a_shallower_boundary() {
    let page = "pub fn below_page(txn: &Txn, after: Option<&Key>, limit: usize) -> Page {\n    let from = txn.seek(BELOW, after);\n    let rows = from.take(limit).collect::<Vec<_>>();\n    let next = rows.last().cloned();\n    Page { rows, next }\n}\n";
    let whole = "pub fn below(txn: &Txn, spending: &mut Spending) -> Vec<Row> {\n    let from = txn.seek(BELOW, None);\n    from.take_while(|_| spending.take(1)).collect()\n}\n";
    assert_eq!(depth_findings_beside((&store_with(page), &store_with(whole)), "pkg/src/budget.rs", (None, BUDGET)), vec![]);
}

#[test]
fn a_parameter_replaced_in_place_is_not_a_shallower_boundary() {
    let was = "pub fn late(\n    txn: &Txn,\n    rows: usize,\n    spending: Spending,\n) -> Vec<Row> {\n    txn.late_rows(rows, spending)\n}\n";
    let now = "pub fn late(\n    txn: &Txn,\n    spending: &mut Spending,\n) -> Vec<Row> {\n    txn.late_rows(spending)\n}\n";
    assert_eq!(depth_findings_beside((&store_with(was), &store_with(now)), "pkg/src/budget.rs", (None, BUDGET)), vec![]);
}

#[test]
fn a_field_dropped_in_place_is_not_a_shallower_boundary() {
    let was = "pub struct LateRequest {\n    pub after: Vec<u8>,\n    pub limit: u64,\n}\n";
    let now = "pub struct LateRequest {\n    pub after: Vec<u8>,\n}\n";
    assert_eq!(depth_findings_beside((&store_with(was), &store_with(now)), "wire/src/last_used.rs", (None, BUDGET)), vec![]);
}

#[test]
fn growing_exposed_items_without_growing_other_files_keeps_meso_depth_degraded() {
    let lib = "//! The crate.\npub mod service;\n";
    let was = shallow_service(10, 4);
    let now = format!("{was}pub fn op_extra() -> i32 {{\n    0\n}}\n");
    let findings = depth_findings_of_change(
        &[("pkg/src/lib.rs", lib), ("pkg/src/service.rs", &was)],
        &[("pkg/src/service.rs", &now)],
        &["pkg/src/service.rs"],
    );
    assert_eq!(findings, vec![("pkg/src/service.rs".to_string(), "meso-depth-degraded".to_string(), "module:pkg/src/service.rs".to_string())]);
}

#[test]
fn a_shallow_module_losing_lines_while_a_module_under_it_grows_is_not_a_shallower_boundary() {
    let lib = "//! The crate.\npub mod service;\n";
    let child_was = "//! Behind the service.\nfn step() -> i32 {\n    1\n}\n";
    let child_now = "//! Behind the service.\nfn step() -> i32 {\n    let a = 1;\n    a + 1\n}\n";
    let findings = depth_findings_of_change(
        &[("pkg/src/lib.rs", lib), ("pkg/src/service.rs", &shallow_service(10, 4)), ("pkg/src/service/step.rs", child_was)],
        &[("pkg/src/service.rs", &shallow_service(10, 2)), ("pkg/src/service/step.rs", child_now)],
        &["pkg/src/service.rs", "pkg/src/service/step.rs"],
    );
    assert_eq!(findings, vec![]);
}
