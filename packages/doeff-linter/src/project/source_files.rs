//! Walks the source files (Python and Hy) under a dir with the waits to open dirs and to read files overlapped.
//!
//! Opening the dirs one after another waits once per dir where a dir comes from a slow place: in a new working tree on a remote disk, a one-file commit hook waited 226.8 s with the machine's CPU
//! idle, in walks that used 0.4 s of CPU.

use super::hy_files::{walk_reading_with, WalkRules};
use super::{language_of, Language};
use std::path::{Path, PathBuf};

/// Every dir is descended into: the callers leave files out by their path from the root.
const EVERY_DIR: WalkRules = WalkRules { descend: |_| true, take: is_source };

/// Dirs of generated output, not walked by `outside_hidden_and_generated`.
pub(super) const GENERATED_DIRS: &[&str] = &["node_modules", "target", "__pycache__", "venv", "site-packages"];

const HIDDEN_AND_GENERATED_LEFT_OUT: WalkRules = WalkRules { descend: |name| !(name.starts_with('.') || GENERATED_DIRS.contains(&name)), take: is_source };

/// Whether a file with this extension is a source file.
fn is_source(extension: &str) -> bool {
    language_of_extension(extension).is_some()
}

/// The language of a source file by its extension, None for a file no rule reads.
pub(super) fn language_of_extension(extension: &str) -> Option<Language> {
    match extension {
        "py" => Some(Language::Python),
        "hy" | "hyk" | "hyp" => Some(Language::Hy),
        _ => None,
    }
}

/// The source files under `dir` in path order (just the file if `dir` is one, none if it does not exist).
pub(super) fn under(dir: &Path) -> Vec<PathBuf> {
    under_reading(dir, |_| ()).into_iter().map(|(path, ())| path).collect()
}

/// `under` with what `read` gives for each file, applied during the walk so that the waits of both overlap.
pub(super) fn under_reading<R: Send>(dir: &Path, read: impl Fn(&Path) -> R + Sync) -> Vec<(PathBuf, R)> {
    walked(dir, &EVERY_DIR, &read)
}

/// The source files under `root` in path order, without those in hidden dirs or generated output (just the file if `root` is one, whatever its dirs).
pub(super) fn outside_hidden_and_generated(root: &Path) -> Vec<PathBuf> {
    walked(root, &HIDDEN_AND_GENERATED_LEFT_OUT, &|_: &Path| ()).into_iter().map(|(path, ())| path).collect()
}

/// The walk of `start` under `rules` with what `read` gives for each file; a `start` that is a source file gives only itself (a named run starts a walk at a named file).
fn walked<R: Send>(start: &Path, rules: &WalkRules, read: &(impl Fn(&Path) -> R + Sync)) -> Vec<(PathBuf, R)> {
    if std::fs::symlink_metadata(start).is_ok_and(|meta| meta.is_file()) {
        return if language_of(start).is_some() { vec![(start.to_path_buf(), read(start))] } else { Vec::new() };
    }
    walk_reading_with(start, rules, read).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    fn tree(files: &[&str]) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        for rel in files {
            let path = dir.path().join(rel);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, "").unwrap();
        }
        dir
    }

    fn shown(root: &Path, paths: Vec<PathBuf>) -> Vec<String> {
        paths.iter().map(|path| path.strip_prefix(root).unwrap().to_string_lossy().into_owned()).collect()
    }

    #[test]
    fn source_files_are_listed_with_or_without_hidden_and_generated_dirs() {
        let dir = tree(&["b/two.hy", "a/one.py", "a/note.txt", "a/plain", ".hidden/h.py", "a/target/t.hyk", "top.hyp"]);
        let root = dir.path();
        assert_eq!(shown(root, under(root)), [".hidden/h.py", "a/one.py", "a/target/t.hyk", "b/two.hy", "top.hyp"]);
        assert_eq!(shown(root, outside_hidden_and_generated(root)), ["a/one.py", "b/two.hy", "top.hyp"]);
    }

    #[test]
    fn a_file_is_its_own_listing_and_a_missing_place_has_none() {
        let dir = tree(&["a/one.py", "a/note.txt"]);
        let root = dir.path();
        assert_eq!(under(&root.join("a/one.py")), [root.join("a/one.py")]);
        assert_eq!(under(&root.join("a/note.txt")), Vec::<PathBuf>::new());
        assert_eq!(under(&root.join("missing")), Vec::<PathBuf>::new());
    }

    /// A read that waits without the CPU (the wait of a disk served by another process, which counts no block read for this one) is overlapped beyond the few threads a walk starts with.
    #[test]
    fn the_waits_of_reads_served_by_another_process_overlap() {
        let files: Vec<String> = (0..96).map(|n| format!("d{}/f{n}.py", n % 12)).collect();
        let dir = tree(&files.iter().map(String::as_str).collect::<Vec<_>>());
        let (now, peak) = (AtomicUsize::new(0), AtomicUsize::new(0));
        let read = under_reading(dir.path(), |_| {
            peak.fetch_max(now.fetch_add(1, Ordering::SeqCst) + 1, Ordering::SeqCst);
            std::thread::sleep(Duration::from_millis(20));
            now.fetch_sub(1, Ordering::SeqCst);
        });
        assert_eq!(read.len(), files.len());
        assert!(peak.load(Ordering::SeqCst) > 8, "{} reads at once", peak.load(Ordering::SeqCst));
    }
}
