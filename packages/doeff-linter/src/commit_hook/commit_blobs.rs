//! Writes named files of a commit from their blobs, without reading the commit's trees.

use std::io::{BufRead, BufReader, Read, Write};
use std::path::Path;
use std::process::{Command, Stdio};

/// Writes `files` (path below `dest`, and its entry `<mode> <type> <object>` in the commit's listing) into the existing dir `dest`, or says which one could not be written as Err.
///
/// `git archive <sha> -- <paths>` reads the tree object of every dir of the commit each time it starts, however few paths it is given: 115 files of agora-controllers took 6,591 objects, and 4,116
/// files in 9 runs took 62,759. In a working tree whose objects are not at hand (a remote disk read for the first time) that was 90 s. The listing already names each file's blob, so only the blobs
/// are read (3,664 for the same 4,116 files). The contents are those git stores: no attribute of the repo (line ends, export-subst) is applied. A submodule becomes an empty dir, as in the archive.
pub(super) fn write_files(root: &Path, files: &[(&str, &str)], dest: &Path) -> Result<(), String> {
    let files: Vec<File> = files.iter().map(|(path, entry)| File::of(path, entry)).collect::<Result<_, _>>()?;
    for submodule in files.iter().filter(|file| file.mode == SUBMODULE) {
        let dir = dest.join(submodule.path);
        std::fs::create_dir_all(&dir).map_err(|e| format!("cannot create {}: {}", dir.display(), e))?;
    }
    let blobs: Vec<File> = files.into_iter().filter(|file| file.mode != SUBMODULE).collect();
    if blobs.is_empty() {
        return Ok(());
    }
    let asked: String = blobs.iter().map(|file| format!("{}\n", file.object)).collect();
    let mut child = Command::new("git")
        .args(["cat-file", "--batch"])
        .current_dir(root)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .map_err(|e| format!("cannot start git cat-file: {}", e))?;
    let mut input = child.stdin.take().ok_or("cannot write to git cat-file")?;
    let output = child.stdout.take().ok_or("cannot read the output of git cat-file")?;
    // Written beside the reading, so neither pipe fills while the other waits.
    let writer = std::thread::spawn(move || input.write_all(asked.as_bytes()));
    // The output is dropped here even when a file fails, so git and the writer end instead of waiting for a reader.
    let placed = place_blobs(BufReader::new(output), &blobs, dest);
    let status = child.wait().map_err(|e| format!("cannot wait for git cat-file: {}", e))?;
    let asked_all = writer.join().is_ok_and(|result| result.is_ok());
    placed?;
    if status.success() && asked_all {
        Ok(())
    } else {
        Err(format!("git cat-file failed ({})", status))
    }
}

/// The mode of a submodule's entry.
const SUBMODULE: &str = "160000";
/// The mode of a symbolic link's entry (its blob is the link's target).
const LINK: &str = "120000";
/// The mode of a program's entry.
const PROGRAM: &str = "100755";

/// One file of the commit's listing.
struct File<'a> {
    path: &'a str,
    mode: &'a str,
    object: &'a str,
}

impl<'a> File<'a> {
    /// Pure: reads the entry `<mode> <type> <object>` of `path`, Err when it is of another form.
    fn of(path: &'a str, entry: &'a str) -> Result<Self, String> {
        let mut fields = entry.split(' ');
        match (fields.next(), fields.next(), fields.next(), fields.next()) {
            (Some(mode), Some(_), Some(object), None) => Ok(File { path, mode, object }),
            _ => Err(format!("cannot read the listing of {}: {}", path, entry)),
        }
    }
}

/// Places each of `blobs` below `dest` from the answers of `git cat-file --batch`, which come in the order asked.
fn place_blobs(mut answers: impl BufRead, blobs: &[File], dest: &Path) -> Result<(), String> {
    for file in blobs {
        let contents = next_blob(&mut answers, file.object).map_err(|reason| format!("cannot read {} of the commit: {}", file.path, reason))?;
        place(&dest.join(file.path), file.mode, &contents).map_err(|e| format!("cannot write {}: {}", dest.join(file.path).display(), e))?;
    }
    Ok(())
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

/// Writes one file, link or program where nothing is, making the dirs above it.
fn place(path: &Path, mode: &str, contents: &[u8]) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    #[cfg(unix)]
    {
        use std::os::unix::{ffi::OsStrExt, fs::PermissionsExt};
        if mode == LINK {
            return std::os::unix::fs::symlink(std::ffi::OsStr::from_bytes(contents), path);
        }
        std::fs::write(path, contents)?;
        if mode == PROGRAM {
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755))?;
        }
        Ok(())
    }
    #[cfg(not(unix))]
    {
        let _ = mode;
        std::fs::write(path, contents)
    }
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
        assert!(write_files(dest.path(), &[("a", "100644 blob")], dest.path()).is_err());
        assert!(write_files(dest.path(), &[], dest.path()).is_ok());
    }
}
