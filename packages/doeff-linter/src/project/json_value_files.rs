//! The files DOEFF120 reads.

use std::path::{Path, PathBuf};

use walkdir::WalkDir;

use super::facts::language_of;
use super::named_walk;
use super::paths::relative_path;
use super::source_files::SourceFile;

/// Dirs not descended into in the DOEFF120 population (hidden dirs starting with `.` are also not descended into — `.venv`, `.git`, `.worktrees` ...).
const JSON_VALUE_SKIPPED_DIRS: &[&str] = &["node_modules", "target", "__pycache__", "venv", "site-packages"];

/// Whether a directory name is descended into when collecting the DOEFF120 population (neither hidden nor in `JSON_VALUE_SKIPPED_DIRS`).
pub(super) fn is_json_value_dir(name: &str) -> bool {
    !(name.starts_with('.') || JSON_VALUE_SKIPPED_DIRS.contains(&name))
}

/// Whether a file is in the DOEFF120 population — a Hy or Python file not under a hidden dir or `JSON_VALUE_SKIPPED_DIRS`.
pub(super) fn is_json_value_file(rel: &str) -> bool {
    let parts: Vec<&str> = rel.split('/').collect();
    let dirs = &parts[..parts.len().saturating_sub(1)];
    language_of(Path::new(rel)).is_some() && dirs.iter().all(|dir| is_json_value_dir(dir))
}

/// The DOEFF120 population (all the repo's Hy and Python files — in path order). If paths are named (`focus`), only the ones under them, pruning excluded dirs before opening them.
pub(super) fn collect_json_value_files(root: &Path, focus: Option<&[PathBuf]>) -> Vec<SourceFile> {
    let walker = named_walk::starts(root, focus, is_json_value_dir).into_iter().flat_map(|start| {
        WalkDir::new(start).follow_links(false).into_iter().filter_entry(|entry| {
            entry.depth() == 0 || !entry.file_type().is_dir() || is_json_value_dir(&entry.file_name().to_string_lossy())
        })
    });
    let mut files: Vec<SourceFile> = walker
        .filter_map(Result::ok)
        .filter(|entry| entry.file_type().is_file())
        .filter_map(|entry| {
            let path = entry.into_path();
            let rel = relative_path(root, &path)?;
            let language = language_of(&path)?;
            is_json_value_file(&rel).then_some(SourceFile { rel, path, language })
        })
        .collect();
    files.sort_by(|a, b| a.rel.cmp(&b.rel));
    files
}
