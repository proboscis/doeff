//! `git grep` over the tree after the change at a commit: the lines that hold any of some needles, and the files that do.

use std::process::{Command, Stdio};

use super::{ChangedAt, ChangedTree};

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

impl ChangedTree<'_> {
    /// The lines of the tree after the change that hold any of `needles` (`git grep -n -I -F` at the commit; empty when none).
    pub(crate) fn grep_lines(&self, needles: &[String]) -> Result<Vec<GrepHit>, String> {
        let rows = self.grep_rows("-n", needles)?;
        Ok(rows.iter().filter_map(|row| GrepHit::of(row)).collect())
    }

    /// The paths of the files of the tree after the change that hold any of `needles` (`git grep -l -I -F` at the commit; empty when none).
    pub(crate) fn grep_files(&self, needles: &[String]) -> Result<Vec<String>, String> {
        self.grep_rows("-l", needles)
    }

    /// The rows `git grep -I -F <mode> -e <needle>…` prints at the commit, without the `<commit>:` each starts with (only a commit is searched).
    fn grep_rows(&self, mode: &str, needles: &[String]) -> Result<Vec<String>, String> {
        let ChangedAt::Commit(commit) = &self.at else {
            return Err("the tree after the change is searched only at a commit (--head)".to_string());
        };
        let mut args: Vec<&str> = vec!["grep", "-I", "-F", mode];
        args.extend(needles.iter().flat_map(|needle| ["-e", needle.as_str()]));
        args.push(&commit.0);
        let output = Command::new("git").args(&args).current_dir(&self.base.repo).stdin(Stdio::null()).output().map_err(|e| format!("cannot start git: {}", e))?;
        match output.status.code() {
            Some(0) => {}
            Some(1) => return Ok(Vec::new()),
            _ => return Err(format!("git grep failed: {}", String::from_utf8_lossy(&output.stderr).trim())),
        }
        let prefix = format!("{}:", commit.0);
        let text = String::from_utf8_lossy(&output.stdout).into_owned();
        Ok(text.lines().filter_map(|line| line.strip_prefix(&prefix)).map(str::to_string).collect())
    }
}
