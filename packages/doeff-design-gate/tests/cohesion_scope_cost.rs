//! The cost of `cohesion --include-evidence` when the package of a module the change removed names from is a common word of the tree: the scope reads the
//! tree after the change with one `git grep`, and each of the three runs a review makes of a change (the gate's facts, the cohesion from the base to the
//! change, and back) ends within the caller's limit of 60 seconds, with the same facts as the same tree without the lines that only name the package.
//!
//! A needle that names the package is held by many lines; with each needle a pattern of its own, `git grep` looked for every needle again after each such
//! line, so the run grew with the needles times the lines of the package word (a land of 86 files went past a minute).

use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::Value;

/// The caller's limit on one run (the review's `GATE-TIMEOUT-SECONDS`).
const LIMIT: Duration = Duration::from_secs(60);

fn git(dir: &Path, args: &[&str]) -> String {
    let output = Command::new("git").args(args).current_dir(dir).output().unwrap();
    assert!(output.status.success(), "git {:?}: {}", args, String::from_utf8_lossy(&output.stderr));
    String::from_utf8(output.stdout).unwrap().trim().to_string()
}

fn write(root: &Path, rel: &str, text: impl AsRef<[u8]>) {
    let path = root.join(rel);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

/// The module the change removes names from: many definitions, a few with names that are regular-expression signs.
fn tool(names: usize) -> String {
    let mut text = String::from("(val MODULE-TAGS {:context \"x\" :role \"type\"})\n\n(defn keep-me [] 0)\n(defn ready? [] 1)\n(defn add+ [] 2)\n(defn all* [] 3)\n");
    text.extend((0..names).map(|i| format!("(defn step-{i} [] {i})\n")));
    text
}

/// The lines that name the removed names with the module (mentions), and a Hy file that still imports one (a leftover).
const MENTIONS: &str = "scripts.tool.step_3 is gone\nsee scripts/tool for ready? and add+ and all*\ntool.ready? moved\ntool.readyX is another name\n";
const USER: &str = "(import scripts.tool [step-1 keep-me])\n(defn use-it [] (step-1))\n";

/// A repo whose base has the module and whose head removes all of its names but one; with `common` lines that name only the package word.
fn repo(root: &Path, common: usize) -> (String, String) {
    repo_of(root, 40, common, &[] as &[(&str, &str)])
}

/// The repo of `repo` with a module of `names` step names and the extra files `more` (path, text) in the base.
fn repo_of<T: AsRef<[u8]>>(root: &Path, names: usize, common: usize, more: &[(&str, T)]) -> (String, String) {
    git(root, &["init", "-q", "-b", "main"]);
    git(root, &["config", "user.email", "t@example.com"]);
    git(root, &["config", "user.name", "t"]);
    write(root, "scripts/tool.hy", &tool(names));
    for (rel, text) in more {
        write(root, rel, text);
    }
    write(root, "scripts/user.hy", USER);
    write(root, "notes/mentions.txt", MENTIONS);
    if common > 0 {
        let lines: String = (0..common).map(|i| format!("run {i}: scripts/build then scripts/check again\n")).collect();
        write(root, "notes/common.log", &lines);
        write(root, "notes/common-2.log", &lines);
    }
    git(root, &["add", "-A"]);
    git(root, &["commit", "-q", "-m", "base"]);
    let base = git(root, &["rev-parse", "HEAD"]);
    write(root, "scripts/tool.hy", "(val MODULE-TAGS {:context \"x\" :role \"type\"})\n\n(defn keep-me [] 0)\n");
    git(root, &["add", "-A"]);
    git(root, &["commit", "-q", "-m", "change"]);
    (base, git(root, &["rev-parse", "HEAD"]))
}

/// One run of the gate binary, killed at the limit: its stdout as JSON, or Err with how long it ran when it did not end within the limit.
fn run(root: &Path, args: &[&str]) -> Result<Value, Duration> {
    run_within(root, args, LIMIT)
}

/// One run of the gate binary killed at `limit` (see `run`).
fn run_within(root: &Path, args: &[&str], limit: Duration) -> Result<Value, Duration> {
    let started = Instant::now();
    let mut child = Command::new(env!("CARGO_BIN_EXE_doeff-design-gate"))
        .args(args)
        .current_dir(root)
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut stdout = child.stdout.take().unwrap();
    let reader = std::thread::spawn(move || {
        let mut out = Vec::new();
        std::io::Read::read_to_end(&mut stdout, &mut out).unwrap();
        out
    });
    loop {
        if child.try_wait().unwrap().is_some() {
            break;
        }
        if started.elapsed() > limit {
            child.kill().unwrap();
            child.wait().unwrap();
            return Err(started.elapsed());
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    Ok(serde_json::from_slice(&reader.join().unwrap()).unwrap())
}

/// The three runs of a review over the change of the repo at `root` (the same words as the review's caller), each within the limit.
fn three_runs(root: &Path, base: &str, head: &str) -> [Value; 3] {
    let root_arg = root.to_str().unwrap();
    let gate = ["--base", base, "--repo", root_arg, "--head", head, "--format", "json", "--classify-trigger", "--undeclared", "--paths", "scripts/tool.hy"];
    let forward = ["cohesion", "--repo", root_arg, "--base", base, "--head", head, "--include-meso", "--include-evidence", "--paths", "scripts/tool.hy"];
    let reverse = ["cohesion", "--repo", root_arg, "--base", head, "--head", base, "--paths", "scripts/tool.hy"];
    [&gate[..], &forward[..], &reverse[..]].map(|args| run(root, args).unwrap_or_else(|ran| panic!("{:?} ran {:?}, past the limit of {:?}", args[0], ran, LIMIT)))
}

#[test]
fn the_three_runs_end_within_the_limit_when_the_package_of_a_module_that_lost_names_is_a_common_word() {
    let busy = tempfile::tempdir().unwrap();
    let (base, head) = repo(busy.path(), 60_000);
    let [gate, forward, reverse] = three_runs(busy.path(), &base, &head);
    assert!(gate["verdict"].is_string(), "{}", gate);
    assert!(reverse["modules"].is_array(), "{}", reverse);
    // The lines that name only the package word are neither mentions nor importers: the facts are those of the tree without them.
    let quiet = tempfile::tempdir().unwrap();
    let (quiet_base, quiet_head) = repo(quiet.path(), 0);
    let [_, quiet_forward, _] = three_runs(quiet.path(), &quiet_base, &quiet_head);
    let facts = |outcome: &Value| (outcome["modules"][0]["new_findings"].clone(), outcome["modules"][0]["island_shift"].clone(), outcome["scope"].clone());
    assert_eq!(facts(&forward), facts(&quiet_forward));
}

#[test]
fn a_removed_name_with_regular_expression_signs_is_looked_for_as_written() {
    let dir = tempfile::tempdir().unwrap();
    let (base, head) = repo(dir.path(), 0);
    let [_, forward, _] = three_runs(dir.path(), &base, &head);
    let scope = &forward["scope"];
    let mentions: Vec<(String, u64)> =
        scope["mentions"].as_array().unwrap().iter().map(|m| (m["path"].as_str().unwrap().to_string(), m["line"].as_u64().unwrap())).collect();
    // The importer's line is read by its bindings (a leftover below), not as a mention.
    let expected = [("notes/mentions.txt", 1), ("notes/mentions.txt", 2), ("notes/mentions.txt", 3)];
    assert_eq!(mentions, expected.map(|(path, line)| (path.to_string(), line)), "{}", scope);
    let leftovers: Vec<&str> = scope["leftovers"].as_array().unwrap().iter().map(|l| l["path"].as_str().unwrap()).collect();
    assert_eq!(leftovers, ["scripts/user.hy"], "{}", scope);
}

/// The `path:line` of each mention of the forward run's scope, and the path of each leftover.
fn mentions_and_leftovers(forward: &Value) -> (Vec<(String, u64)>, Vec<String>) {
    let scope = &forward["scope"];
    let mentions = scope["mentions"].as_array().unwrap().iter().map(|m| (m["path"].as_str().unwrap().to_string(), m["line"].as_u64().unwrap())).collect();
    let leftovers = scope["leftovers"].as_array().unwrap().iter().map(|l| l["path"].as_str().unwrap().to_string()).collect();
    (mentions, leftovers)
}

/// Pins that a change removing many names under a common package word ends within the limit with the scope of the tree.
#[test]
fn many_removed_names_with_repeated_spellings_and_a_common_package_word_end_within_the_limit_with_the_mentions_and_leftovers_of_the_tree() {
    let dir = tempfile::tempdir().unwrap();
    // 300 removed names (ready?, add+ and all* spelled the same with `_` and `-`, so their needles repeat), the package word on 120,000 lines, and
    // mentions and an importer of names far down the module.
    let many = "scripts.tool.step_299 is gone, and scripts.tool.step_7 with it\ntool.step-150 moved\nscripts.tool.keep_me stays\n";
    let importer = "(import scripts.tool [step-299])\n";
    let (base, head) = repo_of(dir.path(), 300, 60_000, &[("notes/many.txt", many), ("scripts/user2.hy", importer)]);
    let [_, forward, _] = three_runs(dir.path(), &base, &head);
    let (mentions, leftovers) = mentions_and_leftovers(&forward);
    let expected = [
        ("notes/many.txt", 1),
        ("notes/many.txt", 2),
        // a line that names the module within a few lines of a removed name is a mention too
        ("notes/many.txt", 3),
        ("notes/mentions.txt", 1),
        ("notes/mentions.txt", 2),
        ("notes/mentions.txt", 3),
    ];
    assert_eq!(mentions, expected.map(|(path, line)| (path.to_string(), line)), "{}", forward["scope"]);
    assert_eq!(leftovers, ["scripts/user.hy", "scripts/user2.hy"], "{}", forward["scope"]);
}

/// Pins that the scope is empty without a removed name while a tree that cannot be read fails the run.
#[test]
fn a_change_that_removes_no_name_has_an_empty_scope_and_a_tree_that_cannot_be_read_fails_the_run() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let (base, head) = repo(root, 0);
    let forward = |head: &str| {
        Command::new(env!("CARGO_BIN_EXE_doeff-design-gate"))
            .args(["cohesion", "--repo", root.to_str().unwrap(), "--base", &base, "--head", head, "--include-evidence", "--paths", "scripts/tool.hy"])
            .output()
            .unwrap()
    };
    // The base against itself removes no name: the run succeeds with a scope that names nothing.
    let same = forward(&base);
    assert!(same.status.success(), "{}", String::from_utf8_lossy(&same.stderr));
    let scope = serde_json::from_slice::<Value>(&same.stdout).unwrap()["scope"].clone();
    assert_eq!((&scope["mentions"], &scope["leftovers"], &scope["unresolved"]), (&Value::Array(vec![]), &Value::Array(vec![]), &Value::Array(vec![])), "{}", scope);
    // A file of the tree after the change that cannot be read (its object damaged) fails the run with git's reason, never an empty scope.
    let blob = git(root, &["rev-parse", &format!("{}:notes/mentions.txt", head)]);
    let object = root.join(".git/objects").join(&blob[..2]).join(&blob[2..]);
    let mut permissions = std::fs::metadata(&object).unwrap().permissions();
    std::os::unix::fs::PermissionsExt::set_mode(&mut permissions, 0o644);
    std::fs::set_permissions(&object, permissions).unwrap();
    std::fs::write(&object, b"not a git object").unwrap();
    let broken = forward(&head);
    assert_eq!(broken.status.code(), Some(2), "{}", String::from_utf8_lossy(&broken.stdout));
    assert!(serde_json::from_slice::<Value>(&broken.stdout).is_err(), "{}", String::from_utf8_lossy(&broken.stdout));
    assert!(String::from_utf8_lossy(&broken.stderr).contains(&blob), "{}", String::from_utf8_lossy(&broken.stderr));
}

/// The forward run's limit when the change removes hundreds of names under a package word that stands on very many lines.
const FORWARD_LIMIT: Duration = Duration::from_secs(10);

/// Pins that the forward run reads each line of the tree once, whatever the number of removed names and of Hy files that only share the package word.
#[test]
fn the_forward_run_ends_within_ten_seconds_when_hundreds_of_names_were_removed_and_many_files_share_the_package_word() {
    let dir = tempfile::tempdir().unwrap();
    // 400 removed names, the package word on 120,000 lines, and 1,500 Hy files that import other modules of the package (so they only share the word).
    let others: Vec<(String, String)> = (0..1_500).map(|i| (format!("scripts/other_{i}.hy"), format!("(import scripts.helper_{i} [helper-{i}])\n(defn use-{i} [] (helper-{i}))\n"))).collect();
    let more: Vec<(&str, &str)> = others.iter().map(|(path, text)| (path.as_str(), text.as_str())).chain([("scripts/user2.hy", "(import scripts.tool [step-399])\n")]).collect();
    let (base, head) = repo_of(dir.path(), 400, 60_000, &more);
    let root_arg = dir.path().to_str().unwrap();
    let args = ["cohesion", "--repo", root_arg, "--base", &base, "--head", &head, "--include-meso", "--include-evidence", "--paths", "scripts/tool.hy"];
    let forward = run_within(dir.path(), &args, FORWARD_LIMIT).unwrap_or_else(|ran| panic!("the forward run ran {:?}, past the limit of {:?}", ran, FORWARD_LIMIT));
    let (_, leftovers) = mentions_and_leftovers(&forward);
    assert_eq!(leftovers, ["scripts/user.hy", "scripts/user2.hy"], "{}", forward["scope"]);
}

/// One forward run (`--include-meso --include-evidence`) of the change `base`..`head` over `paths`: the outcome, and what the scope computation says it read on stderr.
fn forward_with_stats(root: &Path, base: &str, head: &str, paths: &[&str]) -> (Value, Value) {
    let root_arg = root.to_str().unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_doeff-design-gate"))
        .args(["cohesion", "--repo", root_arg, "--base", base, "--head", head, "--include-meso", "--include-evidence", "--paths"])
        .args(paths)
        .output()
        .unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    let stderr = String::from_utf8_lossy(&output.stderr).to_string();
    let line = stderr.lines().find_map(|line| line.strip_prefix("doeff-design-gate cohesion scope: ")).unwrap_or_else(|| panic!("no scope line on stderr: {}", stderr));
    (serde_json::from_slice(&output.stdout).unwrap(), serde_json::from_str(line).unwrap())
}

/// A repo whose base has the modules `scripts/tool{n}.hy` (each with names to lose) and the importers `scripts/importer_{i}.hy` of every module, and whose head removes
/// the names of every module but one.
fn repo_of_modules(root: &Path, modules: usize, importers: usize) -> (String, String, Vec<String>) {
    git(root, &["init", "-q", "-b", "main"]);
    git(root, &["config", "user.email", "t@example.com"]);
    git(root, &["config", "user.name", "t"]);
    let paths: Vec<String> = (0..modules).map(|m| format!("scripts/tool{m}.hy")).collect();
    for path in &paths {
        write(root, path, tool(30));
    }
    let imports: String = (0..modules).map(|m| format!("(import scripts.tool{m} [step-1 keep-me])\n")).collect();
    for i in 0..importers {
        write(root, &format!("scripts/importer_{i}.hy"), format!("{imports}(defn use-{i} [] (step-1))\n"));
    }
    git(root, &["add", "-A"]);
    git(root, &["commit", "-q", "-m", "base"]);
    let base = git(root, &["rev-parse", "HEAD"]);
    for path in &paths {
        write(root, path, "(val MODULE-TAGS {:context \"x\" :role \"type\"})\n\n(defn keep-me [] 0)\n");
    }
    git(root, &["add", "-A"]);
    git(root, &["commit", "-q", "-m", "change"]);
    (base, git(root, &["rev-parse", "HEAD"]), paths)
}

/// Pins that the scope of a change in which several modules lost names starts one `git grep`, and that a Hy file several modules are still read by is read and parsed once.
#[test]
fn the_scope_starts_one_git_grep_and_parses_each_hy_file_once_for_all_the_modules_that_lost_names() {
    let dir = tempfile::tempdir().unwrap();
    let (base, head, paths) = repo_of_modules(dir.path(), 4, 6);
    let paths: Vec<&str> = paths.iter().map(String::as_str).collect();
    let (forward, stats) = forward_with_stats(dir.path(), &base, &head, &paths);
    let (_, leftovers) = mentions_and_leftovers(&forward);
    // Each of the 6 importers is a leftover of each of the 4 modules.
    assert_eq!(leftovers.len(), 4 * 6, "{}", forward["scope"]);
    assert_eq!(stats["git_greps"], 1, "{}", stats);
    assert_eq!((&stats["hy_parsed"], &stats["hy_unique"]), (&Value::from(6), &Value::from(6)), "{}", stats);
    // The 3 modules after the first are answered from the files already read.
    assert!(stats["hy_answered_from_memory"].as_u64().unwrap() >= 3 * 6, "{}", stats);
}

/// Pins that many Hy files that may still read a module are read by several workers at once, each file once, with the leftovers of the tree.
#[test]
fn many_importers_are_read_by_several_workers_and_each_file_is_parsed_once() {
    let dir = tempfile::tempdir().unwrap();
    let (base, head, paths) = repo_of_modules(dir.path(), 1, 600);
    let (forward, stats) = forward_with_stats(dir.path(), &base, &head, &[paths[0].as_str()]);
    let (_, leftovers) = mentions_and_leftovers(&forward);
    let expected: Vec<String> = { let mut all: Vec<String> = (0..600).map(|i| format!("scripts/importer_{i}.hy")).collect(); all.sort(); all };
    assert_eq!(leftovers, expected, "{}", forward["scope"]);
    assert_eq!((&stats["hy_parsed"], &stats["hy_unique"]), (&Value::from(600), &Value::from(600)), "{}", stats);
    let cores = std::thread::available_parallelism().map_or(1, |n| n.get());
    if cores >= 2 {
        assert!(stats["hy_read_workers"].as_u64().unwrap() >= 2, "{}", stats);
    }
}

/// Pins the fallbacks of the scope: a Hy file that may still read the module and cannot be read as Hy or as text is named in `unresolved` (never dropped),
/// and a change that no line of the tree names runs one `git grep`, finds no line and reads no Hy file.
#[test]
fn a_hy_file_that_cannot_be_read_is_left_unresolved_and_a_tree_that_names_nothing_reads_no_file() {
    let dir = tempfile::tempdir().unwrap();
    let invalid: &[u8] = b"(import scripts.tool [step-1])\n\xff\xfe\n";
    let broken: &[u8] = b"(import scripts.tool [step-1]\n(defn x [\n";
    let (base, head) = repo_of(dir.path(), 40, 0, &[("scripts/invalid.hy", invalid), ("scripts/broken.hy", broken)]);
    let (forward, _) = forward_with_stats(dir.path(), &base, &head, &["scripts/tool.hy"]);
    let unresolved: Vec<&str> = forward["scope"]["unresolved"].as_array().unwrap().iter().map(|note| note.as_str().unwrap()).collect();
    assert!(unresolved.iter().any(|note| note.starts_with("scripts/broken.hy: the Hy reader cannot read the file")), "{:?}", unresolved);
    assert!(unresolved.iter().any(|note| note.starts_with("scripts/invalid.hy: the file cannot be read") && note.contains("not UTF-8")), "{:?}", unresolved);
    // A tree no line of which names the module or one of its names.
    let quiet = tempfile::tempdir().unwrap();
    git(quiet.path(), &["init", "-q", "-b", "main"]);
    git(quiet.path(), &["config", "user.email", "t@example.com"]);
    git(quiet.path(), &["config", "user.name", "t"]);
    write(quiet.path(), "scripts/tool.hy", tool(10));
    git(quiet.path(), &["add", "-A"]);
    git(quiet.path(), &["commit", "-q", "-m", "base"]);
    let quiet_base = git(quiet.path(), &["rev-parse", "HEAD"]);
    write(quiet.path(), "scripts/tool.hy", "(val MODULE-TAGS {:context \"x\" :role \"type\"})\n\n(defn keep-me [] 0)\n");
    git(quiet.path(), &["add", "-A"]);
    git(quiet.path(), &["commit", "-q", "-m", "change"]);
    let quiet_head = git(quiet.path(), &["rev-parse", "HEAD"]);
    let (outcome, stats) = forward_with_stats(quiet.path(), &quiet_base, &quiet_head, &["scripts/tool.hy"]);
    let scope = &outcome["scope"];
    assert_eq!((&scope["mentions"], &scope["leftovers"], &scope["unresolved"]), (&Value::Array(vec![]), &Value::Array(vec![]), &Value::Array(vec![])), "{}", scope);
    assert_eq!((&stats["git_greps"], &stats["grep_hits"], &stats["hy_parsed"]), (&Value::from(1), &Value::from(0), &Value::from(0)), "{}", stats);
}
