//! `git grep` over a commit of the comparison (the lines that hold a needle, or the files that do).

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

/// The lines of the tree after the change that hold any of `needles` (`git grep -n -I -F` at the commit; empty when none).
pub(crate) fn grep_lines(tree: &CommitTree, needles: &[String]) -> Result<Vec<GrepHit>, String> {
    let rows = grep_rows(tree, GrepMode::Lines, needles)?;
    Ok(rows.iter().filter_map(|row| GrepHit::of(row)).collect())
}

/// The paths of the files of the tree after the change that hold any of `needles` (`git grep -l -I -F` at the commit; empty when none).
pub(crate) fn grep_files(tree: &CommitTree, needles: &[String]) -> Result<Vec<String>, String> {
    grep_rows(tree, GrepMode::Files, needles)
}

/// What `git grep` prints: the matching lines with their numbers, or only the paths of the matching files.
#[derive(Clone, Copy)]
enum GrepMode {
    Lines,
    Files,
}

impl GrepMode {
    /// The flag git takes for the mode.
    fn flag(self) -> &'static str {
        match self {
            GrepMode::Lines => "-n",
            GrepMode::Files => "-l",
        }
    }
}

/// The rows `git grep -I -F <mode> -e <needle>…` prints at the commit `tree`, without the `<commit>:` each starts with.
fn grep_rows(tree: &CommitTree, mode: GrepMode, needles: &[String]) -> Result<Vec<String>, String> {
    let commit = tree.commit();
    let mut args: Vec<&str> = vec!["grep", "-I", "-F", mode.flag()];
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
    Ok(text.lines().filter_map(|line| line.strip_prefix(&prefix)).map(str::to_string).collect())
}
