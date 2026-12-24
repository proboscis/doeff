//! Asks git which paths are files of a commit, without writing the commit's tree.

use std::collections::BTreeSet;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

/// Returns the `candidates` that are files of the commit `sha`, None when git alone cannot tell, or git's failure as Err.
///
/// The answer is that of `is_file` in a written tree: links are followed inside the commit. Git cannot tell for a link that leaves the commit or loops, nor for a name with a line
/// break. Candidates are from the root, which is `prefix` below the working tree's root.
pub(super) fn files_of_commit(root: &Path, sha: &str, prefix: &str, candidates: &BTreeSet<String>) -> Result<Option<Vec<String>>, String> {
    if candidates.is_empty() {
        return Ok(Some(Vec::new()));
    }
    if candidates.iter().any(|path| path.contains('\n')) {
        return Ok(None);
    }
    let asked: String = candidates.iter().map(|path| format!("{}:{}{}\n", sha, prefix, path)).collect();
    let mut child = Command::new("git")
        .args(["cat-file", "--batch-check=%(objecttype)", "--follow-symlinks"])
        .current_dir(root)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .map_err(|e| format!("cannot start git: {}", e))?;
    let mut input = child.stdin.take().ok_or("cannot write to git cat-file")?;
    // Written beside the reading, so neither pipe fills while the other waits.
    let writer = std::thread::spawn(move || input.write_all(asked.as_bytes()));
    let output = child.wait_with_output().map_err(|e| format!("cannot wait for git cat-file: {}", e))?;
    let written = writer.join().is_ok_and(|result| result.is_ok());
    if !output.status.success() || !written {
        return Err(format!("git cat-file failed ({})", output.status));
    }
    let is_file: Option<Vec<bool>> = String::from_utf8_lossy(&output.stdout)
        .lines()
        .map(|line| match line {
            "blob" => Some(true),
            "tree" | "commit" => Some(false),
            missing if missing.ends_with(" missing") => Some(false),
            _ => None,
        })
        .collect();
    Ok(is_file
        .filter(|answers| answers.len() == candidates.len())
        .map(|answers| candidates.iter().zip(answers).filter(|(_, is_file)| *is_file).map(|(path, _)| path.clone()).collect()))
}
