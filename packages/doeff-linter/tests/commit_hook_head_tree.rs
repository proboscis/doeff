//! Tests for the HEAD tree that `doeff-linter --commit-hook` keeps between runs: where it is placed, when it is reused, advanced by the difference or rebuilt,
//! and which old trees are removed.

use std::path::Path;
use std::process::Command;

#[path = "support/commit_hook_repo.rs"]
mod commit_hook_repo;
#[path = "support/place_program.rs"]
mod place_program;
use commit_hook_repo::{baseline_repo, git, hook, options_with, write, ARCHITECTURE, JUDGED};
use place_program::place_program;

/// The repo's HEAD commit (40 chars).
fn head_sha(root: &Path) -> String {
    let out = Command::new("git").args(["rev-parse", "HEAD"]).current_dir(root).env_remove("GIT_DIR").output().unwrap();
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

/// Prepares the HEAD tree at the test location (wait for the lock up to 1 second; the temporary tree is under scratch).
fn place(root: &Path, overlay: &[String], home: &Path, scratch: &Path) -> doeff_linter::commit_hook::HeadTree {
    doeff_linter::commit_hook::head_tree(root, overlay, home, scratch, std::time::Duration::from_secs(1)).unwrap().unwrap()
}

/// Failure case (#3858): running the hook twice leaves the HEAD tree at cache commit-hook-tree/<name for the repo>/tree, and the second run for the same HEAD uses the same tree without writing
/// anything (previously it wrote to a temporary dir and deleted it at the end, so no tree remained in the cache).
#[test]
fn the_hook_keeps_the_head_tree_under_the_cache_for_the_next_run() {
    let dir = baseline_repo();
    let root = dir.path();
    write(root, "app/queue/main.hy", "(defk cycle [] 2)\n");
    git(root, &["add", "app/queue/main.hy"]);
    let (code, stderr) = hook(root, &[]);
    assert_eq!(code, 0, "{}", stderr);
    let trees = kept_trees(root);
    assert_eq!(trees.len(), 1, "{:?}", trees);
    assert_eq!(trees[0].file_name().unwrap(), "tree");
    let record = std::fs::read_to_string(trees[0].parent().unwrap().join("tree.sha")).unwrap();
    assert_eq!(record, format!("{}\n", head_sha(root)));
    std::fs::write(trees[0].join("reused.mark"), "").unwrap();
    let (code, stderr) = hook(root, &[]);
    assert_eq!(code, 0, "{}", stderr);
    assert!(trees[0].join("reused.mark").is_file(), "the second run wrote the tree out again");
}

/// Failure case: the second run for the same HEAD writes nothing; a run that advanced HEAD writes only the changed paths; a tree with no record is written out entirely again.
#[test]
fn the_tree_is_written_whole_once_then_only_by_the_difference() {
    let dir = baseline_repo();
    let root = dir.path();
    let side = tempfile::TempDir::new().unwrap();
    let (home, scratch) = (side.path().join("commit-hook-tree"), side.path().join("scratch"));
    use doeff_linter::commit_hook::TreeUpdate;
    assert_eq!(place(root, &[], &home, &scratch).update, TreeUpdate::Rebuilt);
    assert_eq!(place(root, &[], &home, &scratch).update, TreeUpdate::Unchanged);
    write(root, "app/queue/main.hy", "(defk cycle [] 2)\n");
    std::fs::remove_file(root.join("app/queue/tool.py")).unwrap();
    git(root, &["add", "-A"]);
    git(root, &["commit", "-q", "-m", "next"]);
    let advanced = place(root, &[], &home, &scratch);
    assert_eq!(advanced.update, TreeUpdate::Advanced { rewritten: 1, removed: 1 });
    // Do not leave an emptied dir (git does not hold empty dirs).
    write(root, "app/gone/only.py", "x = 1\n");
    git(root, &["add", "-A"]);
    git(root, &["commit", "-q", "-m", "add"]);
    drop(advanced);
    let tree = place(root, &[], &home, &scratch).path;
    assert!(tree.join("app/gone/only.py").is_file());
    std::fs::remove_file(root.join("app/gone/only.py")).unwrap();
    git(root, &["add", "-A"]);
    git(root, &["commit", "-q", "-m", "remove"]);
    place(root, &[], &home, &scratch);
    assert!(!tree.join("app/gone").exists(), "an emptied dir remained");
}

/// Failure case: the overlaid declaration files (the one-time specification Lint-Baseline) are restored to the contents of the tree's sha the next time the tree is used; if not restored, the next commit's
/// baseline would be measured with the current declarations. A declaration file that is on the tip but not on HEAD is deleted when restoring.
#[test]
fn an_overlaid_declaration_is_restored_on_the_next_run() {
    let dir = baseline_repo();
    let root = dir.path();
    let side = tempfile::TempDir::new().unwrap();
    let (home, scratch) = (side.path().join("commit-hook-tree"), side.path().join("scratch"));
    write(root, "architecture.hy", "; tip declaration\n");
    write(root, "extra.hy", "; declaration only on the tip\n");
    let overlay = vec!["architecture.hy".to_string(), "extra.hy".to_string()];
    let overlaid = place(root, &overlay, &home, &scratch);
    assert_eq!(std::fs::read_to_string(overlaid.path.join("architecture.hy")).unwrap(), "; tip declaration\n");
    assert!(overlaid.path.join("extra.hy").is_file());
    drop(overlaid);
    let plain = place(root, &[], &home, &scratch);
    assert_eq!(std::fs::read_to_string(plain.path.join("architecture.hy")).unwrap(), ARCHITECTURE);
    assert!(!plain.path.join("extra.hy").exists(), "a declaration file not on HEAD remained");
}

/// Failure case: two concurrent runs: while another run holds the first slot, this run does not touch it and does not write a whole tree into its
/// temporary dir either -- it takes the next slot, which stays in the cache for the next runs (before, it wrote a whole temporary tree each time: 72 CPU seconds on one busy machine,
/// 2 of 33 hooks in 30 minutes). The held slot is reused by the next run once it is free.
#[test]
fn a_tree_in_use_is_not_rewritten_and_another_slot_is_used() {
    let dir = baseline_repo();
    let root = dir.path();
    let side = tempfile::TempDir::new().unwrap();
    let (home, scratch) = (side.path().join("commit-hook-tree"), side.path().join("scratch"));
    let held = place(root, &[], &home, &scratch);
    let kept_path = held.path.clone();
    write(root, "app/queue/main.hy", "(defk cycle [] 2)\n");
    git(root, &["add", "-A"]);
    git(root, &["commit", "-q", "-m", "next"]);
    let other = doeff_linter::commit_hook::head_tree(root, &[], &home, &scratch, std::time::Duration::from_millis(200)).unwrap().unwrap();
    assert_ne!(other.update, doeff_linter::commit_hook::TreeUpdate::Temporary, "wrote a whole temporary tree while a slot was free");
    assert!(!other.path.starts_with(&scratch), "{:?}", other.path);
    assert_ne!(other.path, kept_path);
    assert_eq!(std::fs::read_to_string(other.path.join("app/queue/main.hy")).unwrap(), "(defk cycle [] 2)\n");
    assert_eq!(std::fs::read_to_string(kept_path.join("app/queue/main.hy")).unwrap(), "(defk cycle [] 1)\n", "rewrote the tree in use");
    drop(other);
    // The next run finds the second slot already at HEAD and writes nothing.
    let again = place(root, &[], &home, &scratch);
    assert_eq!(again.update, doeff_linter::commit_hook::TreeUpdate::Unchanged);
    drop(again);
    drop(held);
    let after = place(root, &[], &home, &scratch);
    assert_eq!(after.update, doeff_linter::commit_hook::TreeUpdate::Unchanged);
}

/// Only when every slot stays in use for the whole wait is a whole tree written into the run's temporary dir (the last resort -- it names itself before starting).
#[test]
fn a_temporary_tree_is_written_only_when_every_slot_stays_in_use() {
    use doeff_linter::commit_hook::{TreeUpdate, TREE_SLOTS};
    let dir = baseline_repo();
    let root = dir.path();
    let side = tempfile::TempDir::new().unwrap();
    let (home, scratch) = (side.path().join("commit-hook-tree"), side.path().join("scratch"));
    let wait = std::time::Duration::from_millis(200);
    let held: Vec<_> = (0..TREE_SLOTS).map(|_| doeff_linter::commit_hook::head_tree(root, &[], &home, &scratch, wait).unwrap().unwrap()).collect();
    assert!(held.iter().all(|h| h.update != TreeUpdate::Temporary), "{:?}", held.iter().map(|h| &h.update).collect::<Vec<_>>());
    let last = doeff_linter::commit_hook::head_tree(root, &[], &home, &scratch, wait).unwrap().unwrap();
    assert_eq!(last.update, TreeUpdate::Temporary);
    assert!(last.path.starts_with(&scratch), "{:?}", last.path);
    let line = doeff_linter::commit_hook::slots_busy_line(TREE_SLOTS, wait);
    assert!(line.contains("writing the whole tree into this run's temporary dir"), "{}", line);
}

/// Pure: a slot already at HEAD comes first, then the trees by how many files they are away, then slots not made yet; ties keep the slot order.
#[test]
fn slots_are_tried_by_the_least_work_first() {
    use doeff_linter::commit_hook::{slot_order, SlotState::*};
    assert_eq!(slot_order(&[Unwritten, Unwritten, Unwritten, Unwritten]), vec![0, 1, 2, 3]);
    assert_eq!(slot_order(&[Behind(3), AtHead, Unwritten, Behind(3)]), vec![1, 0, 3, 2]);
    assert_eq!(slot_order(&[Behind(2283), Unlisted, Behind(4), Unwritten]), vec![2, 0, 1, 3]);
    assert_eq!(doeff_linter::commit_hook::slot_name("abcd", 0), "abcd");
    assert_eq!(doeff_linter::commit_hook::slot_name("abcd", 2), "abcd.2");
}

/// Failure case: commits on two bases in turn, none of them exactly at a slot's sha. Each takes the slot near its own base and rewrites only what differs from it (before,
/// both took slot 0 and rewrote everything between the two bases every time).
#[test]
fn commits_on_two_bases_in_turn_each_advance_the_tree_near_their_base() {
    use doeff_linter::commit_hook::TreeUpdate;
    let dir = baseline_repo();
    let root = dir.path();
    let side = tempfile::TempDir::new().unwrap();
    let (home, scratch) = (side.path().join("commit-hook-tree"), side.path().join("scratch"));
    let commit = |rel: &str, text: &str| {
        write(root, rel, text);
        git(root, &["add", "-A"]);
        git(root, &["commit", "-q", "-m", "step"]);
    };
    git(root, &["branch", "old-base"]);
    let on_old = place(root, &[], &home, &scratch);
    for n in 0..40 {
        write(root, &format!("app/bulk/m{}.py", n), "x = 1\n");
    }
    commit("app/bulk/last.py", "x = 1\n");
    git(root, &["branch", "new-base"]);
    let on_new = place(root, &[], &home, &scratch);
    let (old_tree, new_tree) = (on_old.path.clone(), on_new.path.clone());
    assert_ne!(old_tree, new_tree);
    drop((on_old, on_new));
    for turn in 0..2 {
        for (base, tree) in [("new-base", &new_tree), ("old-base", &old_tree)] {
            git(root, &["checkout", "-q", base]);
            commit("app/queue/main.hy", &format!("(defk cycle [] {})\n", 10 + turn));
            let got = place(root, &[], &home, &scratch);
            assert_eq!((&got.path, &got.update), (tree, &TreeUpdate::Advanced { rewritten: 1, removed: 0 }), "{} turn {}", base, turn);
        }
    }
}

/// Failure case: a HEAD that moved by more than 4,000 paths since the tree's sha (a working tree on an old base, after another working tree moved the
/// tree to a newer main) advances by the difference -- before, over 4,000 paths the whole tree was written out again (a difference
/// is never more work than the whole tree, so there was no need for the limit).
#[test]
fn a_large_difference_advances_by_the_difference() {
    use doeff_linter::commit_hook::TreeUpdate;
    let dir = baseline_repo();
    let root = dir.path();
    let side = tempfile::TempDir::new().unwrap();
    let (home, scratch) = (side.path().join("commit-hook-tree"), side.path().join("scratch"));
    assert_eq!(place(root, &[], &home, &scratch).update, TreeUpdate::Rebuilt);
    for n in 0..4100 {
        write(root, &format!("app/bulk/m{}.py", n), "x = 1\n");
    }
    git(root, &["add", "-A"]);
    git(root, &["commit", "-q", "-m", "bulk"]);
    let advanced = place(root, &[], &home, &scratch);
    assert_eq!(advanced.update, TreeUpdate::Advanced { rewritten: 4100, removed: 0 });
    assert!(advanced.path.join("app/bulk/m4099.py").is_file());
}

/// Failure case (2026-12-31, a new working tree on a remote disk): advancing the tree by 4,753 files read the tree object of every dir of HEAD in each `git archive`, 90 s in all.
/// Now only the blobs of the files that differ are read: with the tree object of an unchanged dir gone, the tree still advances, and a link, a program and an empty file come out as in HEAD.
#[cfg(unix)]
#[test]
fn advancing_the_tree_does_not_read_the_dirs_nothing_changed_in() {
    use doeff_linter::commit_hook::TreeUpdate;
    use std::os::unix::fs::PermissionsExt;
    let dir = baseline_repo();
    let root = dir.path();
    let side = tempfile::TempDir::new().unwrap();
    let (home, scratch) = (side.path().join("commit-hook-tree"), side.path().join("scratch"));
    write(root, "quiet/deep/still.py", "x = 1\n");
    git(root, &["add", "-A"]);
    git(root, &["commit", "-q", "-m", "quiet"]);
    assert_eq!(place(root, &[], &home, &scratch).update, TreeUpdate::Rebuilt);
    write(root, "app/queue/main.hy", "(defk cycle [] 2)");
    write(root, "app/new/odd name\nline.py", "");
    write(root, "app/new/run.sh", "#!/bin/sh\n");
    std::fs::set_permissions(root.join("app/new/run.sh"), std::fs::Permissions::from_mode(0o755)).unwrap();
    std::os::unix::fs::symlink("run.sh", root.join("app/new/link")).unwrap();
    git(root, &["add", "-A"]);
    git(root, &["commit", "-q", "-m", "next"]);
    let quiet = Command::new("git").args(["rev-parse", "HEAD:quiet/deep"]).current_dir(root).env_remove("GIT_DIR").output().unwrap();
    let quiet = String::from_utf8(quiet.stdout).unwrap().trim().to_string();
    std::fs::remove_file(root.join(".git/objects").join(&quiet[..2]).join(&quiet[2..])).unwrap();
    let advanced = place(root, &[], &home, &scratch);
    assert_eq!(advanced.update, TreeUpdate::Advanced { rewritten: 4, removed: 0 });
    let tree = &advanced.path;
    assert_eq!(std::fs::read_to_string(tree.join("app/queue/main.hy")).unwrap(), "(defk cycle [] 2)");
    assert_eq!(std::fs::read_to_string(tree.join("app/new/odd name\nline.py")).unwrap(), "");
    assert_eq!(std::fs::read_link(tree.join("app/new/link")).unwrap(), Path::new("run.sh"));
    assert_eq!(std::fs::metadata(tree.join("app/new/run.sh")).unwrap().permissions().mode() & 0o111, 0o111);
    assert_eq!(std::fs::metadata(tree.join("app/queue/main.hy")).unwrap().permissions().mode() & 0o111, 0);
    assert_eq!(std::fs::read_to_string(tree.join("quiet/deep/still.py")).unwrap(), "x = 1\n");
}

/// Failure case: every hook run names on stderr how the HEAD tree was prepared -- written whole (with the reason, printed before the write starts) or
/// reused -- so the hook's log counts the whole writes; and two runs in a row on the same HEAD write the tree once.
#[test]
fn the_hook_names_how_the_head_tree_was_prepared_and_writes_it_once() {
    let dir = baseline_repo();
    let root = dir.path();
    write(root, "app/queue/main.hy", "(defk cycle [] 2)\n");
    git(root, &["add", "app/queue/main.hy"]);
    let (code, first) = hook(root, &[]);
    assert_eq!(code, 0, "{}", first);
    let before = first.find("HEAD tree: writing the whole tree (slot 0) — first use of this slot").expect(&first);
    let after = first.find("HEAD tree: wrote the whole tree (slot 0)").expect(&first);
    assert!(before < after, "{}", first);
    write(root, "app/queue/lease_invariants.hy", &format!("(defk fenced-writes [writes]\n  {}\n  \"Fencing clause, again.\"\n  #())\n", JUDGED));
    git(root, &["add", "app/queue/lease_invariants.hy"]);
    let (code, second) = hook(root, &[]);
    assert_eq!(code, 0, "{}", second);
    assert!(second.contains("HEAD tree: reused (slot 0), unchanged"), "{}", second);
    assert!(!second.contains("writing the whole tree"), "{}", second);
}

/// Failure case: the HEAD tree's lock is released once the HEAD version is measured -- the child that lints the staged files on the working tree does
/// not hold it (before, the lock was held to the end of the run, so a concurrent commit waited on it or wrote a whole tree of its own).
#[test]
fn the_tree_is_free_while_the_staged_files_are_linted() {
    let dir = baseline_repo();
    let root = dir.path();
    let side = tempfile::TempDir::new().unwrap();
    let cache = side.path().join("cache");
    let log = side.path().join("locks.log");
    let linter = side.path().join("probing-doeff-linter");
    let script = format!(
        "#!/bin/sh\nif [ \"$(pwd -P)\" = '{root}' ]; then for l in '{home}'/*/lock; do if flock -n \"$l\" true; then echo free; else echo held; fi; done >> '{log}'; fi\nexec '{bin}' \"$@\"\n",
        root = root.canonicalize().unwrap().display(),
        home = cache.join("commit-hook-tree").display(),
        log = log.display(),
        bin = env!("CARGO_BIN_EXE_doeff-linter")
    );
    place_program(&linter, &script);
    write(root, "app/queue/main.hy", "(defk cycle [] 2)\n");
    git(root, &["add", "app/queue/main.hy"]);
    let got = doeff_linter::commit_hook::assess(&options_with(root, &linter, &cache, 60));
    assert_eq!(got.code, 0, "{:?}", got);
    let probed = std::fs::read_to_string(&log).unwrap_or_default();
    assert!(probed.lines().any(|l| l == "free"), "the staged files' child did not run or saw no slot: {:?}", probed);
    assert!(!probed.lines().any(|l| l == "held"), "the tree was still locked while the staged files were linted: {:?}", probed);
}

/// Different working trees of the same repo share one tree (the name for the repo comes from its root commits). A repo dir of the previous form, named by the path of git's
/// shared dir (record `repo.path`), is deleted once that dir no longer exists; one whose working tree still exists stays (a linter of the previous version in that working
/// tree's environment still uses it -- deleting it would make its next commit write a whole tree). Things with other names and repo dirs of the current form are not touched.
#[test]
fn worktrees_of_one_repo_share_the_tree_and_vanished_path_named_trees_are_removed() {
    let dir = baseline_repo();
    let root = dir.path();
    let side = tempfile::TempDir::new().unwrap();
    let (home, scratch) = (side.path().join("commit-hook-tree"), side.path().join("scratch"));
    let linked = side.path().join("linked");
    git(root, &["worktree", "add", "-q", "--detach", &linked.to_string_lossy(), "HEAD"]);
    let main_tree = place(root, &[], &home, &scratch).path;
    let linked_tree = place(&linked, &[], &home, &scratch).path;
    assert_eq!(main_tree, linked_tree);
    // The cap sweep of the facts cache deletes repo dirs one by one: the home carries the units marker and the repo dir its own used marker.
    assert!(home.join("units").is_file(), "the home of HEAD trees is not marked as holding separate units");
    assert!(main_tree.parent().unwrap().join("used").is_file(), "the repo dir of the HEAD tree has no used marker of its own");
    let previous = |n: u64, recorded: &Path| {
        let dir = home.join(format!("{:016x}", n));
        std::fs::create_dir_all(dir.join("tree")).unwrap();
        std::fs::write(dir.join("repo.path"), recorded.to_string_lossy().as_bytes()).unwrap();
        dir
    };
    let gone = previous(5, &side.path().join("no-such-repo/.git"));
    let alive = previous(7, &root.join(".git"));
    let unrecorded = home.join(format!("{:016x}", 6));
    std::fs::create_dir_all(&unrecorded).unwrap();
    let other_repo = home.join(format!("{:016x}", 8));
    std::fs::create_dir_all(&other_repo).unwrap();
    std::fs::write(other_repo.join("repo.id"), format!("{}\n\n", "e".repeat(40))).unwrap();
    place(root, &[], &home, &scratch);
    assert!(!gone.exists(), "the path-named repo dir whose shared dir is gone remained");
    assert!(alive.join("tree").is_dir(), "deleted the path-named repo dir whose shared dir still exists (a previous linter there writes it whole again)");
    assert!(unrecorded.is_dir(), "deleted a dir with no record");
    assert!(other_repo.is_dir(), "deleted the tree of another repo");
}

/// Failure case (2026-11-19, a machine where each working tree has a git dir of its own -- clones sharing objects by alternates): the tree was named after the path of git's
/// shared dir, so each working tree got its own tree and its first commit wrote a whole tree (about 400MB of agora-controllers per working tree, about 92GB a day to one SSD).
/// Two clones of one repo, each with a commit the other does not have, share one tree: the second clone's run rewrites only the files that differ from the first clone's HEAD
/// (unchanged files keep their inode and mtime), although the first clone's commit is not among the second clone's objects.
#[test]
fn clones_with_separate_git_dirs_share_the_tree_and_rewrite_only_the_difference() {
    let dir = baseline_repo();
    let side = tempfile::TempDir::new().unwrap();
    let (home, scratch) = (side.path().join("commit-hook-tree"), side.path().join("scratch"));
    let (first, second) = (side.path().join("first"), side.path().join("second"));
    for clone in [&first, &second] {
        git(side.path(), &["clone", "-q", &dir.path().to_string_lossy(), &clone.to_string_lossy()]);
    }
    write(&first, "app/queue/main.hy", "(defk cycle [] 2)\n");
    git(&first, &["commit", "-q", "-am", "first"]);
    write(&second, "app/queue/extra.py", "import sys\n");
    git(&second, &["add", "-A"]);
    git(&second, &["commit", "-q", "-m", "second"]);
    let first_head = format!("{}^{{commit}}", head_sha(&first));
    let seen = Command::new("git").args(["cat-file", "-e", &first_head]).current_dir(&second).env_remove("GIT_DIR").output().unwrap();
    assert!(!seen.status.success(), "the premise: the first clone's commit is not among the second clone's objects");
    use doeff_linter::commit_hook::TreeUpdate;
    let placed = place(&first, &[], &home, &scratch);
    assert_eq!(placed.update, TreeUpdate::Rebuilt);
    let tree = placed.path.clone();
    let untouched = file_stamp(&tree.join("app/foundation/host.hy"));
    drop(placed);
    let shared = place(&second, &[], &home, &scratch);
    assert_eq!(shared.path, tree, "the second clone wrote a tree of its own");
    assert_eq!(shared.update, TreeUpdate::Advanced { rewritten: 2, removed: 0 }, "the second clone did not advance the shared tree by the difference");
    assert_eq!(file_stamp(&tree.join("app/foundation/host.hy")), untouched, "rewrote an unchanged file");
    assert_eq!(std::fs::read_to_string(tree.join("app/queue/main.hy")).unwrap(), "(defk cycle [] 1)\n");
    assert_eq!(std::fs::read_to_string(tree.join("app/queue/extra.py")).unwrap(), "import sys\n");
}

/// Failure case: a tree placed without the listing of its files (by a previous version) is advanced from git's listing of the recorded sha when this repo has that commit, and is
/// written out again when it does not.
#[test]
fn a_tree_without_its_listing_advances_from_the_recorded_sha_or_is_rebuilt() {
    let dir = baseline_repo();
    let root = dir.path();
    let side = tempfile::TempDir::new().unwrap();
    let (home, scratch) = (side.path().join("commit-hook-tree"), side.path().join("scratch"));
    use doeff_linter::commit_hook::TreeUpdate;
    let listing = place(root, &[], &home, &scratch).path.parent().unwrap().join("tree.list");
    std::fs::remove_file(&listing).unwrap();
    write(root, "app/queue/main.hy", "(defk cycle [] 2)\n");
    git(root, &["commit", "-q", "-am", "next"]);
    assert_eq!(place(root, &[], &home, &scratch).update, TreeUpdate::Advanced { rewritten: 1, removed: 0 });
    assert!(listing.is_file(), "the advanced tree has no listing");
    let clone = side.path().join("clone");
    git(side.path(), &["clone", "-q", &root.to_string_lossy(), &clone.to_string_lossy()]);
    write(root, "app/queue/main.hy", "(defk cycle [] 3)\n");
    git(root, &["commit", "-q", "-am", "only in the first repo"]);
    place(root, &[], &home, &scratch);
    std::fs::remove_file(&listing).unwrap();
    assert_eq!(place(&clone, &[], &home, &scratch).update, TreeUpdate::Rebuilt);
}

// ------------------------------------------------------------------ One HEAD tree per repo
// The facts cache (facts_cache) is placed in a dir per root path, keyed by each file's size and mtime. If the tree were placed in a dir per sha,
// in ordinary use where HEAD advances with every commit, each run would be a new root = a first run with no cache. One tree is placed per repo, and when HEAD advances only
// the changed files are rewritten.

/// The list of roots of HEAD trees that the hook placed in the cache (the facts cache root under the repo's .git) (dirs that have architecture.hy, up to depth 2).
fn kept_trees(root: &Path) -> Vec<std::path::PathBuf> {
    let home = root.join(".git").join("doeff-linter-cache").join("commit-hook-tree");
    let mut found = Vec::new();
    let mut walk = vec![(home, 0usize)];
    while let Some((dir, depth)) = walk.pop() {
        if dir.join("architecture.hy").is_file() {
            found.push(dir);
            continue;
        }
        if depth < 2 {
            for entry in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
                if entry.file_type().map(|t| t.is_dir()).unwrap_or(false) {
                    walk.push((entry.path(), depth + 1));
                }
            }
        }
    }
    found.sort();
    found
}

/// A file's (inode, mtime ns, size): none of the files that were not rewritten change.
fn file_stamp(path: &Path) -> (u64, i128, u64) {
    use std::os::unix::fs::MetadataExt;
    let meta = std::fs::metadata(path).unwrap_or_else(|e| panic!("{}: {}", path.display(), e));
    (meta.ino(), i128::from(meta.mtime()) * 1_000_000_000 + i128::from(meta.mtime_nsec()), meta.len())
}

/// One ordinary-use run: change one line, stage it, and run the hook (check that it passes).
fn stage_and_hook(root: &Path, text: &str) {
    write(root, "app/queue/main.hy", text);
    git(root, &["add", "app/queue/main.hy"]);
    let (code, stderr) = hook(root, &[]);
    assert_eq!(code, 0, "{}", stderr);
}

/// Failure case: the second hook run, after HEAD advanced by one, advances the same single tree to the new sha: unchanged files are not rewritten (inode and mtime are
/// the same as before, so the facts cache hits), changed files have the new sha's contents, removed files are gone, and added files exist. Previously a separate tree was
/// written out per sha and even unchanged files became new files (the facts cache was a first run every time).
#[test]
fn advancing_head_rewrites_only_the_changed_files_of_the_one_kept_tree() {
    let dir = baseline_repo();
    let root = dir.path();
    stage_and_hook(root, "(defk cycle [] 2)\n");
    let first = kept_trees(root);
    assert_eq!(first.len(), 1, "{:?}", first);
    let tree = first[0].clone();
    let untouched = file_stamp(&tree.join("app/foundation/host.hy"));
    std::fs::remove_file(root.join("app/queue/tool.py")).unwrap();
    write(root, "app/queue/extra.py", "import sys\n");
    git(root, &["add", "-A"]);
    git(root, &["commit", "-q", "-m", "advance"]);
    stage_and_hook(root, "(defk cycle [] 33)\n");
    assert_eq!(kept_trees(root), vec![tree.clone()], "even when HEAD advances there is one tree at the same path");
    assert_eq!(file_stamp(&tree.join("app/foundation/host.hy")), untouched, "rewrote an unchanged file");
    assert_eq!(std::fs::read_to_string(tree.join("app/queue/main.hy")).unwrap(), "(defk cycle [] 2)\n");
    assert!(!tree.join("app/queue/tool.py").exists(), "a removed file remained");
    assert_eq!(std::fs::read_to_string(tree.join("app/queue/extra.py")).unwrap(), "import sys\n");
}

/// Failure case: for a file whose contents changed with the same size, the mtime in the facts cache key (size and mtime) always changes: if missed, it would read the facts of the previous
/// contents.
#[test]
fn a_same_size_change_gets_a_new_cache_key() {
    let dir = baseline_repo();
    let root = dir.path();
    stage_and_hook(root, "(defk cycle [] 2)\n");
    let tree = kept_trees(root).remove(0);
    let before = file_stamp(&tree.join("app/queue/main.hy"));
    git(root, &["commit", "-q", "-m", "same size"]);
    stage_and_hook(root, "(defk cycle [] 3)\n");
    assert_eq!(kept_trees(root), vec![tree.clone()]);
    let after = file_stamp(&tree.join("app/queue/main.hy"));
    assert_eq!(after.2, before.2, "the size is the same");
    assert_ne!(after.1, before.1, "the mtime of a file whose contents changed with the same size did not change");
    assert_eq!(std::fs::read_to_string(tree.join("app/queue/main.hy")).unwrap(), "(defk cycle [] 2)\n");
}

/// Failure case: a tree that crashed midway through a rewrite (no record of the tree's current sha) is not used but rebuilt.
#[test]
fn a_tree_left_in_the_middle_of_an_update_is_rebuilt() {
    let dir = baseline_repo();
    let root = dir.path();
    stage_and_hook(root, "(defk cycle [] 2)\n");
    let tree = kept_trees(root).remove(0);
    std::fs::write(tree.join("app/queue/main.hy"), "(defk half-written [] 0)\n").unwrap();
    // A form that removes the record during a rewrite: a crashed tree has no record.
    match std::fs::remove_file(tree.parent().unwrap().join("tree.sha")) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => panic!("{}", e),
    }
    // Another file is staged too, so the kept answer of the HEAD version does not cover the stage and the tree is needed.
    write(root, "app/queue/tool.py", "import sys\n");
    git(root, &["add", "app/queue/tool.py"]);
    stage_and_hook(root, "(defk cycle [] 3)\n");
    assert_eq!(std::fs::read_to_string(tree.join("app/queue/main.hy")).unwrap(), "(defk cycle [] 1)\n", "used the crashed tree");
}

/// Failure case: trees per sha of the previous form (<sha>, <sha>-<16 digits>, leftover write-outs .partial-…) are deleted the first time the new form runs.
/// Things with other names are not touched.
#[test]
fn old_sha_named_trees_are_removed_on_the_first_run() {
    let dir = baseline_repo();
    let root = dir.path();
    let home = root.join(".git").join("doeff-linter-cache").join("commit-hook-tree");
    let old = [format!("{:040x}", 7), format!("{:040x}-{:016x}", 7, 9), ".partial-crashed".to_string()];
    for name in old.iter().chain(["notes".to_string()].iter()) {
        std::fs::create_dir_all(home.join(name)).unwrap();
    }
    stage_and_hook(root, "(defk cycle [] 2)\n");
    for name in &old {
        assert!(!home.join(name).exists(), "{} remained", name);
    }
    assert!(home.join("notes").is_dir(), "deleted something with another name");
}
