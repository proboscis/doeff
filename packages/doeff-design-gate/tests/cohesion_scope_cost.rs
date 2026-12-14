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

fn write(root: &Path, rel: &str, text: &str) {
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
    git(root, &["init", "-q", "-b", "main"]);
    git(root, &["config", "user.email", "t@example.com"]);
    git(root, &["config", "user.name", "t"]);
    write(root, "scripts/tool.hy", &tool(40));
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
fn run(root: &Path, args: &[&str], path: Option<&str>) -> Result<Value, Duration> {
    let started = Instant::now();
    let mut command = Command::new(env!("CARGO_BIN_EXE_doeff-design-gate"));
    if let Some(path) = path {
        command.env("PATH", path);
    }
    let mut child = command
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
        if started.elapsed() > LIMIT {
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
    three_runs_on(root, base, head, None)
}

/// The three runs with `PATH` = `path` when given.
fn three_runs_on(root: &Path, base: &str, head: &str, path: Option<&str>) -> [Value; 3] {
    let root_arg = root.to_str().unwrap();
    let gate = ["--base", base, "--repo", root_arg, "--head", head, "--format", "json", "--classify-trigger", "--undeclared", "--paths", "scripts/tool.hy"];
    let forward = ["cohesion", "--repo", root_arg, "--base", base, "--head", head, "--include-meso", "--include-evidence", "--paths", "scripts/tool.hy"];
    let reverse = ["cohesion", "--repo", root_arg, "--base", head, "--head", base, "--paths", "scripts/tool.hy"];
    [&gate[..], &forward[..], &reverse[..]].map(|args| run(root, args, path).unwrap_or_else(|ran| panic!("{:?} ran {:?}, past the limit of {:?}", args[0], ran, LIMIT)))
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
    let expected = [("notes/mentions.txt", 1), ("notes/mentions.txt", 2), ("notes/mentions.txt", 3), ("scripts/user.hy", 1)];
    assert_eq!(mentions, expected.map(|(path, line)| (path.to_string(), line)), "{}", scope);
    let leftovers: Vec<&str> = scope["leftovers"].as_array().unwrap().iter().map(|l| l["path"].as_str().unwrap()).collect();
    assert_eq!(leftovers, ["scripts/user.hy"], "{}", scope);
}

/// A `git` first on `PATH` that writes the words of each `git grep` to `log` and runs the git of the given `PATH`: the `PATH` to give.
fn logging_git(dir: &Path, log: &Path) -> String {
    let path = std::env::var("PATH").unwrap();
    let real = String::from_utf8(Command::new("sh").args(["-c", "command -v git"]).output().unwrap().stdout).unwrap().trim().to_string();
    let script = format!("#!/bin/sh\nif [ \"$1\" = grep ]; then printf '%s\\n' \"$*\" >> '{}'; fi\nexec '{}' \"$@\"\n", log.display(), real);
    let bin = dir.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    std::fs::write(bin.join("git"), script).unwrap();
    let mut permissions = std::fs::metadata(bin.join("git")).unwrap().permissions();
    std::os::unix::fs::PermissionsExt::set_mode(&mut permissions, 0o755);
    std::fs::set_permissions(bin.join("git"), permissions).unwrap();
    format!("{}:{}", bin.display(), path)
}

#[test]
fn the_three_runs_read_the_tree_with_one_git_grep_of_one_pattern_of_the_needles_each_once() {
    let dir = tempfile::tempdir().unwrap();
    let (base, head) = repo(dir.path(), 0);
    let tools = tempfile::tempdir().unwrap();
    let log = tools.path().join("grep.log");
    three_runs_on(dir.path(), &base, &head, Some(&logging_git(tools.path(), &log)));
    let calls: Vec<String> = std::fs::read_to_string(&log).unwrap().lines().map(str::to_string).collect();
    assert_eq!(calls.len(), 1, "one git grep over the three runs: {:?}", calls);
    let words: Vec<&str> = calls[0].split(' ').collect();
    assert_eq!(words.iter().filter(|w| **w == "-e").count(), 1, "{}", calls[0]);
    assert!(words.contains(&"-E") && !words.contains(&"-F"), "{}", calls[0]);
    let pattern = words[words.iter().position(|w| *w == "-e").unwrap() + 1];
    let needles: Vec<&str> = pattern.split('|').collect();
    let mut once = needles.clone();
    once.sort();
    once.dedup();
    assert_eq!(once.len(), needles.len(), "each needle once: {}", pattern);
    assert!(needles.contains(&r"tool\.ready\?") && needles.contains(&"scripts"), "{}", pattern);
}

#[test]
fn a_change_that_removes_no_name_starts_no_git_grep_and_a_failed_git_grep_fails_the_run() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let (base, _) = repo(root, 0);
    let tools = tempfile::tempdir().unwrap();
    let log = tools.path().join("grep.log");
    let path = logging_git(tools.path(), &log);
    let forward = |head: &str, path: &str| {
        Command::new(env!("CARGO_BIN_EXE_doeff-design-gate"))
            .env("PATH", path)
            .args(["cohesion", "--repo", root.to_str().unwrap(), "--base", &base, "--head", head, "--include-evidence", "--paths", "scripts/tool.hy"])
            .output()
            .unwrap()
    };
    // The base against itself removes no name: no needle, no git grep.
    let same = forward(&base, &path);
    assert!(same.status.success(), "{}", String::from_utf8_lossy(&same.stderr));
    assert!(!log.exists(), "{:?}", std::fs::read_to_string(&log));
    // A git grep that fails makes the run fail with its reason, not an empty scope.
    let failing = tools.path().join("failing");
    std::fs::create_dir_all(failing.join("bin")).unwrap();
    let real = String::from_utf8(Command::new("sh").args(["-c", "command -v git"]).output().unwrap().stdout).unwrap().trim().to_string();
    std::fs::write(failing.join("bin/git"), format!("#!/bin/sh\nif [ \"$1\" = grep ]; then echo broken >&2; exit 2; fi\nexec '{}' \"$@\"\n", real)).unwrap();
    let mut permissions = std::fs::metadata(failing.join("bin/git")).unwrap().permissions();
    std::os::unix::fs::PermissionsExt::set_mode(&mut permissions, 0o755);
    std::fs::set_permissions(failing.join("bin/git"), permissions).unwrap();
    let head = git(root, &["rev-parse", "HEAD"]);
    let broken = forward(&head, &format!("{}:{}", failing.join("bin").display(), std::env::var("PATH").unwrap()));
    assert_eq!(broken.status.code(), Some(2), "{}", String::from_utf8_lossy(&broken.stdout));
    assert!(String::from_utf8_lossy(&broken.stderr).contains("git grep failed: broken"), "{}", String::from_utf8_lossy(&broken.stderr));
}
