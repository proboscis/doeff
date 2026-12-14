//! The bounds of `grep_lines`: each needle matched as written whatever its signs, a line hit once however many needles it holds, an empty needle holding
//! nothing, no git without a needle, a failed git as an error.

use std::path::Path;
use std::process::Command;

use super::grep_lines;
use crate::git::BaseTree;

/// Runs one git command in `dir`, failing the test when git exits non-zero.
fn git(dir: &Path, args: &[&str]) {
    let output = Command::new("git").args(args).current_dir(dir).output().unwrap();
    assert!(output.status.success(), "git {:?}: {}", args, String::from_utf8_lossy(&output.stderr));
}

/// A repo of one commit with `notes.txt` = `text`.
fn repo(text: &str) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    git(root, &["init", "-q", "-b", "main"]);
    git(root, &["config", "user.email", "t@example.com"]);
    git(root, &["config", "user.name", "t"]);
    std::fs::write(root.join("notes.txt"), text).unwrap();
    git(root, &["add", "-A"]);
    git(root, &["commit", "-q", "-m", "one"]);
    dir
}

/// Turns the needle literals into the owned list `grep_lines` takes.
fn words(needles: &[&str]) -> Vec<String> {
    needles.iter().map(|n| n.to_string()).collect()
}

/// The hits of `needles` in a repo whose `notes.txt` is `text`, as `path:line`.
fn hits(text: &str, needles: &[&str]) -> Result<Vec<String>, String> {
    let dir = repo(text);
    let base = BaseTree::open(dir.path(), "HEAD").unwrap();
    grep_lines(&base.as_commit(), &words(needles)).map(|hits| hits.iter().map(|h| format!("{}:{}", h.path, h.line)).collect())
}

/// Pins that a needle with any sign of a regular expression holds only the lines that hold it as written (not the lines its signs would match as an
/// expression), that a needle given twice hits its line once, and that an empty needle among them does not hit every line.
#[test]
fn every_sign_of_a_needle_is_matched_as_written_and_a_repeated_or_empty_needle_adds_no_hit() {
    let as_written = ["a.b", "c+", "d*e", "f?g", "(h)", "[ij]", "k{2}", "l|m", "^n", "o$", r"p\q"];
    // Each line below holds no needle as written but is matched by one of them read as an expression (`a.b` by aXb, `d*e` by dde, `^n` by n, …).
    let as_expression = ["aXb", "cc", "dde", "g", "h", "i", "kk", "m", "n", "o", "pq"];
    let text: String = as_written.iter().chain(&as_expression).map(|line| format!("{}\n", line)).collect();
    let mut needles = vec!["", "a.b"];
    needles.extend(as_written);
    needles.push("");
    let expected: Vec<String> = (1..=as_written.len()).map(|line| format!("notes.txt:{}", line)).collect();
    assert_eq!(hits(&text, &needles).unwrap(), expected);
    assert_eq!(hits(&text, &["", ""]).unwrap(), Vec::<String>::new());
}

/// Pins that a line holding a needle as written is a hit.
#[test]
fn a_line_is_a_hit_when_it_holds_a_needle_as_written() {
    let text = "a.b here\naXb not\nask x?+ once\nnothing\n";
    assert_eq!(hits(text, &["a.b", "x?+"]).unwrap(), ["notes.txt:1", "notes.txt:3"]);
}

/// Pins that a tree with no line holding a needle gives no hit.
#[test]
fn no_line_holding_a_needle_is_no_hit() {
    assert_eq!(hits("one\ntwo\n", &["zzz"]).unwrap(), Vec::<String>::new());
}

/// Pins that an empty needle matches no line.
#[test]
fn an_empty_needle_holds_no_line() {
    assert_eq!(hits("one\ntwo\n", &["", "zzz"]).unwrap(), Vec::<String>::new());
}

/// Pins the edge cases of `grep_lines` where git is not started or fails.
#[test]
fn without_a_needle_git_is_not_started_and_a_failed_git_is_an_error() {
    let dir = repo("one\n");
    let base = BaseTree::open(dir.path(), "HEAD").unwrap();
    // With the repo gone, any git started fails: no needle reads nothing, a needle reads an error (not an empty answer).
    std::fs::remove_dir_all(dir.path().join(".git")).unwrap();
    assert_eq!(grep_lines(&base.as_commit(), &[]).map(|h| h.len()), Ok(0));
    assert_eq!(grep_lines(&base.as_commit(), &words(&[""])).map(|h| h.len()), Ok(0));
    let failed = grep_lines(&base.as_commit(), &words(&["one"])).map(|h| h.len());
    assert!(failed.as_ref().is_err_and(|reason| reason.starts_with("git grep failed")), "{:?}", failed);
}
