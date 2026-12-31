//! Writes named files of a commit from their blobs, without reading the commit's trees.

use super::object_batch::ask_objects;
use std::io::{BufRead, BufReader};
use std::path::Path;

/// Writes `files` (path below `dest`, and its entry `<mode> <type> <object>` in the commit's listing) into the existing dir `dest`, or says which one could not be written as Err.
///
/// `git archive <sha> -- <paths>` reads the tree object of every dir of the commit each time it starts, however few paths it is given: 115 files of agora-controllers took 6,591 objects, and 4,116
/// files in 9 runs took 62,759. In a working tree whose objects are not at hand (a remote disk read for the first time) that was 90 s. The listing already names each file's blob, so only the blobs
/// are read (3,664 for the same 4,116 files). The contents are those git stores: no attribute of the repo (line ends, export-subst) is applied. A submodule becomes an empty dir, as in the archive.
pub(super) fn write_files(root: &Path, files: &[(&str, &str)], dest: &Path) -> Result<(), String> {
    let files: Vec<File> = files.iter().map(|(path, entry)| File::of(path, entry)).collect::<Result<_, _>>()?;
    let (blobs, submodules): (Vec<File>, Vec<File>) = files.into_iter().partition(|file| file.kind != Kind::Submodule);
    for submodule in &submodules {
        submodule.place(dest, &[])?;
    }
    if blobs.is_empty() {
        return Ok(());
    }
    let asked: String = blobs.iter().map(|file| format!("{}\n", file.object)).collect();
    ask_objects(root, &["--batch"], asked, |output| {
        let mut answers = BufReader::new(output);
        // The answers come in the order asked.
        blobs.iter().try_for_each(|file| {
            let contents = next_blob(&mut answers, file.object).map_err(|reason| format!("cannot read {} of the commit: {}", file.path, reason))?;
            file.place(dest, &contents)
        })
    })
}

/// What an entry of a commit's listing is (git writes no other mode for a file).
#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Plain,
    Program,
    /// A symbolic link, whose blob is the link's target.
    Link,
    Submodule,
}

impl Kind {
    /// Pure: the kind git's `mode` names (100664 is the plain file of old repos), None for a mode that is not a file's.
    fn of(mode: &str) -> Option<Self> {
        match mode {
            "100644" | "100664" => Some(Kind::Plain),
            "100755" => Some(Kind::Program),
            "120000" => Some(Kind::Link),
            "160000" => Some(Kind::Submodule),
            _ => None,
        }
    }
}

/// One file of the commit's listing.
struct File<'a> {
    path: &'a str,
    kind: Kind,
    object: &'a str,
}

impl<'a> File<'a> {
    /// Pure: reads the entry `<mode> <type> <object>` of `path`, Err when it is of another form or its mode is not a file's.
    fn of(path: &'a str, entry: &'a str) -> Result<Self, String> {
        let fields: Vec<&str> = entry.split(' ').collect();
        match fields[..] {
            [mode, _, object] => Kind::of(mode).map(|kind| File { path, kind, object }),
            _ => None,
        }
        .ok_or_else(|| format!("cannot read the listing of {}: {}", path, entry))
    }

    /// Writes this file with `contents` below `dest`, where nothing is, making the dirs above it, or says why it cannot as Err. A submodule is an empty dir.
    fn place(&self, dest: &Path, contents: &[u8]) -> Result<(), String> {
        let path = dest.join(self.path);
        let write = || {
            path.parent().map_or(Ok(()), std::fs::create_dir_all)?;
            match self.kind {
                Kind::Plain => std::fs::write(&path, contents),
                Kind::Program => std::fs::write(&path, contents).and_then(|()| make_program(&path)),
                Kind::Link => make_link(contents, &path),
                Kind::Submodule => std::fs::create_dir_all(&path),
            }
        };
        write().map_err(|e| format!("cannot write {}: {}", path.display(), e))
    }
}

/// Reads one answer (`<object> blob <size>`, the contents, a line break), or git's words for an object it cannot give as Err.
fn next_blob(answers: &mut impl BufRead, object: &str) -> Result<Vec<u8>, String> {
    let mut header = String::new();
    answers.read_line(&mut header).map_err(|e| e.to_string())?;
    let size = header.trim_end().strip_prefix(object).and_then(|rest| rest.strip_prefix(" blob ")).and_then(|size| size.parse::<usize>().ok());
    let size = size.ok_or_else(|| format!("git answered {:?}", header.trim_end()))?;
    let mut contents = vec![0; size + 1];
    answers.read_exact(&mut contents).map_err(|e| e.to_string())?;
    contents.pop();
    Ok(contents)
}

/// Sets the permissions of the file at `path` to 755, or returns the failure of the file system as Err.
#[cfg(unix)]
fn make_program(path: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755))
}

/// Returns Ok with the file at `path` left as it was written: this platform keeps no mark of a program on a file.
#[cfg(not(unix))]
fn make_program(_path: &Path) -> std::io::Result<()> {
    Ok(())
}

/// Creates a symbolic link at `path` whose target is `target`, or returns the failure of the file system as Err.
#[cfg(unix)]
fn make_link(target: &[u8], path: &Path) -> std::io::Result<()> {
    use std::os::unix::ffi::OsStrExt;
    std::os::unix::fs::symlink(std::ffi::OsStr::from_bytes(target), path)
}

/// Writes `target` as the contents of the file at `path` (as git does where links cannot be made), or returns the failure of the file system as Err.
#[cfg(not(unix))]
fn make_link(target: &[u8], path: &Path) -> std::io::Result<()> {
    std::fs::write(path, target)
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::commit_hook::git;

    /// A repo whose one blob is staged, and that blob's id.
    fn repo_with_blob(contents: &[u8]) -> (tempfile::TempDir, String) {
        let dir = tempfile::tempdir().unwrap();
        git(dir.path(), &["init", "-q"]).unwrap();
        std::fs::write(dir.path().join("a"), contents).unwrap();
        let id = git(dir.path(), &["hash-object", "-w", "a"]).unwrap();
        (dir, String::from_utf8(id).unwrap().trim().to_string())
    }

    #[test]
    fn contents_are_written_byte_for_byte_and_a_submodule_is_an_empty_dir() {
        let contents: Vec<u8> = (0..300_000u32).map(|n| (n % 251) as u8).chain(*b"\n\nblob 3\n\xff").collect();
        let (repo, id) = repo_with_blob(&contents);
        let dest = tempfile::tempdir().unwrap();
        let (blob, submodule) = (format!("100644 blob {id}"), format!("160000 commit {id}"));
        write_files(repo.path(), &[("in/one", &blob), ("sub/module", &submodule), ("two", &blob)], dest.path()).unwrap();
        assert_eq!(std::fs::read(dest.path().join("in/one")).unwrap(), contents);
        assert_eq!(std::fs::read(dest.path().join("two")).unwrap(), contents);
        assert_eq!(std::fs::read_dir(dest.path().join("sub/module")).unwrap().count(), 0);
    }

    /// An object git does not have stops the write and names the file, also with more answers waiting than a pipe holds.
    #[test]
    fn a_blob_git_does_not_have_is_a_failure_that_names_the_file() {
        let (repo, id) = repo_with_blob(&[b'x'; 200_000]);
        let dest = tempfile::tempdir().unwrap();
        let (gone, blob) = (format!("100644 blob {}", "0".repeat(40)), format!("100644 blob {id}"));
        let failure = write_files(repo.path(), &[("gone.py", &gone), ("b", &blob), ("c", &blob)], dest.path()).unwrap_err();
        assert!(failure.contains("gone.py") && failure.contains("missing"), "{failure}");
    }

    #[test]
    fn an_entry_of_another_form_is_a_failure() {
        let dest = tempfile::tempdir().unwrap();
        let object = "0".repeat(40);
        for entry in ["100644 blob".to_string(), format!("040000 tree {object}"), format!("100600 blob {object}"), format!("100644 blob {object} more")] {
            let failure = write_files(dest.path(), &[("a", &entry)], dest.path()).unwrap_err();
            assert!(failure.contains("cannot read the listing of a"), "{failure}");
        }
        assert!(write_files(dest.path(), &[], dest.path()).is_ok());
    }
}
