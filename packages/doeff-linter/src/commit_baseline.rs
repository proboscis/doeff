//! What the commit hook compares the staged change from -- the single place that decides it. The staged paths, the version measured as the baseline, the kept answers, the
//! whole-repo comparison, the report and `doeff-linter commit-baseline` all read the one value decided here.
//!
//! A merge commit of main into a branch (MERGE_HEAD is one commit that is an ancestor of origin/main) is compared from that commit, so what main already has is not counted as
//! new. Everything else (a plain commit, a merge of another branch, an octopus merge, an unreadable MERGE_HEAD, no origin/main) is compared from HEAD as before.

use serde_json::Value;
use std::path::Path;
use std::process::{Command, Stdio};

/// What the staged change is compared from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CommitBaseline {
    Head,
    MainMerge(String),
}

impl CommitBaseline {
    /// The rev the baseline tree is made from (`HEAD`, or the merged commit's sha).
    pub fn rev(&self) -> &str {
        match self {
            CommitBaseline::Head => "HEAD",
            CommitBaseline::MainMerge(sha) => sha,
        }
    }

    /// The baseline as the report and the read-only answer write it: `{"kind": "head" | "main_merge", "rev": "HEAD" | <the merged commit's sha>}`.
    pub fn to_json(&self) -> Value {
        match self {
            CommitBaseline::Head => serde_json::json!({ "kind": "head", "rev": "HEAD" }),
            CommitBaseline::MainMerge(sha) => serde_json::json!({ "kind": "main_merge", "rev": sha }),
        }
    }

    /// The rev to add to `git diff --cached` (None = git's own default, HEAD -- which also works for the first commit, where HEAD does not exist).
    fn diff_rev(&self) -> Option<&str> {
        match self {
            CommitBaseline::Head => None,
            CommitBaseline::MainMerge(sha) => Some(sha),
        }
    }
}

/// Whether the one merged commit is an ancestor of origin/main.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OnMain {
    Yes,
    No,
    /// git could not tell (for example there is no origin/main).
    Unknown,
}

/// Pure: decides the baseline from the commits MERGE_HEAD names (the lines of its file) and whether the one commit is on origin/main. The second of the pair is the one line
/// saying why a merge in progress is still compared from HEAD (None when nothing is merging, or the merge is compared from its merged commit).
pub fn classify_baseline(merge_heads: &[String], on_main: OnMain) -> (CommitBaseline, Option<String>) {
    match (merge_heads, on_main) {
        ([], _) => (CommitBaseline::Head, None),
        ([one], OnMain::Yes) => (CommitBaseline::MainMerge(one.clone()), None),
        ([_], OnMain::No) => (CommitBaseline::Head, Some("the merged commit is not on origin/main — comparing from HEAD".to_string())),
        ([_], OnMain::Unknown) => (CommitBaseline::Head, Some("cannot tell whether the merged commit is on origin/main (no origin/main?) — comparing from HEAD".to_string())),
        (many, _) => (CommitBaseline::Head, Some(format!("MERGE_HEAD names {} commits (an octopus merge) — comparing from HEAD", many.len()))),
    }
}

/// Reads the baseline of the commit in progress: the lines of the MERGE_HEAD file (`git rev-parse --git-path MERGE_HEAD`) and `git merge-base --is-ancestor <sha> origin/main`.
pub fn baseline_of(root: &Path) -> (CommitBaseline, Option<String>) {
    let merge_heads = crate::commit_hook::git(root, &["rev-parse", "--git-path", "MERGE_HEAD"])
        .ok()
        .map(|out| root.join(String::from_utf8_lossy(&out).trim()))
        .and_then(|file| std::fs::read_to_string(file).ok())
        .map(|text| text.lines().map(str::trim).filter(|l| !l.is_empty()).map(str::to_string).collect::<Vec<String>>())
        .unwrap_or_default();
    let on_main = match merge_heads.as_slice() {
        [one] => ancestor_of_origin_main(root, one),
        _ => OnMain::Unknown,
    };
    classify_baseline(&merge_heads, on_main)
}

/// `git merge-base --is-ancestor <sha> origin/main` -- exit code 0 is yes, 1 is no, anything else (no origin/main, an unknown commit) is unknown.
fn ancestor_of_origin_main(root: &Path, sha: &str) -> OnMain {
    let status = Command::new("git").args(["merge-base", "--is-ancestor", sha, "origin/main"]).current_dir(root).stdin(Stdio::null()).stderr(Stdio::null()).status();
    match status.ok().and_then(|status| status.code()) {
        Some(0) => OnMain::Yes,
        Some(1) => OnMain::No,
        _ => OnMain::Unknown,
    }
}

/// Staged paths (`git diff --cached --name-only --relative --diff-filter=ACMRD -z` from the baseline -- relative to the root; paths outside the root are not included).
pub(crate) fn staged_paths(root: &Path, baseline: &CommitBaseline) -> Result<Vec<String>, String> {
    let mut args = vec!["diff", "--cached", "--name-only", "--relative", "--diff-filter=ACMRD", "-z"];
    args.extend(baseline.diff_rev());
    let out = crate::commit_hook::git(root, &args)?;
    Ok(out.split(|b| *b == 0).filter(|n| !n.is_empty()).map(|n| String::from_utf8_lossy(n).into_owned()).collect())
}

/// Paths deleted by the stage (including the old side of a rename -- the D of `--no-renames`). So that the HEAD side of the count of major warnings also counts the HEAD version of moved or deleted
/// files (otherwise a move that does not increase warnings would look like an increase).
pub(crate) fn removed_paths(root: &Path, baseline: &CommitBaseline) -> Result<Vec<String>, String> {
    let mut args = vec!["diff", "--cached", "--name-only", "--relative", "--no-renames", "--diff-filter=D", "-z"];
    args.extend(baseline.diff_rev());
    let out = crate::commit_hook::git(root, &args)?;
    Ok(out.split(|b| *b == 0).filter(|n| !n.is_empty()).map(|n| String::from_utf8_lossy(n).into_owned()).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The baseline is the merged commit only for one commit that is on origin/main; every other merge in progress is compared from HEAD and says why.
    #[test]
    fn commit_hook_baseline_is_the_merged_commit_only_for_one_commit_on_origin_main() {
        let one = vec!["a1".to_string()];
        let two = vec!["a1".to_string(), "b2".to_string()];
        assert_eq!(classify_baseline(&[], OnMain::Unknown), (CommitBaseline::Head, None));
        assert_eq!(classify_baseline(&[], OnMain::Yes), (CommitBaseline::Head, None));
        assert_eq!(classify_baseline(&one, OnMain::Yes), (CommitBaseline::MainMerge("a1".to_string()), None));
        let (not_on_main, why) = classify_baseline(&one, OnMain::No);
        assert_eq!(not_on_main, CommitBaseline::Head);
        assert!(why.unwrap().contains("not on origin/main — comparing from HEAD"));
        let (unknown, why) = classify_baseline(&one, OnMain::Unknown);
        assert_eq!(unknown, CommitBaseline::Head);
        assert!(why.unwrap().contains("comparing from HEAD"));
        let (octopus, why) = classify_baseline(&two, OnMain::Yes);
        assert_eq!(octopus, CommitBaseline::Head);
        assert!(why.unwrap().contains("2 commits (an octopus merge) — comparing from HEAD"));
        assert_eq!(CommitBaseline::Head.rev(), "HEAD");
        assert_eq!(CommitBaseline::MainMerge("a1".to_string()).rev(), "a1");
    }
}
