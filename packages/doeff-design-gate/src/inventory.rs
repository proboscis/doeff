//! `doeff-design-gate inventory --repo <dir> --rev <rev> --paths <path>…` writes the list of what already stands in the tree of the commit `rev` as one JSON line.
//!
//! The list is the material "the existing types and tables" of the SRP design review (Domain SSOT Inventory). It holds the public types, closed enums, shared constants of
//! the crates the changed paths are in, plus the tables and views of the records service. Only the commit's tree is read (never the work tree), so the same call writes the
//! same bytes.
//!
//! The crates come from src/inventory/crates.rs, their Rust items from items.rs (read with `syn`), the tables from tables.rs, the views from views.rs. The cut to at most
//! 4,000 items is in limit.rs. The spelling of the line is in wire.rs, the same as the Hy reference's `inventory-wire`.
//!
//! `{"unmeasured": "<reason>"}` is exit 0 for a tree that cannot be read or has no Cargo.toml, so the review goes on without the list. Only a misused call is exit 2.

mod crates;
mod items;
mod limit;
mod manifest_dirs;
mod tables;
mod views;
mod wire;

use std::path::PathBuf;
use std::process::ExitCode;

use crate::git::{BaseTree, CommitTree, FileRead};
use manifest_dirs::ManifestDirs;
use limit::{Collected, LIMIT};
use wire::{Crate, Extracted, Outcome};

/// The bytes of Rust source one call reads at most. The largest set the review met was 9,391,076 bytes (1,873 files: agora-controllers `rust-services/kanban/entry` with the 41
/// crates it points at, main of 2026-12-18), so this is that with a margin of 1.79 times.
const READ_BUDGET: usize = 16 * 1024 * 1024;

const USAGE: &str = "usage: doeff-design-gate inventory [--repo <dir>] --rev <rev> --paths <path>…";

/// The arguments: `--repo <dir>` (default the current dir), `--rev <rev>` (required), `--paths <path>…` (the rest).
struct Args {
    repo: PathBuf,
    rev: String,
    paths: Vec<String>,
}

fn parse(given: impl Iterator<Item = String>) -> Result<Args, String> {
    let (mut repo, mut rev, mut paths) = (PathBuf::from("."), None, Vec::new());
    let mut given = given;
    while let Some(word) = given.next() {
        match word.as_str() {
            "--repo" => repo = PathBuf::from(given.next().ok_or("--repo needs a dir")?),
            "--rev" => rev = Some(given.next().ok_or("--rev needs a rev")?),
            "--paths" => paths.extend(given.by_ref()),
            other => return Err(format!("unknown argument {} ({})", other, USAGE)),
        }
    }
    Ok(Args { repo, rev: rev.ok_or_else(|| format!("--rev is required ({})", USAGE))?, paths })
}

/// A file of the tree as text (an empty text for a link — a symlink or a submodule holds no source; Err with the reason if git cannot give it).
fn text_of(tree: &CommitTree<'_>, rel: &str) -> Result<String, String> {
    match tree.read(rel) {
        FileRead::Present(text) => Ok(text),
        FileRead::Absent => Err(format!("{} is not in the tree", rel)),
        FileRead::Unreadable(reason) => Err(reason),
        // A link holds no source of its own: read as an empty file (the file a symlink points at is read under its own path).
        FileRead::Link(_) => Ok(String::new()),
    }
}

/// Why nothing was measured, as the one sentence the review is given.
struct Unmeasured(String);

impl Unmeasured {
    /// The sentence.
    fn reason(self) -> String {
        self.0
    }
}

/// The unmeasured reason for a tree git cannot read.
fn unreadable(reason: String) -> Unmeasured {
    Unmeasured(format!("the tree of the rev cannot be read: {}", reason))
}

/// Whether the path inside a crate (from the crate's dir) is a test file — the gate's rule for a Rust file: a dir `tests` or `__tests__`, a name `test_*.rs`,
/// `tests.rs`, `*_test.rs`, or `*_tests.rs`.
fn is_test_path(inside: &str) -> bool {
    let name = inside.rsplit('/').next().unwrap_or(inside);
    inside.split('/').any(|part| part == "tests" || part == "__tests__") || name.starts_with("test_") || name == "tests.rs" || name.ends_with("_test.rs") || name.ends_with("_tests.rs")
}

/// How much Rust source a call has read so far, against the budget it may read.
struct SourceReading {
    budget: usize,
    bytes: usize,
    unread: usize,
}

impl SourceReading {
    /// A reading that has read nothing yet, with `budget` bytes it may read.
    fn new(budget: usize) -> SourceReading {
        SourceReading { budget, bytes: 0, unread: 0 }
    }
}

/// The public items of a crate: the `.rs` files under its `src` among `files` (not the test files) in the order of path. A file `syn` cannot read is left out and named on stderr.
/// Once `reading` has reached its budget no more file is read: each one left is counted in `reading.unread`.
fn crate_items(files: &[String], read: &impl Fn(&str) -> Result<String, String>, dir: &str, reading: &mut SourceReading) -> Result<Vec<wire::Item>, String> {
    let prefix = if dir.is_empty() { String::new() } else { format!("{}/", dir) };
    let src = format!("{}src/", prefix);
    let mut found = Vec::new();
    for rel in files.iter().filter(|rel| rel.starts_with(&src) && rel.ends_with(".rs") && !is_test_path(&rel[prefix.len()..])) {
        if reading.bytes >= reading.budget {
            reading.unread += 1;
            continue;
        }
        let text = read(rel)?;
        reading.bytes += text.len();
        match items::items_of(rel, &text) {
            Ok(items) => found.extend(items),
            Err(reason) => eprintln!("doeff-design-gate inventory: left out a file syn cannot read — {}", reason),
        }
    }
    Ok(found)
}

/// The list for the changed paths at the rev, or the reason none could be made: a tree git cannot read, a tree with no Cargo.toml, or a crate's src git cannot read.
fn extract(args: &Args) -> Result<Extracted, Unmeasured> {
    let base = BaseTree::open(&args.repo, &args.rev).map_err(unreadable)?;
    let tree = base.as_commit();
    let files = tree.files_under("").map_err(unreadable)?;
    let manifest_dirs = ManifestDirs::of(&files);
    if manifest_dirs.is_empty() {
        return Err(Unmeasured("the tree of the rev has no Cargo.toml".to_string()));
    }
    let read = |rel: &str| text_of(&tree, rel);
    let mut crates = Vec::new();
    let mut reading = SourceReading::new(READ_BUDGET);
    for choice in crates::choices(&args.paths, &manifest_dirs, &read).map_err(unreadable)? {
        let items = crate_items(&files, &read, &choice.dir, &mut reading).map_err(|reason| Unmeasured(format!("the src of a crate in the tree of the rev cannot be read: {}", reason)))?;
        crates.push(Crate { name: choice.name, role: choice.role, dir: choice.dir, items });
    }
    let tables = tables::tables_in(&files, &read).map_err(unreadable)?;
    let views = views::views_in(&files, &read).map_err(unreadable)?;
    Ok(Collected { crates, tables, views, unread: reading.unread }.capped(LIMIT))
}

/// The outcome the call writes: the list, or the one reason it is unmeasured.
fn measure(args: &Args) -> Outcome {
    extract(args).map_or_else(|unmeasured| Outcome::Unmeasured(unmeasured.reason()), Outcome::Extracted)
}

/// The `inventory` subcommand (the words after it): one JSON line on stdout with exit 0 (the list, or the reason it is unmeasured). A misused call exits 2 with the reason on stderr,
/// and so does an outcome that cannot be written as JSON.
pub(crate) fn main(given: impl Iterator<Item = String>) -> ExitCode {
    let args = match parse(given) {
        Ok(args) => args,
        Err(reason) => {
            eprintln!("doeff-design-gate inventory: cannot run — {}", reason);
            return ExitCode::from(2);
        }
    };
    match serde_json::to_string(&measure(&args)) {
        Ok(line) => {
            println!("{}", line);
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("doeff-design-gate inventory: cannot write the JSON outcome — {}", error);
            ExitCode::from(2)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn files() -> Vec<String> {
        ["c/src/a.rs", "c/src/b.rs", "c/src/c.rs", "c/src/tests.rs", "c/src/notes.md"].map(String::from).to_vec()
    }

    #[test]
    fn once_the_budget_is_reached_the_rest_of_the_files_are_counted_not_read() {
        let seen = std::cell::RefCell::new(Vec::new());
        let read = |rel: &str| {
            seen.borrow_mut().push(rel.to_string());
            Ok("pub struct A;\n".to_string())
        };
        let mut reading = SourceReading::new(20);
        let items = crate_items(&files(), &read, "c", &mut reading).unwrap();
        assert_eq!(*seen.borrow(), vec!["c/src/a.rs", "c/src/b.rs"], "14 bytes read, then 28 reached the budget of 20");
        assert_eq!((items.len(), reading.bytes, reading.unread), (2, 28, 1));
        let mut again = SourceReading::new(20);
        assert_eq!(crate_items(&files(), &read, "c", &mut again).unwrap(), items, "the same input stops at the same place");
    }

    #[test]
    fn a_budget_that_is_not_reached_reads_every_non_test_file() {
        let read = |_: &str| Ok("pub struct A;\n".to_string());
        let mut reading = SourceReading::new(1000);
        assert_eq!(crate_items(&files(), &read, "c", &mut reading).unwrap().len(), 3);
        assert_eq!(reading.unread, 0);
    }
}
