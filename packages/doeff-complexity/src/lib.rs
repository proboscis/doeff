//! `doeff-complexity`: Hy cyclomatic complexity counter and merge/commit ratchet gate.
//!
//! Subcommands:
//! - `count [--repo <dir>] [--rev <rev>] [--out <file>]`
//!   Measures all production `.hy` files and writes compact aggregate JSON (`summary` + per-module
//!   aggregates) to `--out` or stdout.
//! - `gate --base <commit> --counts <file> [--repo <dir>] --paths [path...]`
//!   Merge-time charter gate mode: reads thresholds from `<base>:repo-charter.toml`, reads base
//!   aggregates from `--counts`, measures changed working-tree `.hy` files, and reads base blobs
//!   only when needed for exact type/function comparison.
//! - `gate --staged [--base <commit>] [--repo <dir>] [--paths [path...]]`
//!   Commit-hook mode: compares `<base>` (default `HEAD`) and the git index (`:0:<path>`) via one
//!   `git cat-file --batch`, without requiring a `--counts` file.
//!
//! Exit codes:
//! - `0`: pass (or `count` succeeded)
//! - `1`: rejected (violations printed on stdout)
//! - `2`: cannot judge / unreadable input (reason printed on stderr, with the line of `land_gate::Unparsed` when a changed file has a syntax error)
#![forbid(unsafe_code)]

pub mod charter;
pub mod counts;
pub mod git;
pub mod judge;
pub mod land_gate;
pub mod measure;

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use charter::{parse_gate_thresholds, parse_optional_thresholds, OptionalThresholds};
use counts::{CountsBuilder, CountsFile};
use git::{FileRead, GitRepo};
use judge::{judge_changes, Violation};
use land_gate::Unparsed;
use measure::{is_prod_hy, measure_source, normalize_path, FileMetrics};

const CHARTER_FILE: &str = "repo-charter.toml";

/// Outcome of one CLI invocation.
pub enum CliOutcome {
    Pass,
    Reject(Vec<Violation>),
    Unjudgeable(String),
    /// A changed file has a syntax error, so it cannot be judged.
    Unparsed(Unparsed),
}

impl From<CliOutcome> for ExitCode {
    fn from(outcome: CliOutcome) -> Self {
        match outcome {
            CliOutcome::Pass => ExitCode::SUCCESS,
            CliOutcome::Reject(violations) => {
                for v in &violations {
                    println!("{}", v);
                }
                println!(
                    "doeff-complexity: {} violation(s) — the change is refused",
                    violations.len()
                );
                ExitCode::from(1)
            }
            CliOutcome::Unjudgeable(reason) => {
                eprintln!("doeff-complexity: cannot judge — {}", reason);
                ExitCode::from(2)
            }
            CliOutcome::Unparsed(file) => {
                eprintln!("doeff-complexity: cannot judge — {}\n{}", file.reason, file.line());
                ExitCode::from(2)
            }
        }
    }
}

enum Command {
    Count(CountArgs),
    Gate(GateArgs),
    Help,
}

struct CountArgs {
    repo: PathBuf,
    rev: Option<String>,
    out: Option<PathBuf>,
}

struct GateArgs {
    repo: PathBuf,
    base: Option<String>,
    counts: Option<PathBuf>,
    staged: bool,
    paths: Vec<String>,
    has_paths_flag: bool,
}

fn usage() -> &'static str {
    "usage:\n  \
     doeff-complexity count [--repo <dir>] [--rev <rev>] [--out <path>]\n  \
     doeff-complexity gate --base <commit> --counts <path> [--repo <dir>] --paths [path...]\n  \
     doeff-complexity gate --staged [--base <commit>] [--repo <dir>] [--paths [path...]]"
}

fn parse_args(mut given: impl Iterator<Item = String>) -> Result<Command, String> {
    let Some(sub) = given.next() else {
        return Err(format!("subcommand required (count or gate)\n{}", usage()));
    };
    match sub.as_str() {
        "-h" | "--help" | "help" => Ok(Command::Help),
        "count" => parse_count_args(given).map(Command::Count),
        "gate" => parse_gate_args(given).map(Command::Gate),
        other => Err(format!("unknown subcommand {:?}\n{}", other, usage())),
    }
}

fn parse_count_args(mut given: impl Iterator<Item = String>) -> Result<CountArgs, String> {
    let mut repo = PathBuf::from(".");
    let mut rev = None;
    let mut out = None;
    while let Some(word) = given.next() {
        match word.as_str() {
            "--repo" => repo = PathBuf::from(given.next().ok_or("--repo needs a directory")?),
            "--rev" => rev = Some(given.next().ok_or("--rev needs a git revision")?),
            "--out" => out = Some(PathBuf::from(given.next().ok_or("--out needs a path")?)),
            other => return Err(format!("unknown argument {:?} for count\n{}", other, usage())),
        }
    }
    Ok(CountArgs { repo, rev, out })
}

fn parse_gate_args(mut given: impl Iterator<Item = String>) -> Result<GateArgs, String> {
    let mut repo = PathBuf::from(".");
    let mut base = None;
    let mut counts = None;
    let mut staged = false;
    let mut paths = Vec::new();
    let mut has_paths_flag = false;
    while let Some(word) = given.next() {
        match word.as_str() {
            "--repo" => repo = PathBuf::from(given.next().ok_or("--repo needs a directory")?),
            "--base" => base = Some(given.next().ok_or("--base needs a commit")?),
            "--counts" => {
                counts = Some(PathBuf::from(given.next().ok_or("--counts needs a path")?))
            }
            "--staged" => staged = true,
            "--paths" => {
                has_paths_flag = true;
                paths.extend(given.by_ref());
            }
            other => return Err(format!("unknown argument {:?} for gate\n{}", other, usage())),
        }
    }
    if !staged && base.is_none() {
        return Err("--base is required unless --staged is set".to_string());
    }
    if !staged && counts.is_none() {
        return Err("--counts <path> or --staged is required".to_string());
    }
    Ok(GateArgs { repo, base, counts, staged, paths, has_paths_flag })
}

fn read_charter_optional(git: &GitRepo, rev: Option<&str>) -> Result<OptionalThresholds, String> {
    let read = match rev {
        Some(commit) => git.read_blob(&format!("{}:{}", commit, CHARTER_FILE)),
        None => git.read_worktree(CHARTER_FILE),
    };
    match read {
        FileRead::Present(text) => parse_optional_thresholds(&text),
        FileRead::Absent => Ok(OptionalThresholds::default()),
        FileRead::Unreadable(reason) => Err(format!("cannot read {}: {}", CHARTER_FILE, reason)),
    }
}

fn run_count(args: CountArgs) -> CliOutcome {
    let git = GitRepo::new(args.repo);
    let resolved_rev = match &args.rev {
        Some(rev) => match git.resolve_commit(rev) {
            Ok(sha) => Some(sha),
            Err(reason) => return CliOutcome::Unjudgeable(reason),
        },
        None => None,
    };

    let thresholds = match read_charter_optional(&git, resolved_rev.as_deref()) {
        Ok(t) => t,
        Err(reason) => return CliOutcome::Unjudgeable(reason),
    };

    let paths = match &resolved_rev {
        Some(commit) => git.list_tree_prod_hy(commit),
        None => git.list_tracked_prod_hy(),
    };
    let paths = match paths {
        Ok(p) => p,
        Err(reason) => return CliOutcome::Unjudgeable(reason),
    };

    let mut builder = CountsBuilder::new(thresholds);
    for path in paths {
        let read = match &resolved_rev {
            Some(commit) => git.read_blob(&format!("{}:{}", commit, path)),
            None => git.read_worktree(&path),
        };
        let src = match read {
            FileRead::Present(text) => text,
            FileRead::Absent => {
                return CliOutcome::Unjudgeable(format!(
                    "{}: tracked file is missing from working tree",
                    path
                ));
            }
            FileRead::Unreadable(reason) => return CliOutcome::Unjudgeable(reason),
        };
        let metrics = match measure_source(&path, &src) {
            Ok(m) => m,
            Err(reason) => return CliOutcome::Unjudgeable(reason),
        };
        builder.add(path, &metrics);
    }

    let counts = builder.finish();
    let json = match counts.to_json_string() {
        Ok(s) => s,
        Err(reason) => return CliOutcome::Unjudgeable(reason),
    };

    match args.out {
        Some(out_path) => {
            if let Some(parent) = out_path.parent() {
                if !parent.as_os_str().is_empty() {
                    if let Err(err) = std::fs::create_dir_all(parent) {
                        return CliOutcome::Unjudgeable(format!(
                            "cannot create {}: {}",
                            parent.display(),
                            err
                        ));
                    }
                }
            }
            if let Err(err) = write_atomic(&out_path, json.as_bytes()) {
                return CliOutcome::Unjudgeable(format!(
                    "cannot write {}: {}",
                    out_path.display(),
                    err
                ));
            }
        }
        None => {
            print!("{}", json);
        }
    }
    CliOutcome::Pass
}

fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let tmp_name = format!(
        ".{}.{}.tmp",
        path.file_name().and_then(|s| s.to_str()).unwrap_or("counts"),
        std::process::id()
    );
    let tmp = path.with_file_name(tmp_name);
    std::fs::write(&tmp, bytes)?;
    if let Err(err) = std::fs::rename(&tmp, path) {
        let _ = std::fs::remove_file(&tmp);
        return Err(err);
    }
    Ok(())
}

fn read_base_thresholds(git: &GitRepo, base_commit: &str) -> Result<charter::Thresholds, String> {
    match git.read_blob(&format!("{}:{}", base_commit, CHARTER_FILE)) {
        FileRead::Present(text) => parse_gate_thresholds(&text),
        FileRead::Absent => Err(format!("{} does not exist at base {}", CHARTER_FILE, base_commit)),
        FileRead::Unreadable(reason) => {
            Err(format!("cannot read {} at base {}: {}", CHARTER_FILE, base_commit, reason))
        }
    }
}

fn run_gate_counts(args: GateArgs) -> CliOutcome {
    let git = GitRepo::new(args.repo);
    let base_ref = args.base.as_deref().unwrap_or("HEAD");
    let base_commit = match git.resolve_commit(base_ref) {
        Ok(sha) => sha,
        Err(reason) => return CliOutcome::Unjudgeable(reason),
    };
    let thresholds = match read_base_thresholds(&git, &base_commit) {
        Ok(t) => t,
        Err(reason) => return CliOutcome::Unjudgeable(reason),
    };
    let counts_path = match &args.counts {
        Some(p) => p,
        None => return CliOutcome::Unjudgeable("--counts is required".to_string()),
    };
    let counts = match CountsFile::read_file(counts_path) {
        Ok(c) => c,
        Err(reason) => return CliOutcome::Unjudgeable(reason),
    };

    // Normalize and filter passed paths to production .hy files.
    let mut prod_paths: Vec<String> = args
        .paths
        .iter()
        .map(|p| normalize_path(p))
        .filter(|p| is_prod_hy(p))
        .collect();
    prod_paths.sort();
    prod_paths.dedup();

    let mut reads = GateReads { paths: prod_paths.len(), ..GateReads::default() };
    let outcome = judge_gate_counts(&git, &base_commit, thresholds, &counts, &prod_paths, &mut reads);
    eprintln!("{}", reads);
    outcome
}

/// What one counts-mode gate read: written as one line on stderr after the judgment, so a slow land can be traced to its reads.
#[derive(Default)]
struct GateReads {
    /// Production `.hy` paths among `--paths`.
    paths: usize,
    /// Changed paths still in the work tree whose base module `counts.json` holds.
    counts_hits: usize,
    /// Base blobs read and measured (`<base>:<path>` through `git cat-file --batch`).
    base_blob_reads: usize,
    /// Paths of `--paths` that the work tree no longer has (removed, or the source of a rename).
    removed: usize,
    /// Removed paths whose base blob was read (a rename source, or a source of what moved into another file).
    removed_read: usize,
    /// `git diff -M` runs to find renames.
    rename_scans: usize,
}

impl std::fmt::Display for GateReads {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "doeff-complexity: gate reads — paths={} counts_hits={} base_blob_reads={} removed={} removed_skipped={} rename_scans={}",
            self.paths,
            self.counts_hits,
            self.base_blob_reads,
            self.removed,
            self.removed - self.removed_read,
            self.rename_scans
        )
    }
}

/// Reads and measures the base blobs of `paths` into `into` (a path `counts.json` holds but the base lacks is left out: the counts are
/// from an older commit, and judging without that base only adds violations).
fn load_base_blobs(
    git: &GitRepo,
    base_commit: &str,
    paths: &BTreeSet<String>,
    removed: &BTreeSet<String>,
    into: &mut BTreeMap<String, FileMetrics>,
    reads: &mut GateReads,
) -> Result<(), String> {
    for base_path in paths {
        reads.base_blob_reads += 1;
        if removed.contains(base_path) {
            reads.removed_read += 1;
        }
        match git.read_blob(&format!("{}:{}", base_commit, base_path)) {
            FileRead::Present(src) => {
                into.insert(base_path.clone(), measure_source(base_path, &src)?);
            }
            FileRead::Absent => {}
            FileRead::Unreadable(reason) => return Err(reason),
        }
    }
    Ok(())
}

/// Measures the contents of a changed file after the change (the one failure of the measure is a syntax error).
fn measure_after(path: &str, src: &str) -> Result<FileMetrics, Unparsed> {
    measure_source(path, src).map_err(|reason| Unparsed { path: path.to_string(), reason })
}

fn judge_gate_counts(
    git: &GitRepo,
    base_commit: &str,
    thresholds: charter::Thresholds,
    counts: &CountsFile,
    prod_paths: &[String],
    reads: &mut GateReads,
) -> CliOutcome {
    if prod_paths.is_empty() {
        return CliOutcome::Pass;
    }

    // Measure post-change working tree content for every changed prod .hy path.
    let mut after_files: BTreeMap<String, FileMetrics> = BTreeMap::new();
    let mut removed: BTreeSet<String> = BTreeSet::new();
    for path in prod_paths {
        match git.read_worktree(path) {
            FileRead::Present(src) => match measure_after(path, &src) {
                Ok(m) => {
                    after_files.insert(path.clone(), m);
                }
                Err(file) => return CliOutcome::Unparsed(file),
            },
            FileRead::Absent => {
                removed.insert(path.clone());
            }
            FileRead::Unreadable(reason) => return CliOutcome::Unjudgeable(reason),
        }
    }
    reads.removed = removed.len();

    // Detect git renames (-M) only when a file in the work tree is absent from counts: a rename's destination is such a file, so
    // without one no rename can map an after file to its old path. The scan over the given paths needs a given removed path (a
    // rename's source); a new file it leaves unmapped is looked up once over all `*.hy`.
    let new_files: Vec<String> =
        after_files.keys().filter(|p| !counts.modules.contains_key(*p)).cloned().collect();
    let mut rename_map: BTreeMap<String, String> = BTreeMap::new();
    if !new_files.is_empty() {
        if !removed.is_empty() {
            let pathspecs: Vec<String> = removed.iter().chain(new_files.iter()).cloned().collect();
            reads.rename_scans += 1;
            match git.renames_vs_worktree(base_commit, &pathspecs) {
                Ok(found) => rename_map = found,
                Err(reason) => return CliOutcome::Unjudgeable(reason),
            }
        }
        if new_files.iter().any(|p| !rename_map.contains_key(p)) {
            reads.rename_scans += 1;
            match git.renames_vs_worktree(base_commit, &[]) {
                Ok(all_renames) => {
                    for p in after_files.keys() {
                        if let Some(old) = all_renames.get(p) {
                            rename_map.insert(p.clone(), old.clone());
                        }
                    }
                }
                Err(reason) => return CliOutcome::Unjudgeable(reason),
            }
        }
    }

    // Base module WMC map directly from counts (no git blob reads needed for module checks).
    let mut base_module_wmcs: BTreeMap<String, usize> = BTreeMap::new();
    for path in after_files.keys() {
        let base_path = rename_map.get(path).unwrap_or(path);
        if let Some(agg) = counts.modules.get(base_path) {
            reads.counts_hits += 1;
            base_module_wmcs.insert(base_path.clone(), agg.wmc);
        }
    }

    let over = |m: &FileMetrics| m.fn_max() > thresholds.max_fn_cc || m.type_max() >= thresholds.max_type_wmc;
    let mut base_files: BTreeMap<String, FileMetrics> = BTreeMap::new();
    if after_files.values().any(over) {
        // (a) The base of each after file over F or T: its own functions and types are compared with these.
        let own: BTreeSet<String> = after_files
            .iter()
            .filter(|(_, after)| over(after))
            .map(|(path, _)| rename_map.get(path).unwrap_or(path).clone())
            .filter(|base_path| counts.modules.contains_key(base_path))
            .collect();
        if let Err(reason) = load_base_blobs(git, base_commit, &own, &removed, &mut base_files, reads) {
            return CliOutcome::Unjudgeable(reason);
        }
        // (b) Any other changed path, removed path, or rename source whose counts entry has a function over F or a type at or over T
        // can only supply a function or type that left its file (the judge's deleted pool). The pool is consulted only for an after
        // function over F or type at or over T that its own base lacks; without one, those bases change no verdict and are not read
        // (a land that removes hundreds of files reads none of them).
        let departed: BTreeSet<String> = prod_paths
            .iter()
            .chain(rename_map.values())
            .filter(|path| !own.contains(*path))
            .filter(|path| {
                counts.modules.get(*path).is_some_and(|agg| {
                    agg.fn_max > thresholds.max_fn_cc || agg.type_max >= thresholds.max_type_wmc
                })
            })
            .cloned()
            .collect();
        if !departed.is_empty() && judge::reads_departed(thresholds, &base_files, &after_files, &rename_map) {
            eprintln!(
                "charter-gate-note: complexity-hy reads the base of {} more path(s) ({} removed) — a function over {} or a type at or over {} is not in its own base file, so it is matched against what left the other changed files",
                departed.len(),
                departed.iter().filter(|p| removed.contains(*p)).count(),
                thresholds.max_fn_cc,
                thresholds.max_type_wmc
            );
            if let Err(reason) = load_base_blobs(git, base_commit, &departed, &removed, &mut base_files, reads) {
                return CliOutcome::Unjudgeable(reason);
            }
        }
    }

    let violations =
        judge_changes(thresholds, &base_module_wmcs, &base_files, &after_files, &rename_map);
    if violations.is_empty() {
        CliOutcome::Pass
    } else {
        CliOutcome::Reject(violations)
    }
}

fn run_gate_staged(args: GateArgs) -> CliOutcome {
    let git = GitRepo::new(args.repo);
    let base_ref = args.base.as_deref().unwrap_or("HEAD");
    let base_commit = match git.resolve_commit(base_ref) {
        Ok(sha) => sha,
        Err(reason) => return CliOutcome::Unjudgeable(reason),
    };
    let thresholds = match read_base_thresholds(&git, &base_commit) {
        Ok(t) => t,
        Err(reason) => return CliOutcome::Unjudgeable(reason),
    };

    let staged_diff = match git.staged_changes(&base_commit) {
        Ok(res) => res,
        Err(reason) => return CliOutcome::Unjudgeable(reason),
    };
    let rename_map = staged_diff.renames;

    let target_paths: Vec<String> = if args.has_paths_flag {
        let mut requested: BTreeSet<String> = args
            .paths
            .iter()
            .map(|p| normalize_path(p))
            .filter(|p| is_prod_hy(p))
            .collect();
        // Include rename sources for any requested rename destination.
        let extra_old: Vec<String> = requested
            .iter()
            .filter_map(|p| rename_map.get(p).cloned())
            .collect();
        requested.extend(extra_old);
        requested
            .into_iter()
            .filter(|p| staged_diff.base_regular.contains(p) || staged_diff.index_regular.contains(p))
            .collect()
    } else {
        staged_diff.paths
    };

    if target_paths.is_empty() {
        return CliOutcome::Pass;
    }

    let mut base_files: BTreeMap<String, FileMetrics> = BTreeMap::new();
    let mut base_module_wmcs: BTreeMap<String, usize> = BTreeMap::new();
    let mut after_files: BTreeMap<String, FileMetrics> = BTreeMap::new();

    for path in &target_paths {
        // Read HEAD / base version via cat-file --batch (regular files only).
        if staged_diff.base_regular.contains(path) {
            match git.read_blob(&format!("{}:{}", base_commit, path)) {
                FileRead::Present(src) => match measure_source(path, &src) {
                    Ok(m) => {
                        base_module_wmcs.insert(path.clone(), m.module_wmc);
                        base_files.insert(path.clone(), m);
                    }
                    Err(reason) => return CliOutcome::Unjudgeable(reason),
                },
                FileRead::Absent => {}
                FileRead::Unreadable(reason) => return CliOutcome::Unjudgeable(reason),
            }
        }

        // Read staged index version (`:0:<path>`) via the same cat-file --batch (regular files only).
        if staged_diff.index_regular.contains(path) {
            match git.read_blob(&format!(":0:{}", path)) {
                FileRead::Present(src) => match measure_after(path, &src) {
                    Ok(m) => {
                        after_files.insert(path.clone(), m);
                    }
                    Err(file) => return CliOutcome::Unparsed(file),
                },
                FileRead::Absent => {}
                FileRead::Unreadable(reason) => return CliOutcome::Unjudgeable(reason),
            }
        }
    }

    let violations =
        judge_changes(thresholds, &base_module_wmcs, &base_files, &after_files, &rename_map);
    if violations.is_empty() {
        CliOutcome::Pass
    } else {
        CliOutcome::Reject(violations)
    }
}

/// Shared CLI entry point called by both `doeff-complexity` and `doeff-linter complexity`.
pub fn run_cli(args: impl Iterator<Item = String>) -> ExitCode {
    let outcome = match parse_args(args) {
        Ok(Command::Help) => {
            println!("{}", usage());
            CliOutcome::Pass
        }
        Ok(Command::Count(c)) => run_count(c),
        Ok(Command::Gate(g)) if g.staged => run_gate_staged(g),
        Ok(Command::Gate(g)) => run_gate_counts(g),
        Err(reason) => CliOutcome::Unjudgeable(reason),
    };
    outcome.into()
}
