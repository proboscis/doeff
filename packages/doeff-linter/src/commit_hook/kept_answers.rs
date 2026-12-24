//! The answers of the child linter the commit hook keeps, and the keys they are kept under.
//!
//! A key names everything the answer depends on: the measured tree (git tree ids), the linter's build, the rules, the paths, and the contents of what the run reads outside
//! the tree. All of it is read from git and from the checkout, so a kept answer is looked up before the HEAD tree is prepared, and a hit never touches that tree.

use super::{git, touches_declaration, CommitHookOptions};
use crate::commit_baseline::CommitBaseline;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{SystemTime, UNIX_EPOCH};

/// Pure: the key of an answer -- the measured tree (its git tree id), the linter (its build), the rules, and what the run reads besides the tree (the tip
/// declarations laid on the HEAD tree, and outside_of). The same key answers the same, so it is not measured again: in a whole-repo comparison the HEAD
/// version of the next commit is the tree this commit stages.
pub fn answer_key(tree_id: &str, linter: &str, rules: &[String], overlay: &[(String, String)], outside: &[String]) -> String {
    use sha2::{Digest, Sha256};
    let mut rules: Vec<&String> = rules.iter().collect();
    rules.sort();
    let mut hasher = Sha256::new();
    for part in std::iter::once(tree_id.to_string())
        .chain(std::iter::once(linter.to_string()))
        .chain(rules.iter().map(|r| format!("rule {}", r)))
        .chain(overlay.iter().map(|(path, digest)| format!("overlay {} {}", path, digest)))
        .chain(outside.iter().map(|o| format!("outside {}", o)))
    {
        hasher.update(part.as_bytes());
        hasher.update([0u8]);
    }
    hasher.finalize().iter().map(|b| format!("{:02x}", b)).collect()
}

/// The build of the child linter (`--version`); a hand build (`+dirty`, `unknown`) adds the binary's size and mtime. None = cannot tell (answers are not kept).
pub(super) fn linter_identity(linter: &Path) -> Option<String> {
    let output = Command::new(linter).arg("--version").stdin(Stdio::null()).output().ok().filter(|o| o.status.success())?;
    let version = String::from_utf8_lossy(&output.stdout).trim().to_string();
    // The first line names the commit; the second (`inputs: <key>`) says `unknown` for any build the entry did not pass a key to, a clean one included.
    let commit_line = version.lines().next().unwrap_or("");
    if !commit_line.contains("dirty") && !commit_line.contains("unknown") {
        return Some(version);
    }
    let meta = std::fs::metadata(linter.canonicalize().ok()?).ok()?;
    let mtime = meta.modified().ok()?.duration_since(UNIX_EPOCH).ok()?.as_nanos();
    Some(format!("{} {} {}", version, meta.len(), mtime))
}

/// What the runs read besides the tree -- part of the answer key: the config's place and contents (the HEAD run reads the tip's file when HEAD has none), the contents of the
/// catalogs, and the dirs outside the root with the version of what is in them. Err names what has no version (an answer read from it is neither kept nor reused).
pub(super) fn outside_of(options: &CommitHookOptions) -> Result<Vec<String>, String> {
    let config = options.config.iter().map(|c| format!("config {} {}", c.strip_prefix(&options.root).unwrap_or(c).display(), file_digest(c)));
    let catalogs = options.world_catalogs.iter().map(|c| format!("catalog {} {}", c.display(), file_digest(c)));
    let roots = options.import_roots.iter().map(|d| format!("import-root {}", d.display()));
    Ok(config.chain(catalogs).chain(roots).chain(versions_of(&options.import_roots)?).collect())
}

/// The versions of the dirs outside the root: for a dir of a git checkout, the checkout's HEAD (Err when a tracked file under the dir has uncommitted changes); for a
/// site-packages dir, its mtime (installing or removing a package changes it). Err for any other dir.
fn versions_of(dirs: &[PathBuf]) -> Result<Vec<String>, String> {
    let mut versions = Vec::new();
    let mut checkouts: BTreeMap<&Path, Vec<&PathBuf>> = BTreeMap::new();
    for dir in dirs {
        if dir.components().any(|part| part == Component::Normal("site-packages".as_ref())) {
            let changed = std::fs::metadata(dir).and_then(|meta| meta.modified()).map_err(|e| format!("cannot read {}: {}", dir.display(), e))?;
            versions.push(format!("installed {} {:?}", dir.display(), changed));
        } else {
            let top = dir.ancestors().find(|at| at.join(".git").exists()).ok_or_else(|| format!("{} is outside the repo and not in a git checkout", dir.display()))?;
            checkouts.entry(top).or_default().push(dir);
        }
    }
    for (top, dirs) in checkouts {
        let changed = git_elsewhere(top, &["--no-optional-locks", "--literal-pathspecs", "status", "--porcelain", "--untracked-files=no", "--"], &dirs)?;
        if !changed.is_empty() {
            return Err(format!("{} has uncommitted changes", top.display()));
        }
        versions.push(format!("checkout {} {}", top.display(), git_elsewhere(top, &["rev-parse", "HEAD"], &[])?));
    }
    Ok(versions)
}

/// Fires git at another repo's checkout. Env `GIT_*` is removed: git runs the hook with the committing repo's GIT_DIR and GIT_INDEX_FILE, which would win over the current dir.
fn git_elsewhere(top: &Path, args: &[&str], paths: &[&PathBuf]) -> Result<String, String> {
    let mut command = Command::new("git");
    for (name, _) in std::env::vars_os().filter(|(name, _)| name.to_string_lossy().starts_with("GIT_")) {
        command.env_remove(name);
    }
    let output = command.args(args).args(paths).current_dir(top).stdin(Stdio::null()).output().map_err(|e| format!("cannot start git: {}", e))?;
    if !output.status.success() {
        return Err(format!("cannot tell the version of {}: {}", top.display(), String::from_utf8_lossy(&output.stderr).trim()));
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
}

/// Reads a kept answer. None if absent, unreadable, or not a report (no list of violations -- read as an answer it would pass every hit), so the run measures again.
pub(super) fn read_answer(answers: &Path, key: &str) -> Option<Value> {
    let bytes = std::fs::read(answers.join(format!("{}.json", key))).ok()?;
    serde_json::from_slice(&bytes).ok().filter(|report: &Value| report["violations"].is_array())
}

/// Keeps an answer -- placed by rename, and the oldest beyond `limit` removed. A failure to keep only loses the reuse.
pub(super) fn keep_answer(answers: &Path, key: &str, report: &Value, limit: usize) {
    if std::fs::create_dir_all(answers).is_err() {
        return;
    }
    let partial = answers.join(format!("{}.partial-{}", key, std::process::id()));
    if std::fs::write(&partial, report.to_string()).is_err() || std::fs::rename(&partial, answers.join(format!("{}.json", key))).is_err() {
        let _ = std::fs::remove_file(&partial);
        return;
    }
    let Ok(entries) = std::fs::read_dir(answers) else { return };
    let mut kept: Vec<(SystemTime, PathBuf)> = entries
        .flatten()
        .filter(|e| e.path().extension().is_some_and(|x| x == "json"))
        .filter_map(|e| Some((e.metadata().ok()?.modified().ok()?, e.path())))
        .collect();
    kept.sort();
    let surplus = kept.len().saturating_sub(limit);
    for (_, path) in kept.into_iter().take(surplus) {
        let _ = std::fs::remove_file(path);
    }
}

/// The keys of the two answers of the staged run (the rules decided by one file, on the HEAD version and on the staged files).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct QuickKeys {
    pub(super) head: String,
    /// Err names why the working tree is not the stage.
    pub(super) tip: Result<String, String>,
}

/// The keys of the staged run's answers. Err names what cannot be told (the run measures and keeps nothing). The tip child reads the working tree, so its key is the
/// stage only while the staged files and the declarations (config, architecture fragments, registry) in the working tree are what is staged; the contents of the other
/// files with unstaged changes are part of the key.
pub(super) fn quick_keys(options: &CommitHookOptions, baseline: &CommitBaseline, staged: &[String], rules: &[String], head_paths: &[String], paths: &[String]) -> Result<QuickKeys, String> {
    let root = &options.root;
    let identity = linter_identity(&options.linter).ok_or("cannot tell the linter's build")?;
    let tree_of = |what: &[&str]| git(root, what).map(|out| String::from_utf8_lossy(&out).trim().to_string());
    let head_tree = tree_of(&["rev-parse", &format!("{}^{{tree}}", baseline.rev())])?;
    let overlay: Vec<(String, String)> = options.overlay.iter().map(|rel| (rel.clone(), file_digest(&root.join(rel)))).collect();
    let listed = |side: &str, list: &[String]| list.iter().map(|p| format!("{} path {}", side, p)).collect::<Vec<_>>();
    let common: Vec<String> = outside_of(options)?.into_iter().chain(listed("head", head_paths)).collect();
    let tip = || -> Result<String, String> {
        let unstaged = split_nul(&git(root, &["diff", "--name-only", "--relative", "-z"])?);
        let config = options.config.as_ref().and_then(|c| c.strip_prefix(root).ok()).map(|r| r.to_string_lossy().into_owned());
        let watched = paths.iter().chain(config.as_ref()).chain(&options.declarations.files).chain(&options.declarations.dirs);
        let untracked = untracked_under(root, watched)?;
        let read = |p: &String| paths.contains(p) || config.as_ref() == Some(p) || touches_declaration(std::slice::from_ref(p), &options.declarations);
        if let Some(path) = unstaged.iter().chain(&untracked).find(|p| read(p)) {
            return Err(format!("{} in the working tree differs from the stage", path));
        }
        let stage_tree = tree_of(&["write-tree"])?;
        let tip_root = root.canonicalize().unwrap_or_else(|_| root.clone());
        let outside: Vec<String> = common
            .iter()
            .cloned()
            .chain(std::iter::once(format!("root {}", tip_root.display())))
            .chain(listed("stage", paths))
            .chain(staged.iter().map(|p| format!("staged {}", p)))
            .chain(unstaged.iter().map(|p| format!("unstaged {} {}", p, file_digest(&root.join(p)))))
            .collect();
        Ok(answer_key(&format!("quick stage {} on {}", stage_tree, head_tree), &identity, rules, &overlay, &outside))
    };
    Ok(QuickKeys { head: answer_key(&format!("quick head {}", head_tree), &identity, rules, &overlay, &common), tip: tip() })
}

/// The untracked files at or under the watched paths (from the root; a glob is watched from the dir before its first `*`). Only those places are walked: walking the
/// whole working tree of agora-controllers cost 1.1 CPU seconds a run, and what it found elsewhere was not looked at.
fn untracked_under<'a>(root: &Path, watched: impl Iterator<Item = &'a String>) -> Result<Vec<String>, String> {
    let places: BTreeSet<&str> = watched.map(|path| watched_place(path)).filter(|place| !place.starts_with("../") && !place.starts_with('/')).collect();
    if places.is_empty() {
        return Ok(Vec::new());
    }
    let args: Vec<&str> = ["--literal-pathspecs", "ls-files", "-z", "--others", "--exclude-standard", "--"].into_iter().chain(places).collect();
    Ok(split_nul(&git(root, &args)?))
}

/// Pure: the path itself, or for a glob the dir before its first `*` (`.` when the first part has one).
fn watched_place(path: &str) -> &str {
    match path.find('*') {
        None => path,
        Some(star) => path[..star].rfind('/').map_or(".", |slash| &path[..slash]),
    }
}

/// Which of `candidates` (from the root, `prefix` below the working tree's root) are files of the commit, as `is_file` would answer in a written tree: links are followed
/// inside the commit. None when git alone cannot tell (a link that leaves the commit or loops, a line break in a name) -- the caller asks the written tree.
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

/// The SHA-256 of a file's bytes (empty if it cannot be read).
pub(super) fn file_digest(path: &Path) -> String {
    use sha2::{Digest, Sha256};
    std::fs::read(path).map(|b| Sha256::digest(&b).iter().map(|x| format!("{:02x}", x)).collect::<String>()).unwrap_or_default()
}

/// The NUL-separated paths git printed.
fn split_nul(out: &[u8]) -> Vec<String> {
    out.split(|b| *b == 0).filter(|p| !p.is_empty()).map(|p| String::from_utf8_lossy(p).into_owned()).collect()
}

/// The report kept under key (one line in notes: the answer was reused and no file linted), else measured and kept (at most the given number of answers in the dir).
/// No answers dir or key = measured, nothing kept.
pub(super) fn kept_or_measured<E>(
    answers: Option<(&Path, usize)>,
    key: Option<&str>,
    notes: &mut Vec<String>,
    what: &str,
    files: usize,
    measure: impl FnOnce() -> Result<Value, E>,
) -> Result<Value, E> {
    let kept = answers.zip(key);
    if let Some(report) = kept.and_then(|((dir, _), key)| read_answer(dir, key)) {
        notes.push(format!("reused the kept answer of {} ({} file(s), 0 linted again)", what, files));
        return Ok(report);
    }
    let report = measure()?;
    if let Some(((dir, limit), key)) = kept {
        keep_answer(dir, key, &report, limit);
    }
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A glob is watched from the dir before its first `*`, so a new file it would match is still seen.
    #[test]
    fn a_glob_is_watched_from_the_dir_before_its_first_star() {
        assert_eq!(watched_place("pyproject.toml"), "pyproject.toml");
        assert_eq!(watched_place("architecture/*.hy"), "architecture");
        assert_eq!(watched_place("a/b*/c.hy"), "a");
        assert_eq!(watched_place("*.hy"), ".");
    }
}
