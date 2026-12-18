//! `doeff-design-gate inventory --repo <dir> --rev <rev> --paths <path>…` — the types, closed enums, shared constants, tables, and views that already stand in the tree
//! of a commit (the material of the SRP design review). Each test commits a tree into a git repo and reads the one JSON line the subcommand writes.
//!   * The fixture of the Hy reference (agora-controllers `facts_wire.hy`, test `INV-FILES` / `INV-EXPECTED`) gives the same list in Rust.
//!   * Two calls on one rev write the same bytes, and the work tree is never read — only the commit's tree.
//!   * A tree without a Cargo.toml and a rev that names no commit are `unmeasured` with exit 0; a call that is misused exits 2.

use std::path::Path;
use std::process::{Command, Output};

use serde_json::{json, Value};

const LIB_RS: &str = "pub struct Plan { pub id: u32 }\npub(crate) struct Hidden;\npub enum Mode {\n    Fast,\n    Slow(u32),\n}\npub const MAX: usize = 3;\npub type Id = String;\npub trait Reader {}\n#[cfg(test)]\nmod tests { pub struct InTest; }\n";

const FILES: [(&str, &str); 17] = [
    ("rust-services/Cargo.toml", "[workspace]\n[workspace.dependencies]\nbase-types = { path = \"shared/base\" }\n"),
    (
        "rust-services/x/Cargo.toml",
        "[package]\nname = \"x-core\"\n[dependencies]\nbase-types.workspace = true\nlocal = { path = \"../local\" }\nserde = \"1\"\n[dev-dependencies]\ntest-only = { path = \"../testonly\" }\n",
    ),
    ("rust-services/local/Cargo.toml", "[package]\nname = \"local-crate\"\n"),
    ("rust-services/shared/base/Cargo.toml", "[package]\nname = \"base-crate\"\n"),
    ("rust-services/testonly/Cargo.toml", "[package]\nname = \"test-only-crate\"\n"),
    ("rust-services/unrelated/Cargo.toml", "[package]\nname = \"unrelated-crate\"\n"),
    ("rust-services/x/src/lib.rs", LIB_RS),
    ("rust-services/x/src/a.rs", "pub const A_FIRST: u8 = 1;\n"),
    ("rust-services/local/src/lib.rs", "pub struct LocalThing;\n"),
    ("rust-services/local/src/tests.rs", "pub struct NotListed;\n"),
    ("rust-services/shared/base/src/lib.rs", "pub trait Base {}\n"),
    ("rust-services/testonly/src/lib.rs", "pub struct TestOnly;\n"),
    ("rust-services/unrelated/src/lib.rs", "pub struct Unrelated;\n"),
    ("docs/contracts/records-schema-fields.json", "{\"tables\": [{\"name\": \"zeta\", \"fields\": [\"id\", \"b\", \"a\"]}, {\"name\": \"alpha\", \"fields\": [\"k\"]}]}"),
    ("docs/contracts/other.json", "{\"tables\": [{\"name\": \"not-read\", \"fields\": []}]}"),
    (
        "deploy/risingwave/schema/30-live.sql",
        "-- CREATE VIEW commented AS SELECT 1;\nCREATE TABLE IF NOT EXISTS t (a int);\ncreate materialized view if not exists mv_roster AS SELECT 1;\nCREATE VIEW v_plain AS SELECT 1;\n",
    ),
    ("deploy/risingwave/schema/10-first.sql", "CREATE MATERIALIZED VIEW mv_first AS SELECT 1;\n"),
];

/// The files of the fixture that are in no list above (a second array keeps the first one's length a fact the compiler checks).
const OUTSIDE: [(&str, &str); 2] = [("deploy/other/x.sql", "CREATE VIEW not_listed AS SELECT 1;\n"), ("README.md", "pub struct NotRust\n")];

fn git(dir: &Path, args: &[&str]) {
    let output = Command::new("git").args(args).current_dir(dir).output().unwrap();
    assert!(output.status.success(), "git {:?}: {}", args, String::from_utf8_lossy(&output.stderr));
}

fn write(dir: &Path, rel: &str, text: &str) {
    let path = dir.join(rel);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

/// A git repo with one commit (on main) holding `files`.
fn committed(files: &[(&str, &str)]) -> tempfile::TempDir {
    let dir = tempfile::TempDir::new().unwrap();
    let root = dir.path();
    git(root, &["init", "-q", "-b", "main"]);
    git(root, &["config", "user.email", "t@example.com"]);
    git(root, &["config", "user.name", "t"]);
    for (rel, text) in files {
        write(root, rel, text);
    }
    git(root, &["add", "-A"]);
    git(root, &["commit", "-q", "-m", "tree"]);
    dir
}

fn fixture() -> tempfile::TempDir {
    let all: Vec<(&str, &str)> = FILES.iter().chain(OUTSIDE.iter()).copied().collect();
    committed(&all)
}

fn inventory(root: &Path, rev: &str, paths: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_doeff-design-gate")).args(["inventory", "--repo"]).arg(root).args(["--rev", rev, "--paths"]).args(paths).output().unwrap()
}

fn expected() -> Value {
    json!({"extracted": {
        "crates": [
            {"name": "x-core", "role": "changed", "dir": "rust-services/x", "items": [
                {"kind": "const", "name": "A_FIRST", "path": "rust-services/x/src/a.rs", "line": 1},
                {"kind": "struct", "name": "Plan", "path": "rust-services/x/src/lib.rs", "line": 1},
                {"kind": "enum", "name": "Mode", "path": "rust-services/x/src/lib.rs", "line": 3, "variants": ["Fast", "Slow"]},
                {"kind": "const", "name": "MAX", "path": "rust-services/x/src/lib.rs", "line": 7},
                {"kind": "type", "name": "Id", "path": "rust-services/x/src/lib.rs", "line": 8},
                {"kind": "trait", "name": "Reader", "path": "rust-services/x/src/lib.rs", "line": 9}]},
            {"name": "local-crate", "role": "dependency", "dir": "rust-services/local", "items": [
                {"kind": "struct", "name": "LocalThing", "path": "rust-services/local/src/lib.rs", "line": 1}]},
            {"name": "base-crate", "role": "dependency", "dir": "rust-services/shared/base", "items": [
                {"kind": "trait", "name": "Base", "path": "rust-services/shared/base/src/lib.rs", "line": 1}]}],
        "stores": [
            {"kind": "table", "name": "alpha", "columns": ["k"]},
            {"kind": "table", "name": "zeta", "columns": ["id", "b", "a"]},
            {"kind": "view", "name": "mv_first", "path": "deploy/risingwave/schema/10-first.sql"},
            {"kind": "view", "name": "mv_roster", "path": "deploy/risingwave/schema/30-live.sql"},
            {"kind": "view", "name": "v_plain", "path": "deploy/risingwave/schema/30-live.sql"}],
        "omitted": 0}})
}

fn stdout_json(output: &Output) -> Value {
    assert_eq!(output.status.code(), Some(0), "{}", String::from_utf8_lossy(&output.stderr));
    serde_json::from_slice(&output.stdout).unwrap_or_else(|error| panic!("stdout is not one JSON value ({}): {}", error, String::from_utf8_lossy(&output.stdout)))
}

#[test]
fn the_inventory_of_the_hy_fixture_is_the_list_the_hy_reference_expects() {
    let dir = fixture();
    let output = inventory(dir.path(), "main", &["rust-services/x/src/lib.rs", "README.md"]);
    assert_eq!(stdout_json(&output), expected());
    assert_eq!(output.stdout.iter().filter(|byte| **byte == b'\n').count(), 1, "one line");
}

#[test]
fn two_inventory_calls_on_one_rev_write_the_same_bytes_and_the_work_tree_is_not_read() {
    let dir = fixture();
    let root = dir.path();
    let paths = ["rust-services/x/src/lib.rs"];
    let first = inventory(root, "main", &paths);
    let second = inventory(root, "main", &paths);
    assert_eq!(first.status.code(), Some(0));
    assert_eq!(first.stdout, second.stdout);
    // A file of the work tree that no commit holds, and a commit-less edit of a committed file, change nothing: only the tree of the rev is read.
    write(root, "rust-services/x/src/extra.rs", "pub struct Uncommitted;\n");
    write(root, "rust-services/x/src/a.rs", "pub const A_FIRST: u8 = 1;\npub const EDITED: u8 = 2;\n");
    let third = inventory(root, "main", &paths);
    assert_eq!(first.stdout, third.stdout);
}

#[test]
fn an_inventory_of_a_tree_without_a_cargo_toml_is_unmeasured_with_exit_zero() {
    let dir = committed(&[("README.md", "nothing\n"), ("src/lib.rs", "pub struct A;\n")]);
    let output = inventory(dir.path(), "main", &["src/lib.rs"]);
    assert_eq!(stdout_json(&output), json!({"unmeasured": "the tree of the rev has no Cargo.toml"}));
}

#[test]
fn an_inventory_at_a_rev_that_names_no_commit_is_unmeasured_with_exit_zero() {
    let dir = fixture();
    let output = inventory(dir.path(), "no-such-rev", &["rust-services/x/src/lib.rs"]);
    let value = stdout_json(&output);
    let reason = value["unmeasured"].as_str().unwrap_or_else(|| panic!("not unmeasured: {}", value));
    assert!(reason.starts_with("the tree of the rev cannot be read"), "{}", reason);
    let missing = inventory(&dir.path().join("not-a-dir"), "main", &[]);
    assert!(stdout_json(&missing)["unmeasured"].as_str().unwrap().starts_with("the tree of the rev cannot be read"));
}

#[test]
fn a_misused_inventory_call_exits_two_with_the_usage() {
    let dir = fixture();
    let no_rev = Command::new(env!("CARGO_BIN_EXE_doeff-design-gate")).args(["inventory", "--repo"]).arg(dir.path()).output().unwrap();
    assert_eq!(no_rev.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&no_rev.stderr).contains("usage"), "{}", String::from_utf8_lossy(&no_rev.stderr));
    let unknown = Command::new(env!("CARGO_BIN_EXE_doeff-design-gate")).args(["inventory", "--rev", "main", "--nope"]).output().unwrap();
    assert_eq!(unknown.status.code(), Some(2));
}
