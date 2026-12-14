//! `git grep` over a commit of the comparison (the lines that hold a needle).
//!
//! The needles go to git as one extended regular expression, each needle a literal (its signs escaped) and the needles its alternatives, so the tree is read
//! in one pass whatever their number. Given as a pattern each (`-F -e … -e …`), git looked for every needle again after each line that held one: a needle
//! held by many lines (the package of a module, a common word) made the run grow with the needles times those lines. The child runs with `LC_ALL=C`, so the
//! expression reads the bytes of each line as written, as a fixed string does.

use std::process::{Command, Stdio};

use super::CommitTree;

/// One line of the tree after the change that holds a needle.
pub(crate) struct GrepHit {
    pub(crate) path: String,
    pub(crate) line: usize,
    pub(crate) text: String,
}

impl GrepHit {
    /// The hit a `path:line:text` row of `git grep -n` is (None when the row has another shape).
    fn of(rest: &str) -> Option<GrepHit> {
        let (path, tail) = rest.split_once(':')?;
        let (line, text) = tail.split_once(':')?;
        Some(GrepHit { path: path.to_string(), line: line.parse().ok()?, text: text.to_string() })
    }
}

/// The signs of an extended regular expression, escaped in a needle so it is matched as written.
const SIGNS: &[char] = &['\\', '.', '[', ']', '(', ')', '*', '+', '?', '{', '}', '|', '^', '$'];

/// The extended regular expression that holds a line when the line holds any of `needles`: each needle once, as a literal alternative (an empty needle names
/// nothing and is left out; empty when no needle is left).
fn alternation(needles: &[String]) -> String {
    let literal = |needle: &String| needle.chars().fold(String::new(), |mut out, c| {
        if SIGNS.contains(&c) {
            out.push('\\');
        }
        out.push(c);
        out
    });
    let mut seen = std::collections::BTreeSet::new();
    needles.iter().filter(|needle| !needle.is_empty() && seen.insert(needle.as_str())).map(literal).collect::<Vec<_>>().join("|")
}

/// The lines of the tree after the change that hold any of `needles` (`git grep -n -I -E` at the commit with the needles as one alternation of literals;
/// empty when none, and without starting git when no needle names anything; Err when git cannot start or fails — never the hits of another way).
pub(crate) fn grep_lines(tree: &CommitTree, needles: &[String]) -> Result<Vec<GrepHit>, String> {
    let pattern = alternation(needles);
    if pattern.is_empty() {
        return Ok(Vec::new());
    }
    let commit = tree.commit();
    let args = ["grep", "-I", "-E", "-n", "-e", pattern.as_str(), commit.0.as_str()];
    let output =
        Command::new("git").args(args).env("LC_ALL", "C").current_dir(&tree.base.repo).stdin(Stdio::null()).output().map_err(|e| format!("cannot start git: {}", e))?;
    match output.status.code() {
        Some(0) => {}
        Some(1) => return Ok(Vec::new()),
        _ => return Err(format!("git grep failed: {}", String::from_utf8_lossy(&output.stderr).trim())),
    }
    let prefix = format!("{}:", commit.0);
    let text = String::from_utf8_lossy(&output.stdout).into_owned();
    Ok(text.lines().filter_map(|line| line.strip_prefix(&prefix)).filter_map(GrepHit::of).collect())
}

#[cfg(test)]
mod tests;
