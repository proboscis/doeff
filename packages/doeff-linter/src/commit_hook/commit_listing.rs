//! Lists the files of one commit without reading the trees of the dirs the index already agrees with.

use super::git;
use std::collections::BTreeMap;
use std::path::Path;

/// Git's listing of the files of the commit `sha` below the root (what `git ls-tree -r -z <sha>` fired from the root prints), or git's failure as Err.
///
/// `git ls-tree -r` reads the tree object of every dir. In a working tree whose objects are not at hand (a remote disk read for the first time), each of them waits on its own: about 6,400 dirs took
/// 110.8 s in agora-controllers. The index is one file, and `git diff-index --cached` reads only the trees of the dirs where the commit and the index differ, so the listing is the index's entries
/// with those differences undone. Where the index has no single entry for a path (a merge conflict) or git cannot compare, the commit itself is listed.
pub(super) fn listing_of(root: &Path, sha: &str) -> Result<Vec<u8>, String> {
    match listing_by_index(root, sha) {
        Some(listed) => Ok(listed),
        None => git(root, &["ls-tree", "-r", "-z", sha]),
    }
}

/// The listing made from the index and its differences from `sha`, None when they do not tell it.
fn listing_by_index(root: &Path, sha: &str) -> Option<Vec<u8>> {
    let compare = ["diff-index", "--cached", "--raw", "-z", "--no-abbrev", "--no-renames", "--relative", "--ignore-submodules=none", "--ita-visible-in-index", sha, "--"];
    let changes = git(root, &compare).ok()?;
    let index = git(root, &["ls-files", "-s", "-z"]).ok()?;
    undone(&index, &changes)
}

/// Pure: the entries of `index` (`git ls-files -s -z`) with `changes` (`git diff-index --raw -z`, from the commit to the index) undone, in the form of `git ls-tree -r -z`.
/// None for a path in conflict or a line of another form.
fn undone(index: &[u8], changes: &[u8]) -> Option<Vec<u8>> {
    let mut files: BTreeMap<&[u8], String> = BTreeMap::new();
    for line in index.split(|b| *b == 0).filter(|line| !line.is_empty()) {
        let tab = line.iter().position(|b| *b == b'\t')?;
        let [mode, object, "0"] = fields(&line[..tab])?[..] else { return None };
        files.insert(&line[tab + 1..], entry(mode, object));
    }
    let mut parts = changes.split(|b| *b == 0).filter(|part| !part.is_empty());
    while let Some(change) = parts.next() {
        let path = parts.next()?;
        let [mode, _, object, _, status] = fields(change.strip_prefix(b":")?)?[..] else { return None };
        match status {
            "A" => drop(files.remove(path)),
            "M" | "D" | "T" => drop(files.insert(path, entry(mode, object))),
            _ => return None,
        }
    }
    Some(files.iter().flat_map(|(path, entry)| [entry.as_bytes(), b"\t", path, b"\0"].concat()).collect())
}

/// Pure: the fields of a line of git separated by one space, None if it is not text.
fn fields(line: &[u8]) -> Option<Vec<&str>> {
    std::str::from_utf8(line).ok().map(|text| text.split(' ').collect())
}

/// Pure: what `git ls-tree` says of a file before its path (a submodule is the only entry of a recursive listing that is not a blob).
fn entry(mode: &str, object: &str) -> String {
    let kind = if mode == "160000" { "commit" } else { "blob" };
    format!("{mode} {kind} {object}")
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::{symlink, PermissionsExt};

    fn run(root: &Path, args: &[&str]) -> String {
        let named = ["-c", "user.name=t", "-c", "user.email=t@example.com", "-c", "commit.gpgsign=false"];
        let out = git(root, &[&named[..], args].concat()).unwrap();
        String::from_utf8(out).unwrap().trim().to_string()
    }

    fn write(root: &Path, rel: &str, text: &str) {
        let path = root.join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    /// A repo of two commits holding files, a link, a program, a submodule entry and names that need quoting.
    fn repo() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        run(root, &["init", "-q", "-b", "main"]);
        for rel in ["a.py", "a/one.py", "a/two.py", "a-b/x.py", "pkg/in/k.py", "pkg/z.py", "quiet/deep/q.py", "né w/odd\nline.py"] {
            write(root, rel, rel);
        }
        symlink("a.py", root.join("link")).unwrap();
        run(root, &["add", "-A"]);
        run(root, &["commit", "-q", "-m", "first"]);
        let first = run(root, &["rev-parse", "HEAD"]);
        run(root, &["update-index", "--add", "--cacheinfo", &format!("160000,{first},pkg/sub")]);
        write(root, "a/two.py", "changed");
        std::fs::set_permissions(root.join("a.py"), std::fs::Permissions::from_mode(0o755)).unwrap();
        run(root, &["add", "a", "a.py"]);
        run(root, &["commit", "-q", "-m", "second"]);
        dir
    }

    /// Asserts that the listing made from the index is the one git makes of the commit, from the working tree's root and from a dir below it.
    fn assert_same_as_ls_tree(root: &Path, sha: &str) {
        for place in [root.to_path_buf(), root.join("pkg")] {
            let expected = git(&place, &["ls-tree", "-r", "-z", sha]).unwrap();
            assert!(!expected.is_empty());
            let made = listing_by_index(&place, sha).expect("the index tells the listing");
            assert_eq!(String::from_utf8_lossy(&made), String::from_utf8_lossy(&expected), "{}", place.display());
        }
    }

    #[test]
    fn the_listing_is_that_of_the_commit_whatever_is_staged() {
        let dir = repo();
        let root = dir.path();
        assert_same_as_ls_tree(root, "HEAD");
        write(root, "a/one.py", "staged");
        write(root, "pkg/new.py", "new");
        write(root, "pkg/later.py", "named only");
        std::fs::remove_file(root.join("link")).unwrap();
        write(root, "link", "a file now");
        run(root, &["add", "a/one.py", "pkg/new.py", "link"]);
        run(root, &["add", "-N", "pkg/later.py"]);
        run(root, &["mv", "a-b/x.py", "pkg/moved.py"]);
        run(root, &["rm", "-q", "--cached", "pkg/z.py", "pkg/sub"]);
        // A setting of the user must not hide a submodule's change.
        run(root, &["config", "diff.ignoreSubmodules", "all"]);
        for sha in ["HEAD", "HEAD~1"] {
            assert_same_as_ls_tree(root, sha);
        }
    }

    /// The tree of a dir where the index and the commit agree is not read: with that object gone, the commit cannot be listed by git but its files are still told.
    #[test]
    fn the_tree_of_a_dir_nothing_changed_in_is_not_read() {
        let dir = repo();
        let root = dir.path();
        let expected = git(root, &["ls-tree", "-r", "-z", "HEAD"]).unwrap();
        write(root, "a/one.py", "staged");
        run(root, &["add", "a/one.py"]);
        let quiet = run(root, &["rev-parse", "HEAD:quiet/deep"]);
        std::fs::remove_file(root.join(".git/objects").join(&quiet[..2]).join(&quiet[2..])).unwrap();
        assert!(git(root, &["ls-tree", "-r", "-z", "HEAD"]).is_err());
        assert_eq!(listing_of(root, "HEAD").unwrap(), expected);
    }

    #[test]
    fn a_path_in_conflict_leaves_the_listing_to_the_commit() {
        let dir = repo();
        let root = dir.path();
        run(root, &["checkout", "-q", "-b", "side"]);
        write(root, "a/one.py", "side");
        run(root, &["commit", "-q", "-am", "side"]);
        run(root, &["checkout", "-q", "main"]);
        write(root, "a/one.py", "main");
        run(root, &["commit", "-q", "-am", "main"]);
        // Without a name for the committer git stops before it merges.
        run(root, &["config", "user.name", "t"]);
        run(root, &["config", "user.email", "t@example.com"]);
        assert!(git(root, &["merge", "-q", "side"]).is_err());
        assert_eq!(listing_by_index(root, "HEAD"), None);
        assert_eq!(listing_of(root, "HEAD").unwrap(), git(root, &["ls-tree", "-r", "-z", "HEAD"]).unwrap());
    }

    #[test]
    fn a_commit_git_does_not_have_is_a_failure() {
        let dir = repo();
        assert!(listing_of(dir.path(), &"0".repeat(40)).is_err());
    }
}
