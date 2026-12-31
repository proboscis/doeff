//! `doeff-linter defk-calls count|gate` — DOEFF126 judged on the changed paths only, against the hits the base already had (the land gate of agora-controllers).
//!
//! The real cases: agora-controllers `f49e758fd8a` and `ee15dd9a35b` each put a bare call of a defk into main (DOEFF126 finds them, but the rule reads the whole repo, so neither the commit hook nor
//! the land gate ran it, and it was only found by the daily run hours later). The gate exits 1 when a changed `.hy` file has a hit the base did not have, 0 when it has none, and 2 when it cannot judge
//! (never a silent 0).
//!
//!   * a new bare call in a changed file → 1; the same file with the answer run first (`<-`) → 0; a hit that was already in the base file → 0 (also after a rename)
//!   * a defk defined by the change itself (in another changed file, or in the same file) and used bare in the same change → 1
//!   * no base rev, no counts file, a broken counts file, counts written for another rev, an unresolvable declared package → 2 with the reason on stderr
//!   * the defaults — no paths, only deleted files, only files that are not `.hy` → 0 with one line saying nothing was judged

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const CONFIG: &str = "[project]\nname = \"app\"\ndependencies = []\n\n[tool.doeff-linter]\nenable = [\"DOEFF126\"]\n\n[tool.doeff-linter.definitions]\npaths = [\"controllers\"]\n";
const LIB: &str = "(defk helper [x]\n  {:pre [(: x object)] :post [(: % str)]}\n  \"x\")\n(defn plain [x] x)\n";
/// The answer is run first.
const USER_OK: &str = "(import controllers.lib [helper])\n(defk record-text [x]\n  {:pre [(: x object)] :post [(: % str)]}\n  (<- text (helper x))\n  text)\n";
/// Line 5 returns the answer's Program where the `:post str` needs a string.
const USER_BAD: &str = "(import controllers.lib [helper])\n(defk record-text [x]\n  {:pre [(: x object)] :post [(: % str)]}\n  \"padding\"\n  (helper x))\n";
/// The same hit one line lower (an edit that does not touch the call).
const USER_BAD_MOVED: &str = "(import controllers.lib [helper])\n;; a comment added by the change\n(defk record-text [x]\n  {:pre [(: x object)] :post [(: % str)]}\n  \"padding\"\n  (helper x))\n";

struct Repo {
    dir: tempfile::TempDir,
    side: tempfile::TempDir,
}

fn git(root: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .args(["-c", "user.name=t", "-c", "user.email=t@example.com", "-c", "commit.gpgsign=false"])
        .args(args)
        .current_dir(root)
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn write(root: &Path, rel: &str, text: &str) {
    let path = root.join(rel);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

/// A git repo whose one commit holds `files` (and the config).
fn repo(files: &[(&str, &str)]) -> Repo {
    repo_with_config(CONFIG, files)
}

/// A git repo whose one commit holds `files` with `config` as its pyproject.toml.
fn repo_with_config(config: &str, files: &[(&str, &str)]) -> Repo {
    let dir = tempfile::tempdir().unwrap();
    git(dir.path(), &["init", "-q", "-b", "main"]);
    write(dir.path(), "pyproject.toml", config);
    write(dir.path(), "controllers/__init__.py", "");
    for (rel, text) in files {
        write(dir.path(), rel, text);
    }
    git(dir.path(), &["add", "-A"]);
    git(dir.path(), &["commit", "-q", "-m", "base"]);
    Repo { dir, side: tempfile::tempdir().unwrap() }
}

impl Repo {
    fn root(&self) -> &Path {
        self.dir.path()
    }
    fn base(&self) -> String {
        git(self.root(), &["rev-parse", "HEAD"])
    }
    fn counts(&self) -> PathBuf {
        self.side.path().join("counts.json")
    }
    fn linter(&self, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_doeff-linter")).args(args).current_dir(self.root()).output().unwrap()
    }
    /// `count` at the base tree (the working tree as committed).
    fn count(&self) -> Output {
        let counts = self.counts();
        self.linter(&["defk-calls", "count", "--out", counts.to_str().unwrap()])
    }
    fn gate_with(&self, base: &str, counts: &Path, paths: &[&str]) -> Output {
        let mut args = vec!["defk-calls", "gate", "--base", base, "--counts", counts.to_str().unwrap(), "--paths"];
        args.extend_from_slice(paths);
        self.linter(&args)
    }
    /// `gate` with the fact cache off, as the land gate runs it: every file it needs is read from its text.
    fn gate_uncached(&self, paths: &[&str]) -> Output {
        let (base, counts) = (self.base(), self.counts());
        let mut command = Command::new(env!("CARGO_BIN_EXE_doeff-linter"));
        command.args(["defk-calls", "gate", "--base", &base, "--counts", counts.to_str().unwrap(), "--paths"]).args(paths);
        command.env("DOEFF_LINTER_NO_CACHE", "1").current_dir(self.root()).output().unwrap()
    }
    /// `gate` against the counts `count` wrote for the base.
    fn gate(&self, paths: &[&str]) -> Output {
        self.gate_with(&self.base(), &self.counts(), paths)
    }
}

fn code(out: &Output) -> i32 {
    out.status.code().unwrap_or(-1)
}

fn stdout(out: &Output) -> String {
    String::from_utf8_lossy(&out.stdout).to_string()
}

fn stderr(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).to_string()
}

fn describe(out: &Output) -> String {
    format!("exit {}\nstdout:\n{}\nstderr:\n{}", code(out), stdout(out), stderr(out))
}

#[test]
fn a_new_bare_call_in_a_changed_file_is_exit_1_and_the_answer_run_first_is_exit_0() {
    let repo = repo(&[("controllers/lib.hy", LIB), ("controllers/user.hy", USER_OK)]);
    let counted = repo.count();
    assert_eq!(code(&counted), 0, "{}", describe(&counted));
    write(repo.root(), "controllers/user.hy", USER_BAD);
    let rejected = repo.gate(&["controllers/user.hy"]);
    assert_eq!(code(&rejected), 1, "{}", describe(&rejected));
    assert!(stdout(&rejected).contains("controllers/user.hy"), "{}", describe(&rejected));
    assert!(stdout(&rejected).contains("helper"), "{}", describe(&rejected));
    write(repo.root(), "controllers/user.hy", USER_OK);
    let passed = repo.gate(&["controllers/user.hy"]);
    assert_eq!(code(&passed), 0, "{}", describe(&passed));
}

#[test]
fn a_hit_the_base_already_had_is_not_new_even_when_the_edit_moves_it_or_renames_the_file() {
    let repo = repo(&[("controllers/lib.hy", LIB), ("controllers/user.hy", USER_BAD)]);
    assert_eq!(code(&repo.count()), 0);
    write(repo.root(), "controllers/user.hy", USER_BAD_MOVED);
    let moved = repo.gate(&["controllers/user.hy"]);
    assert_eq!(code(&moved), 0, "{}", describe(&moved));
    git(repo.root(), &["mv", "controllers/user.hy", "controllers/renamed.hy"]);
    let renamed = repo.gate(&["controllers/user.hy", "controllers/renamed.hy"]);
    assert_eq!(code(&renamed), 0, "{}", describe(&renamed));
}

#[test]
fn a_second_bare_call_of_the_same_defk_in_a_file_that_had_one_is_new() {
    let twice = format!("{USER_BAD}(defk again [x]\n  {{:pre [(: x object)] :post [(: % str)]}}\n  (helper x))\n");
    let repo = repo(&[("controllers/lib.hy", LIB), ("controllers/user.hy", USER_BAD)]);
    assert_eq!(code(&repo.count()), 0);
    write(repo.root(), "controllers/user.hy", &twice);
    let rejected = repo.gate(&["controllers/user.hy"]);
    assert_eq!(code(&rejected), 1, "{}", describe(&rejected));
}

#[test]
fn a_defk_the_same_change_defines_in_another_changed_file_and_uses_bare_is_exit_1() {
    let repo = repo(&[("controllers/lib.hy", "(defn plain [x] x)\n"), ("controllers/user.hy", "(import controllers.lib [plain])\n(defk record-text [x]\n  {:pre [(: x object)] :post [(: % str)]}\n  (plain x))\n")]);
    assert_eq!(code(&repo.count()), 0);
    write(repo.root(), "controllers/lib.hy", "(defn plain [x] x)\n(defk fresh [x]\n  {:pre [(: x object)] :post [(: % str)]}\n  \"x\")\n");
    write(repo.root(), "controllers/user.hy", "(import controllers.lib [fresh])\n(defk record-text [x]\n  {:pre [(: x object)] :post [(: % str)]}\n  (fresh x))\n");
    let rejected = repo.gate(&["controllers/lib.hy", "controllers/user.hy"]);
    assert_eq!(code(&rejected), 1, "{}", describe(&rejected));
    assert!(stdout(&rejected).contains("fresh"), "{}", describe(&rejected));
}

#[test]
fn a_defk_a_new_file_defines_and_uses_bare_in_the_same_file_is_exit_1() {
    let repo = repo(&[("controllers/lib.hy", LIB)]);
    assert_eq!(code(&repo.count()), 0);
    write(
        repo.root(),
        "controllers/solo.hy",
        "(defk inner [x]\n  {:pre [(: x object)] :post [(: % str)]}\n  \"x\")\n(defk outer [x]\n  {:pre [(: x object)] :post [(: % str)]}\n  (inner x))\n",
    );
    let rejected = repo.gate(&["controllers/solo.hy"]);
    assert_eq!(code(&rejected), 1, "{}", describe(&rejected));
    assert!(stdout(&rejected).contains("controllers/solo.hy"), "{}", describe(&rejected));
}

#[test]
fn the_hits_of_many_changed_files_judged_in_parallel_are_said_in_the_sorted_order_of_the_files() {
    let repo = repo(&[("controllers/lib.hy", LIB)]);
    assert_eq!(code(&repo.count()), 0);
    let names: Vec<String> = (0..12).map(|index| format!("controllers/solo_{index:02}.hy")).collect();
    for name in &names {
        write(repo.root(), name, "(defk inner [x]\n  {:pre [(: x object)] :post [(: % str)]}\n  \"x\")\n(defk outer [x]\n  {:pre [(: x object)] :post [(: % str)]}\n  (inner x))\n");
    }
    let given: Vec<&str> = names.iter().rev().map(String::as_str).collect();
    let rejected = repo.gate(&given);
    assert_eq!(code(&rejected), 1, "{}", describe(&rejected));
    let said: Vec<String> = stdout(&rejected).lines().filter(|line| line.contains("DOEFF126")).map(|line| line.split(':').next().unwrap_or_default().to_string()).collect();
    assert_eq!(said, names, "{}", describe(&rejected));
}

#[test]
fn a_defn_the_change_turns_into_a_defk_makes_the_bare_call_of_a_changed_caller_new() {
    // At the base `helper` is a plain function, so the caller's last line is fine; the change makes it a defk and touches the caller (a comment), so the same line is now a bare call.
    let plain = "(defn helper [x] \"x\")\n";
    let repo = repo(&[("controllers/lib.hy", plain), ("controllers/user.hy", USER_BAD)]);
    assert_eq!(code(&repo.count()), 0);
    write(repo.root(), "controllers/lib.hy", LIB);
    write(repo.root(), "controllers/user.hy", USER_BAD_MOVED);
    let rejected = repo.gate(&["controllers/lib.hy", "controllers/user.hy"]);
    assert_eq!(code(&rejected), 1, "{}", describe(&rejected));
    assert!(stdout(&rejected).contains("helper"), "{}", describe(&rejected));
}

#[test]
fn a_base_rev_that_does_not_exist_is_exit_2_with_the_reason() {
    let repo = repo(&[("controllers/lib.hy", LIB), ("controllers/user.hy", USER_OK)]);
    assert_eq!(code(&repo.count()), 0);
    write(repo.root(), "controllers/user.hy", USER_BAD);
    let out = repo.gate_with("0000000000000000000000000000000000000000", &repo.counts(), &["controllers/user.hy"]);
    assert_eq!(code(&out), 2, "{}", describe(&out));
    assert!(stderr(&out).contains("base"), "{}", describe(&out));
}

#[test]
fn a_counts_file_that_is_missing_or_broken_or_written_for_another_rev_is_exit_2_with_the_reason() {
    let repo = repo(&[("controllers/lib.hy", LIB), ("controllers/user.hy", USER_OK)]);
    write(repo.root(), "controllers/user.hy", USER_BAD);
    let absent = repo.gate(&["controllers/user.hy"]);
    assert_eq!(code(&absent), 2, "{}", describe(&absent));
    assert!(stderr(&absent).contains("counts"), "{}", describe(&absent));

    std::fs::write(repo.counts(), "{ not json").unwrap();
    let broken = repo.gate(&["controllers/user.hy"]);
    assert_eq!(code(&broken), 2, "{}", describe(&broken));
    assert!(stderr(&broken).contains("counts"), "{}", describe(&broken));

    write(repo.root(), "controllers/user.hy", USER_OK);
    let old = repo.base();
    assert_eq!(code(&repo.count()), 0);
    write(repo.root(), "controllers/other.hy", "(defn other [] 1)\n");
    git(repo.root(), &["add", "-A"]);
    git(repo.root(), &["commit", "-q", "-m", "second"]);
    write(repo.root(), "controllers/user.hy", USER_BAD);
    let mismatched = repo.gate_with(&repo.base(), &repo.counts(), &["controllers/user.hy"]);
    assert_eq!(code(&mismatched), 2, "{}", describe(&mismatched));
    assert!(stderr(&mismatched).contains(&old[..12]) || stderr(&mismatched).contains("rev"), "{}", describe(&mismatched));
}

#[test]
fn a_declared_package_whose_source_cannot_be_found_is_exit_2_for_both_count_and_gate() {
    let config = "[project]\nname = \"app\"\ndependencies = [\"lib\"]\n\n[tool.uv.sources]\nlib = { path = \"../missing-lib\", editable = true }\n\n[tool.doeff-linter]\nenable = [\"DOEFF126\"]\n\n[tool.doeff-linter.definitions]\npaths = [\"controllers\"]\n";
    let repo = repo(&[("controllers/user.hy", "(import lib._wire [dump-json])\n(defk record-text [x]\n  {:pre [(: x object)] :post [(: % str)]}\n  (<- text (dump-json x))\n  text)\n")]);
    write(repo.root(), "pyproject.toml", config);
    git(repo.root(), &["add", "-A"]);
    git(repo.root(), &["commit", "-q", "-m", "declare lib"]);
    let counted = repo.count();
    assert_eq!(code(&counted), 2, "{}", describe(&counted));
    assert!(stderr(&counted).contains("`lib`"), "{}", describe(&counted));
    // A counts file from an unreliable base cannot exist, so the gate has none to read either.
    let gated = repo.gate(&["controllers/user.hy"]);
    assert_eq!(code(&gated), 2, "{}", describe(&gated));
}

#[test]
fn nothing_to_judge_is_exit_0_and_says_so() {
    let repo = repo(&[("controllers/lib.hy", LIB), ("controllers/user.hy", USER_OK), ("README.md", "x\n")]);
    assert_eq!(code(&repo.count()), 0);
    let none = repo.gate(&[]);
    assert_eq!(code(&none), 0, "{}", describe(&none));
    assert!(stdout(&none).contains("nothing to judge"), "{}", describe(&none));
    write(repo.root(), "README.md", "y\n");
    let not_hy = repo.gate(&["README.md"]);
    assert_eq!(code(&not_hy), 0, "{}", describe(&not_hy));
    assert!(stdout(&not_hy).contains("nothing to judge"), "{}", describe(&not_hy));
    git(repo.root(), &["rm", "-q", "controllers/user.hy"]);
    let deleted = repo.gate(&["controllers/user.hy"]);
    assert_eq!(code(&deleted), 0, "{}", describe(&deleted));
    assert!(stdout(&deleted).contains("nothing to judge"), "{}", describe(&deleted));
}

#[test]
fn the_gate_judges_only_the_changed_files_and_reports_how_many_it_read() {
    // `other.hy` has a hit and is not named in --paths, so it is neither judged nor counted against the change.
    let repo = repo(&[("controllers/lib.hy", LIB), ("controllers/user.hy", USER_OK), ("controllers/other.hy", USER_BAD)]);
    assert_eq!(code(&repo.count()), 0);
    write(repo.root(), "controllers/user.hy", USER_OK.replace("record-text", "record-text-2").as_str());
    let passed = repo.gate(&["controllers/user.hy"]);
    assert_eq!(code(&passed), 0, "{}", describe(&passed));
    let log = stderr(&passed);
    assert!(log.contains("judged=1"), "the log names how many files were judged: {log}");
    assert!(log.contains("base_hit_files=0"), "{log}");
}

/// The number after `name=` in the gate's `reads` line.
fn read_count(log: &str, name: &str) -> usize {
    let at = log.find(&format!("{name}=")).unwrap_or_else(|| panic!("no {name} in the log: {log}")) + name.len() + 1;
    log[at..].chars().take_while(char::is_ascii_digit).collect::<String>().parse().unwrap()
}

/// The line of a gate's stderr that the land gate's log keeps.
fn kept_line(log: &str) -> &str {
    log.lines().find(|line| line.starts_with("charter-gate-note: defk-calls reads ")).unwrap_or_else(|| panic!("no line for the land gate's log: {log}"))
}

/// A land that changes many files judges them in one process: what they all read (the registry, the lists, the modules they import) is read once for the whole gate, not once per file — the cost of the
/// gate grows with the files' own text, not with the files times what they import. The count of shared reads says it (`shared_reads_kept` is the answers taken from an earlier read), and the verdict is the
/// one each file gets judged alone.
#[test]
fn many_changed_files_that_import_the_same_module_read_it_once_and_judge_as_they_do_alone() {
    let names: Vec<String> = (0..12).map(|n| format!("controllers/user_{n}.hy")).collect();
    let mut files: Vec<(&str, &str)> = vec![("controllers/lib.hy", LIB)];
    files.extend(names.iter().map(|name| (name.as_str(), USER_OK)));
    let repo = repo(&files);
    assert_eq!(code(&repo.count()), 0);
    let edited = |n: usize| USER_OK.replace("record-text", &format!("record-text-{n}"));
    for (n, name) in names.iter().enumerate() {
        write(repo.root(), name, &edited(n));
    }
    let paths: Vec<&str> = names.iter().map(String::as_str).collect();
    let passed = repo.gate(&paths);
    assert_eq!(code(&passed), 0, "{}", describe(&passed));
    let log = stderr(&passed);
    // Every file after the first takes at least the registry, the lists and the imported module from what the first one read.
    assert!(read_count(&log, "shared_reads_kept") >= names.len(), "the files did not share what they read: {log}");
    // One of them calls the helper bare: the batch says 1 and names that file, and that file alone says the same.
    let bad = &names[7];
    write(repo.root(), bad, &USER_BAD.replace("record-text", "record-text-7"));
    let rejected = repo.gate(&paths);
    assert_eq!(code(&rejected), 1, "{}", describe(&rejected));
    assert!(stdout(&rejected).contains(bad.as_str()) && !stdout(&rejected).contains("user_3.hy"), "{}", describe(&rejected));
    let alone = repo.gate(&[bad.as_str()]);
    assert_eq!(code(&alone), 1, "{}", describe(&alone));
    let fine = repo.gate(&[names[3].as_str()]);
    assert_eq!(code(&fine), 0, "{}", describe(&fine));
}

/// Many questions are asked of one source, and each used to parse it again (L28234: 300 sources, 1001 parses). A gate parses each source it reads once, however many files ask for it, and says so in the
/// one line the land gate's log keeps. `parsed` counts every whole text the process parsed, so a reader that goes around the kept forms makes it larger than `files` and fails here.
#[test]
fn a_gate_parses_each_source_once_and_its_log_line_says_so() {
    let names: Vec<String> = (0..6).map(|n| format!("controllers/user_{n}.hy")).collect();
    let mut files: Vec<(&str, &str)> = vec![("architecture.hy", ARCHITECTURE_OUTSIDE_THE_CATALOG), ("controllers/lib.hy", LIB)];
    files.extend(names.iter().map(|name| (name.as_str(), USER_BAD)));
    let repo = repo_with_config(CONFIG_WITH_LAWS, &files);
    assert_eq!(code(&repo.count()), 0);
    // Each has its own text, one hit the base had and one that is new, so the base blobs are judged too.
    let edited = |n: usize| format!("{}(defk second-{n} [x]\n  {{:pre [(: x object)] :post [(: % str)]}}\n  (helper x))\n", USER_BAD.replace("padding", &format!("padding {n}")));
    for (n, name) in names.iter().enumerate() {
        write(repo.root(), name, &edited(n));
    }
    let paths: Vec<&str> = names.iter().map(String::as_str).collect();
    let rejected = repo.gate_uncached(&paths);
    assert_eq!((code(&rejected), stdout(&rejected).matches("DOEFF126").count()), (1, names.len()), "{}", describe(&rejected));
    let log = stderr(&rejected);
    let note = kept_line(&log);
    let (read, parsed, asked) = (read_count(note, "files"), read_count(note, "parsed"), read_count(note, "asked"));
    // The six tips, the module they import, the one text their bases share and the architecture declaration (asked for while judging, since the config's reading of it failed).
    assert_eq!(read, names.len() + 3, "{note}");
    assert!(parsed <= read, "a source was parsed twice: {note}");
    assert!(asked > read, "nothing was asked twice, so the test shows nothing: {note}");
    assert!(note.contains("fact_cache=off") && note.ends_with("judged_by=itself"), "{note}");
    // The cached run gives the same verdict.
    let cached = repo.gate(&paths);
    assert_eq!((code(&cached), stdout(&cached)), (code(&rejected), stdout(&rejected)), "{}", describe(&cached));
}

/// A file the change renamed and a file the change added are judged against the right base blob (the blobs of all changed files are asked of git in one call): the renamed file's hit is not new, the added file's is.
#[test]
fn the_base_blobs_of_renamed_added_and_edited_files_are_each_the_right_one() {
    let repo = repo(&[("controllers/lib.hy", LIB), ("controllers/old_name.hy", USER_BAD), ("controllers/edited.hy", USER_OK)]);
    assert_eq!(code(&repo.count()), 0);
    git(repo.root(), &["mv", "controllers/old_name.hy", "controllers/new_name.hy"]);
    write(repo.root(), "controllers/edited.hy", &USER_OK.replace("record-text", "record-text-edited"));
    git(repo.root(), &["add", "-A"]);
    let kept = repo.gate(&["controllers/new_name.hy", "controllers/edited.hy"]);
    assert_eq!(code(&kept), 0, "a hit the base already had, carried through a rename, is not new: {}", describe(&kept));
    // (Not the renamed file's text: git would pair the deleted file with either of two identical files.)
    write(repo.root(), "controllers/added.hy", &USER_BAD.replace("record-text", "record-text-added"));
    git(repo.root(), &["add", "-A"]);
    let added = repo.gate(&["controllers/new_name.hy", "controllers/edited.hy", "controllers/added.hy"]);
    assert_eq!(code(&added), 1, "{}", describe(&added));
    assert!(stdout(&added).contains("added.hy") && !stdout(&added).contains("new_name.hy"), "{}", describe(&added));
}

/// A definition whose argument the caller passes a defk to, and that does not call the argument yet.
const HOF_QUIET: &str = "(defk apply-pick [rows pick-of]\n  {:pre [(: rows object)] :post [(: % object)]}\n  rows)\n";
/// The same definition after the change: it calls the argument bare.
const HOF_CALLING: &str = "(defk apply-pick [rows pick-of]\n  {:pre [(: rows object)] :post [(: % object)]}\n  (pick-of rows))\n";
/// A caller that passes the defk `helper`.
const PASSES_A_DEFK: &str = "(import controllers.lib [helper])\n(import controllers.hof [apply-pick])\n(defk go [x]\n  {:pre [(: x object)] :post [(: % object)]}\n  (<- r (apply-pick x helper))\n  r)\n";

/// A class that calls its base inside: the bases stand where a definition has its parameters, but a class is no definition a caller passes an argument to.
const CALLS_ITS_BASE: &str = "(defclass Row [Base]\n  (defn copied [self] (Base self.rows)))\n";

/// A change that makes a definition call its argument bare is judged by the callers of the base — found from the index `count` wrote, in a file the change did not touch — and the gate reads no other
/// file of the repo for it (the whole-repo read of the callers is not run, with or without a cache). That holds for a name mangle escapes, and with a class that calls its base in the same file.
#[test]
fn the_callers_of_a_changed_definition_come_from_the_counts_file_and_the_repo_is_not_read() {
    for name in ["apply-pick", "picks?"] {
        let named = |source: &str| source.replace("apply-pick", name);
        let repo = repo(&[("controllers/lib.hy", LIB), ("controllers/hof.hy", &named(HOF_QUIET)), ("controllers/caller.hy", &named(PASSES_A_DEFK)), ("controllers/other.hy", USER_OK)]);
        assert_eq!(code(&repo.count()), 0);
        write(repo.root(), "controllers/hof.hy", &format!("{}{CALLS_ITS_BASE}", named(HOF_CALLING)));
        let counts = repo.counts();
        let args = ["defk-calls", "gate", "--base", &repo.base(), "--counts", counts.to_str().unwrap(), "--paths", "controllers/hof.hy"];
        let rejected = Command::new(env!("CARGO_BIN_EXE_doeff-linter")).args(args).env("DOEFF_LINTER_TIMING", "1").env("DOEFF_LINTER_NO_CACHE", "1").current_dir(repo.root()).output().unwrap();
        assert_eq!(code(&rejected), 1, "{}", describe(&rejected));
        assert!(stdout(&rejected).contains("pick-of") || stdout(&rejected).contains("pick_of"), "{}", describe(&rejected));
        assert!(!stderr(&rejected).contains("program-params.scan"), "the gate read the repo to find the callers: {}", stderr(&rejected));
    }
    // Without a caller that passes a defk, the same change is not a hit.
    let quiet = repo_with_files_without_caller();
    assert_eq!(code(&quiet.count()), 0);
    write(quiet.root(), "controllers/hof.hy", HOF_CALLING);
    let passed = quiet.gate(&["controllers/hof.hy"]);
    assert_eq!(code(&passed), 0, "{}", describe(&passed));
}

fn repo_with_files_without_caller() -> Repo {
    repo(&[("controllers/lib.hy", LIB), ("controllers/hof.hy", HOF_QUIET), ("controllers/other.hy", USER_OK)])
}

/// The architecture declaration's own checks (a :wraps outside the catalog, a world_catalogs file that is not checked out next to the repo) find nothing DOEFF126 reads. The land gate's prepare
/// runs in a lone tree with no sibling repos, so `defk-calls` says those errors and goes on; any other config error still stops it with exit 2.
const ARCHITECTURE_OUTSIDE_THE_CATALOG: &str = r#"
(defarchitecture sample
  :root "controllers"
  :layers [(layer core :roles [judgment] :imports [core])
           (layer foundation :roles [foundation] :imports [foundation])]
  :foundation foundation
  :world-handlers [(world-handler "controllers.foundation.host:with-host" :touches [http file]
                     :wraps ["doeff_cluster.host_contract:host-reader"])])
"#;

/// The config's laws name layers the declaration owns, so the declaration has to be read for the config to be valid at all.
const CONFIG_WITH_LAWS: &str = "[project]\nname = \"app\"\ndependencies = []\n\n[tool.doeff-linter]\nenable = [\"DOEFF126\"]\nworld_catalogs = [\"../doeff-agent-tools/doeff-linter/world_handlers.json\"]\n\n[tool.doeff-linter.definitions]\npaths = [\"controllers\"]\n\n[[tool.doeff-linter.laws]]\nname = \"core-law\"\nadr = \"ADR-TEST\"\nrules = [\"DOEFF130\"]\nlayers = [\"core\"]\nstatement = \"core stays pure\"\n";

/// Count and gate go on past a :wraps outside the catalog (said on stderr), which stops the whole run.
#[test]
fn an_architecture_declaration_error_does_not_stop_count_or_gate_but_a_broken_config_does() {
    let repo = repo_with_config(CONFIG_WITH_LAWS, &[("architecture.hy", ARCHITECTURE_OUTSIDE_THE_CATALOG), ("controllers/lib.hy", LIB), ("controllers/user.hy", USER_OK)]);
    // The whole-run command still stops on it (the declaration's checks are its job there).
    let whole = repo.linter(&["--no-log"]);
    assert_eq!(code(&whole), 2, "{}", describe(&whole));
    let counted = repo.count();
    assert_eq!(code(&counted), 0, "{}", describe(&counted));
    assert!(stderr(&counted).contains("DOEFF126 does not read the architecture declaration"), "the skipped error is said: {}", describe(&counted));
    write(repo.root(), "controllers/user.hy", USER_BAD);
    let rejected = repo.gate(&["controllers/user.hy"]);
    assert_eq!(code(&rejected), 1, "{}", describe(&rejected));
    assert!(stdout(&rejected).contains("helper"), "{}", describe(&rejected));
    write(repo.root(), "controllers/user.hy", USER_OK);
    let passed = repo.gate(&["controllers/user.hy"]);
    assert_eq!(code(&passed), 0, "{}", describe(&passed));
    // A config that cannot be read at all is still exit 2.
    write(repo.root(), "pyproject.toml", "[tool.doeff-linter\nenable = \n");
    let broken = repo.count();
    assert_eq!(code(&broken), 2, "{}", describe(&broken));
}

/// A declaration file the declaration reader cannot take (valid Hy, but no defarchitecture) is an architecture-declaration error too.
const ARCHITECTURE_WITHOUT_DEFARCHITECTURE: &str = "(setv sample 1)\n";

/// Count goes on past a declaration file without defarchitecture (said on stderr), which stops the whole run.
#[test]
fn an_unreadable_architecture_declaration_does_not_stop_count_but_stops_the_whole_run() {
    let repo = repo(&[("architecture.hy", ARCHITECTURE_WITHOUT_DEFARCHITECTURE), ("controllers/lib.hy", LIB), ("controllers/user.hy", USER_OK)]);
    let whole = repo.linter(&["--no-log"]);
    assert_eq!(code(&whole), 2, "{}", describe(&whole));
    assert!(stderr(&whole).contains("architecture.hy errors"), "{}", describe(&whole));
    let counted = repo.count();
    assert_eq!(code(&counted), 0, "{}", describe(&counted));
    assert!(stderr(&counted).contains("DOEFF126 does not read the architecture declaration"), "the skipped error is said: {}", describe(&counted));
}

/// A config error of the config alone stops count with exit 2, naming the error without saying it as a skipped declaration error.
#[test]
fn a_config_error_outside_the_declaration_stops_count_without_being_said_as_skipped() {
    let config = format!("{CONFIG}\n[tool.doeff-linter.rules.DOEFF126]\nlevel = \"bogus\"\n");
    let repo = repo_with_config(&config, &[("architecture.hy", ARCHITECTURE_OUTSIDE_THE_CATALOG), ("controllers/lib.hy", LIB), ("controllers/user.hy", USER_OK)]);
    let counted = repo.count();
    assert_eq!(code(&counted), 2, "{}", describe(&counted));
    assert!(stderr(&counted).contains("rules.DOEFF126.level"), "the config error is the reason: {}", describe(&counted));
    assert!(!stderr(&counted).contains("DOEFF126 does not read the architecture declaration"), "a config error is not said as skipped: {}", describe(&counted));
}

/// A merge gate's tree has no sibling checkouts, so a path dependency of `[tool.uv.sources]` (`../lib`) is missing there and `count` and `gate` stop with exit 2. `--path-dep NAME=DIR` names the dir to
/// use instead, so the defks of the package are in the index (the gate keeps its exit 2 when no dir is named, and when the name or the dir is wrong).
#[test]
fn a_path_dep_flag_names_the_dir_of_a_missing_path_dependency_and_without_it_the_exit_stays_2() {
    const SOURCES_CONFIG: &str = "[project]\nname = \"app\"\ndependencies = [\"lib\"]\n\n[tool.uv.sources]\nlib = { path = \"../missing-lib\", editable = true }\n\n[tool.doeff-linter]\nenable = [\"DOEFF126\"]\n\n[tool.doeff-linter.definitions]\npaths = [\"controllers\"]\n";
    const LIB_WIRE: &str = "(defk dump-json [value]\n  {:pre [(: value object)] :post [(: % str)]}\n  \"x\")\n";
    const BARE: &str = "(import lib._wire [dump-json])\n(defk record-text [value]\n  {:pre [(: value object)] :post [(: % str)]}\n  (dump-json value))\n";
    const RUN_FIRST: &str = "(import lib._wire [dump-json])\n(defk record-text [value]\n  {:pre [(: value object)] :post [(: % str)]}\n  (<- text (dump-json value))\n  text)\n";
    let repo = repo_with_config(SOURCES_CONFIG, &[("controllers/user.hy", RUN_FIRST)]);
    let lib = repo.side.path().join("lib-checkout");
    write(&lib, "src/lib/__init__.py", "");
    write(&lib, "src/lib/_wire.hy", LIB_WIRE);
    let lib = lib.to_string_lossy().to_string();
    let named = format!("lib={lib}");
    let counts = repo.counts();
    let counts = counts.to_str().unwrap();

    let without = repo.count();
    assert_eq!(code(&without), 2, "{}", describe(&without));
    assert!(stderr(&without).contains("`lib`"), "{}", describe(&without));

    let counted = repo.linter(&["defk-calls", "count", "--out", counts, "--path-dep", &named]);
    assert_eq!(code(&counted), 0, "{}", describe(&counted));
    write(repo.root(), "controllers/user.hy", BARE);
    let rejected = repo.linter(&["defk-calls", "gate", "--base", &repo.base(), "--counts", counts, "--paths", "controllers/user.hy", "--path-dep", &named]);
    assert_eq!(code(&rejected), 1, "{}", describe(&rejected));
    assert!(stdout(&rejected).contains("dump-json"), "{}", describe(&rejected));
    let unnamed = repo.gate(&["controllers/user.hy"]);
    assert_eq!(code(&unnamed), 2, "the gate without the flag stops as before: {}", describe(&unnamed));
    write(repo.root(), "controllers/user.hy", RUN_FIRST);
    let passed = repo.linter(&["defk-calls", "gate", "--base", &repo.base(), "--counts", counts, "--paths", "controllers/user.hy", "--path-dep", &named]);
    assert_eq!(code(&passed), 0, "{}", describe(&passed));

    let unknown = repo.linter(&["defk-calls", "count", "--out", counts, "--path-dep", &format!("nope={lib}")]);
    assert_eq!(code(&unknown), 2, "{}", describe(&unknown));
    assert!(stderr(&unknown).contains("`nope` is not a path dependency"), "{}", describe(&unknown));
    let absent = repo.linter(&["defk-calls", "count", "--out", counts, "--path-dep", "lib=/nonexistent/lib-checkout"]);
    assert_eq!(code(&absent), 2, "{}", describe(&absent));
    assert!(stderr(&absent).contains("the dir does not exist"), "{}", describe(&absent));
    let malformed = repo.linter(&["defk-calls", "count", "--out", counts, "--path-dep", "lib"]);
    assert_eq!(code(&malformed), 2, "{}", describe(&malformed));
}

/// `--path-dep` replaces the dir a path dependency's `path` names even when that dir exists (a stale checkout beside the tree): the defks of the named dir are the ones found.
#[test]
fn a_path_dep_flag_wins_over_a_path_dependency_dir_that_exists() {
    const CONFIG_WITH_STALE: &str = "[project]\nname = \"app\"\ndependencies = [\"lib\"]\n\n[tool.uv.sources]\nlib = { path = \"stale-lib\", editable = true }\n\n[tool.doeff-linter]\nenable = [\"DOEFF126\"]\n\n[tool.doeff-linter.definitions]\npaths = [\"controllers\"]\n";
    const BARE: &str = "(import lib._wire [dump-json])\n(defk record-text [value]\n  {:pre [(: value object)] :post [(: % str)]}\n  (dump-json value))\n";
    const RUN_FIRST: &str = "(import lib._wire [dump-json])\n(defk record-text [value]\n  {:pre [(: value object)] :post [(: % str)]}\n  (<- text (dump-json value))\n  text)\n";
    let repo = repo_with_config(CONFIG_WITH_STALE, &[("controllers/user.hy", RUN_FIRST), ("stale-lib/src/lib/__init__.py", ""), ("stale-lib/src/lib/_wire.hy", "(defn dump-json [value] \"x\")\n")]);
    let fresh = repo.side.path().join("fresh-lib");
    write(&fresh, "src/lib/__init__.py", "");
    write(&fresh, "src/lib/_wire.hy", "(defk dump-json [value]\n  {:pre [(: value object)] :post [(: % str)]}\n  \"x\")\n");
    let named = format!("lib={}", fresh.display());
    let counts = repo.counts();
    let counts = counts.to_str().unwrap();
    assert_eq!(code(&repo.count()), 0);
    write(repo.root(), "controllers/user.hy", BARE);
    let stale = repo.gate(&["controllers/user.hy"]);
    assert_eq!(code(&stale), 0, "the stale dir has a plain function, so the bare call is not a defk's: {}", describe(&stale));
    let counted = repo.linter(&["defk-calls", "count", "--out", counts, "--path-dep", &named]);
    assert_eq!(code(&counted), 0, "{}", describe(&counted));
    let rejected = repo.linter(&["defk-calls", "gate", "--base", &repo.base(), "--counts", counts, "--paths", "controllers/user.hy", "--path-dep", &named]);
    assert_eq!(code(&rejected), 1, "the named dir wins over the existing one: {}", describe(&rejected));
}

/// A monorepo's packages are path dependencies under one dir (`../mono`, `../mono/packages/wire`). Naming the dir of `../mono` stands for the checkout beside the tree, so the package under it is read from
/// `<dir>/packages/wire` too (the `--path-dep doeff=<dir>` of a merge gate reaches `../doeff/packages/doeff-hy` the same way).
#[test]
fn a_path_dep_flag_stands_for_the_checkout_so_the_packages_under_it_are_read_from_it() {
    const MONO_CONFIG: &str = "[project]\nname = \"app\"\ndependencies = [\"mono\", \"wire\"]\n\n[tool.uv.sources]\nmono = { path = \"../mono\", editable = true }\nwire = { path = \"../mono/packages/wire\", editable = true }\n\n[tool.doeff-linter]\nenable = [\"DOEFF126\"]\n\n[tool.doeff-linter.definitions]\npaths = [\"controllers\"]\n";
    const BARE: &str = "(import wire._wire [dump-json])\n(defk record-text [value]\n  {:pre [(: value object)] :post [(: % str)]}\n  (dump-json value))\n";
    const RUN_FIRST: &str = "(import wire._wire [dump-json])\n(defk record-text [value]\n  {:pre [(: value object)] :post [(: % str)]}\n  (<- text (dump-json value))\n  text)\n";
    let repo = repo_with_config(MONO_CONFIG, &[("controllers/user.hy", RUN_FIRST)]);
    let mono = repo.side.path().join("mono-checkout");
    write(&mono, "packages/wire/src/wire/__init__.py", "");
    write(&mono, "packages/wire/src/wire/_wire.hy", "(defk dump-json [value]\n  {:pre [(: value object)] :post [(: % str)]}\n  \"x\")\n");
    let named = format!("mono={}", mono.display());
    let counts = repo.counts();
    let counts = counts.to_str().unwrap();
    assert_eq!(code(&repo.count()), 2, "without the flag the packages are missing");
    let counted = repo.linter(&["defk-calls", "count", "--out", counts, "--path-dep", &named]);
    assert_eq!(code(&counted), 0, "{}", describe(&counted));
    write(repo.root(), "controllers/user.hy", BARE);
    let rejected = repo.linter(&["defk-calls", "gate", "--base", &repo.base(), "--counts", counts, "--paths", "controllers/user.hy", "--path-dep", &named]);
    assert_eq!(code(&rejected), 1, "the defk of the package under the named dir is found: {}", describe(&rejected));
    assert!(stdout(&rejected).contains("dump-json"), "{}", describe(&rejected));
}

/// A path dependency a gate's tree cannot be given at all (a private repo) is said to be absent with `--absent-path-dep NAME`: it is left out of the index, no note is made for it, and the name is written to stderr.
/// An undeclared NAME and a NAME also given a dir by `--path-dep` are exit 2, and a missing dependency that is not said to be absent still stops the run.
#[test]
fn an_absent_path_dep_is_left_out_of_the_index_and_said_and_the_other_missing_one_still_stops_the_run() {
    const TWO_SOURCES: &str = "[project]\nname = \"app\"\ndependencies = [\"lib\", \"gone\"]\n\n[tool.uv.sources]\nlib = { path = \"../missing-lib\", editable = true }\ngone = { path = \"../private/gone\", editable = true }\n\n[tool.doeff-linter]\nenable = [\"DOEFF126\"]\n\n[tool.doeff-linter.definitions]\npaths = [\"controllers\"]\n";
    const BARE: &str = "(import lib._wire [dump-json])\n(defk record-text [value]\n  {:pre [(: value object)] :post [(: % str)]}\n  (dump-json value))\n";
    const RUN_FIRST: &str = "(import lib._wire [dump-json])\n(defk record-text [value]\n  {:pre [(: value object)] :post [(: % str)]}\n  (<- text (dump-json value))\n  text)\n";
    let repo = repo_with_config(TWO_SOURCES, &[("controllers/user.hy", RUN_FIRST)]);
    let lib = repo.side.path().join("lib-checkout");
    write(&lib, "src/lib/__init__.py", "");
    write(&lib, "src/lib/_wire.hy", "(defk dump-json [value]\n  {:pre [(: value object)] :post [(: % str)]}\n  \"x\")\n");
    let named = format!("lib={}", lib.display());
    let counts = repo.counts();
    let counts = counts.to_str().unwrap();

    let only_the_dir = repo.linter(&["defk-calls", "count", "--out", counts, "--path-dep", &named]);
    assert_eq!(code(&only_the_dir), 2, "the dependency that is not given and not said to be absent stops the run: {}", describe(&only_the_dir));
    assert!(stderr(&only_the_dir).contains("`gone`"), "{}", describe(&only_the_dir));

    let counted = repo.linter(&["defk-calls", "count", "--out", counts, "--path-dep", &named, "--absent-path-dep", "gone"]);
    assert_eq!(code(&counted), 0, "{}", describe(&counted));
    assert!(stderr(&counted).contains("left out of the index (--absent-path-dep) — `gone`"), "the left-out name is written: {}", describe(&counted));
    write(repo.root(), "controllers/user.hy", BARE);
    let rejected = repo.linter(&["defk-calls", "gate", "--base", &repo.base(), "--counts", counts, "--paths", "controllers/user.hy", "--path-dep", &named, "--absent-path-dep", "gone"]);
    assert_eq!(code(&rejected), 1, "the defk of the dir that is given is still found: {}", describe(&rejected));
    assert!(stderr(&rejected).contains("`gone`"), "{}", describe(&rejected));

    let undeclared = repo.linter(&["defk-calls", "count", "--out", counts, "--path-dep", &named, "--absent-path-dep", "nope"]);
    assert_eq!(code(&undeclared), 2, "{}", describe(&undeclared));
    assert!(stderr(&undeclared).contains("`nope` is not a path dependency"), "{}", describe(&undeclared));
    let both = repo.linter(&["defk-calls", "count", "--out", counts, "--path-dep", &named, "--absent-path-dep", "lib"]);
    assert_eq!(code(&both), 2, "{}", describe(&both));
    assert!(stderr(&both).contains("also given a dir by --path-dep"), "{}", describe(&both));
}

/// Two gates started side by side over one change, told differently about a path dependency (as the land gate's two rows are), each answer as they do alone, and one of them answers for both.
/// Sharing depends on the two overlapping, so the pair is started until it is seen (on a busy machine one may end before the other starts); the answers are checked every time.
#[cfg(target_os = "linux")]
#[test]
fn two_gates_started_side_by_side_answer_as_they_do_alone_and_one_judges_for_both() {
    const CONFIG: &str = "[project]\nname = \"app\"\ndependencies = [\"lib\"]\n\n[tool.uv.sources]\nlib = { path = \"../missing-lib\", editable = true }\n\n[tool.doeff-linter]\nenable = [\"DOEFF126\"]\n\n[tool.doeff-linter.definitions]\npaths = [\"controllers\"]\n";
    const RUN_FIRST: &str = "(import lib._wire [dump-json])\n(defk record-text [value]\n  {:pre [(: value object)] :post [(: % str)]}\n  (<- text (dump-json value))\n  text)\n";
    const BARE: &str = "(import lib._wire [dump-json])\n(defk record-text [value]\n  {:pre [(: value object)] :post [(: % str)]}\n  (dump-json value))\n";
    let names: Vec<String> = (0..40).map(|n| format!("controllers/user_{n:02}.hy")).collect();
    let files: Vec<(&str, &str)> = names.iter().map(|name| (name.as_str(), RUN_FIRST)).collect();
    let repo = repo_with_config(CONFIG, &files);
    let lib = repo.side.path().join("lib-checkout");
    write(&lib, "src/lib/__init__.py", "");
    write(&lib, "src/lib/_wire.hy", "(defk dump-json [value]\n  {:pre [(: value object)] :post [(: % str)]}\n  \"x\")\n");
    let (counts, base, named) = (repo.counts(), repo.base(), format!("lib={}", lib.display()));
    let counted = repo.linter(&["defk-calls", "count", "--out", counts.to_str().unwrap(), "--path-dep", &named]);
    assert_eq!(code(&counted), 0, "{}", describe(&counted));
    names.iter().for_each(|name| write(repo.root(), name, BARE));
    let gate = |told: [&str; 2]| {
        let mut command = Command::new(env!("CARGO_BIN_EXE_doeff-linter"));
        command.args(["defk-calls", "gate"]).args(told).args(["--base", &base, "--counts", counts.to_str().unwrap(), "--paths"]).args(&names).current_dir(repo.root());
        command.stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped());
        command
    };
    let (absent, given) = (["--absent-path-dep", "lib"], ["--path-dep", named.as_str()]);
    let alone = [gate(absent).output().unwrap(), gate(given).output().unwrap()];
    assert_eq!((code(&alone[0]), code(&alone[1])), (0, 1), "{}\n{}", describe(&alone[0]), describe(&alone[1]));
    let mut shared = 0;
    for turn in 0..20 {
        let pair = if turn % 2 == 0 { [absent, given] } else { [given, absent] };
        let running = pair.map(|told| gate(told).spawn().unwrap());
        for (told, child) in pair.into_iter().zip(running) {
            let out = child.wait_with_output().unwrap();
            let expected = &alone[usize::from(told == given)];
            assert_eq!((code(&out), stdout(&out)), (code(expected), stdout(expected)), "{}", describe(&out));
            let log = stderr(&out);
            let note = kept_line(&log);
            assert!(read_count(note, "parsed") <= read_count(note, "files"), "a source was parsed twice: {note}");
            assert_eq!(log.contains("judged by the gate run"), log.contains("judged_by=the-gate-beside-"), "{log}");
            shared += usize::from(log.contains("judged by the gate run"));
        }
        if shared >= 2 {
            return;
        }
    }
    panic!("no two gates shared their reads in 20 turns ({shared} did)");
}

/// A gate whose CPU limit is near declines the one started beside it on the way (`CpuBudget` keeps a second free, all this limit has), and both still answer as they do alone.
#[cfg(target_os = "linux")]
#[test]
fn a_gate_near_its_cpu_limit_leaves_the_one_beside_it_to_judge_for_itself_with_the_same_answer() {
    use std::os::unix::process::CommandExt;
    const RUN_FIRST: &str = "(defk dump-json [value]\n  {:pre [(: value object)] :post [(: % str)]}\n  \"x\")\n(defk record-text [value]\n  {:pre [(: value object)] :post [(: % str)]}\n  (<- text (dump-json value))\n  text)\n";
    let names: Vec<String> = (0..12).map(|n| format!("controllers/user_{n:02}.hy")).collect();
    let files: Vec<(&str, &str)> = names.iter().map(|name| (name.as_str(), RUN_FIRST)).collect();
    let repo = repo(&files);
    let (counts, base) = (repo.counts(), repo.base());
    assert_eq!(code(&repo.count()), 0);
    let bare = RUN_FIRST.replace("  (<- text (dump-json value))\n  text)", "  (dump-json value))");
    names.iter().for_each(|name| write(repo.root(), name, &bare));
    let gate = || {
        let mut command = Command::new(env!("CARGO_BIN_EXE_doeff-linter"));
        command.args(["defk-calls", "gate", "--base", &base, "--counts", counts.to_str().unwrap(), "--paths"]).args(&names).current_dir(repo.root());
        command.stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped());
        // SAFETY: setrlimit is async-signal-safe and reads only the value given.
        unsafe {
            command.pre_exec(|| {
                let limit = libc::rlimit { rlim_cur: 1, rlim_max: 10 };
                if libc::setrlimit(libc::RLIMIT_CPU, &limit) == 0 { Ok(()) } else { Err(std::io::Error::last_os_error()) }
            });
        }
        command
    };
    let alone = gate().output().unwrap();
    assert_eq!(code(&alone), 1, "{}", describe(&alone));
    for _ in 0..6 {
        let running = [gate().spawn().unwrap(), gate().spawn().unwrap()];
        for child in running {
            let out = child.wait_with_output().unwrap();
            assert_eq!((code(&out), stdout(&out)), (code(&alone), stdout(&alone)), "{}", describe(&out));
            assert!(!stderr(&out).contains("judged by the gate run"), "{}", describe(&out));
        }
    }
}

/// A Python file on the way to a called name that is not Python: the gate still judges (the file may belong to someone else), and tells the file with the reason once, in the lines the land gate keeps.
#[test]
fn an_unread_python_module_is_told_and_does_not_stop_the_gate() {
    let through = USER_OK.replace("controllers.lib", "controllers.entry");
    let repo = repo(&[("controllers/lib.hy", LIB), ("controllers/entry.py", "def broken(:\n"), ("controllers/user.hy", USER_OK), ("controllers/second.hy", USER_OK)]);
    assert_eq!(code(&repo.count()), 0);
    write(repo.root(), "controllers/user.hy", &through);
    write(repo.root(), "controllers/second.hy", &through);
    let judged = repo.gate(&["controllers/user.hy", "controllers/second.hy"]);
    assert_eq!(code(&judged), 0, "{}", describe(&judged));
    let told: Vec<String> = stderr(&judged).lines().filter(|line| line.contains("controllers/entry.py")).map(str::to_string).collect();
    assert_eq!(told.len(), 1, "{}", describe(&judged));
    assert!(told[0].starts_with("charter-gate-note: defk-calls controllers/entry.py: cannot read the Python syntax tree: "), "{}", told[0]);
}

/// Puts every file of `controllers` in one layer: a file of no layer is judged by what of it can be read.
const ONE_LAYER: &str = "\n[tool.doeff-linter.layers]\norder = [\"core\"]\npaths = { core = \"controllers\" }\n";

/// A changed file with a syntax error is told to the land gate in one line (a retry cannot judge it). A file that is gone and a syntax error at the base alone are not.
#[test]
fn only_a_syntax_error_after_the_change_is_told_to_the_land_gate() {
    let told = |out: &Output| stderr(out).lines().filter(|line| line.starts_with("charter-gate-unparsed:")).map(str::to_string).collect::<Vec<_>>();
    let none = Vec::<String>::new();
    let broken = format!("{USER_BAD}\n(defn torn [x]\n");
    let repo = repo_with_config(&format!("{CONFIG}{ONE_LAYER}"), &[("controllers/lib.hy", LIB), ("controllers/user.hy", USER_OK)]);
    assert_eq!(code(&repo.count()), 0);
    write(repo.root(), "controllers/user.hy", &broken);
    let after = repo.gate(&["controllers/user.hy"]);
    assert_eq!((code(&after), told(&after)), (2, vec!["charter-gate-unparsed: controllers/user.hy".to_string()]), "{}", describe(&after));

    std::fs::remove_file(repo.root().join("controllers/user.hy")).unwrap();
    let gone = repo.gate(&["controllers/user.hy"]);
    assert_eq!((code(&gone), told(&gone)), (0, none.clone()), "{}", describe(&gone));

    // The counts of the base before, said to be of the base whose file is broken: `count` does not count a tree it cannot read.
    let before = repo.base();
    write(repo.root(), "controllers/user.hy", &broken);
    git(repo.root(), &["commit", "-q", "-a", "-m", "broken base"]);
    let counts = std::fs::read_to_string(repo.counts()).unwrap().replace(&before, &repo.base());
    std::fs::write(repo.counts(), counts).unwrap();
    write(repo.root(), "controllers/user.hy", USER_BAD);
    let at_base = repo.gate(&["controllers/user.hy"]);
    assert_eq!((code(&at_base), told(&at_base)), (2, none), "{}", describe(&at_base));
}
