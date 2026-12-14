//! `git grep` over a commit of the comparison (the lines that hold a needle).

use std::process::{Command, Stdio};

use super::commit_tree::CommitTree;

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

/// The lines of the tree after the change that hold any of `needles` (`git grep -n -I -F` at the commit; empty when none; Err when git fails).
pub(crate) fn grep_lines(tree: &CommitTree, needles: &[String]) -> Result<Vec<GrepHit>, String> {
    let commit = tree.commit();
    let mut args: Vec<&str> = vec!["grep", "-I", "-F", "-n"];
    args.extend(needles.iter().flat_map(|needle| ["-e", needle.as_str()]));
    args.push(&commit.0);
    let output = Command::new("git").args(&args).current_dir(tree.repo()).stdin(Stdio::null()).output().map_err(|e| format!("cannot start git: {}", e))?;
    match output.status.code() {
        Some(0) => {}
        Some(1) => return Ok(Vec::new()),
        _ => return Err(format!("git grep failed: {}", String::from_utf8_lossy(&output.stderr).trim())),
    }
    let prefix = format!("{}:", commit.0);
    let text = String::from_utf8_lossy(&output.stdout).into_owned();
    Ok(text.lines().filter_map(|line| line.strip_prefix(&prefix)).filter_map(GrepHit::of).collect())
}
