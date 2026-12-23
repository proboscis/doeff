//! `doeff-linter defk-calls count|gate` — DOEFF126 (a defk called bare) judged on the changed paths only, against the hits the base already had.
//!
//! DOEFF126 reads the whole repo (`ProjectRule::needs_whole_repo`), so neither the commit hook's quick run nor the land gate ran it: agora-controllers put `f49e758fd8a` and `ee15dd9a35b` into main
//! with a bare call of a defk each and only the daily run found them hours later. This is the entry the land gate calls (the same shape as `doeff-complexity count|gate`):
//!
//! - `count [--out <json>]` — run in the base tree: checks that the base can be trusted (the tree is at a commit, no path dependency is missing) and writes the commit and the linter build, and warms
//!   the fact cache of the defk names the gate reads. It does not judge the whole repo: that costs a parse of every Hy file (about 20-40 wall seconds and 60-230 CPU seconds in agora-controllers'
//!   9856 files, measured), and the gate needs the base's hits of the changed files only. It does keep, for each name the base tree defines, the files that spell it (`SpellIndex`): the gate finds the
//!   callers of a changed definition from it and from the files the change touched, so it reads no other file of the repo and needs no cache — cold or warm it costs the same.
//! - `gate --base <rev> --counts <json> --paths <path…>` — run in the tip tree: judges each changed `.hy` file as the editor's one-file run does (the defks it needs are read from the files it imports,
//!   in the working tree, so a defk the change itself defines — in the same file or in another changed file — is known, and the repo's other files are not walked). The hits the base file had are
//!   those of its blob at `--base` (`git cat-file`) judged the same way, so a hit is identified by what it calls bare (`BareCallee`: the definition and the called defk), not by its line, and counted: a second
//!   bare call of the same defk in a file that already had one is new; the same hit moved by an edit, or carried through a rename, is not. A hit whose called defk the change itself made a defk (it was
//!   defined plainly at the base) is new even though the base blob reads the same, because the base blob is read against the tip's defk names.
//! - Exit 0 = no new hit (or nothing to judge — said in one line), 1 = a new hit (printed on stdout), 2 = cannot judge (the reason on stderr; never a silent 0).
//!
//! What cannot be judged: no `--counts` file, a broken one, one written for another rev (`--base` is not the rev `count` ran at) or another linter build, a `--base` that is no commit, a note of the
//! run (a path dependency of `[tool.uv.sources]` that is not beside the checkout — its defks are not in the index), or a read error. `count` stops the same way.

use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;
use std::path::Path;
use std::sync::{Arc, Mutex, OnceLock};

use doeff_complexity::git::{FileRead, GitRepo};
use doeff_indexer::hy_index::HY_EXTENSIONS;
use rayon::prelude::*;
use serde::{Deserialize, Serialize};

use crate::commit_hook::{git, git_toplevel};
use crate::gate_share::{self, Asked, Role, Said, Scope};
use crate::project::batch_memo::{BatchMemo, Reads};
use crate::project::rule::ProjectRule;
use crate::path_dep_flag::PathDependencyDirs;
use crate::project::settings::ProjectSettings;
use crate::project::spell_index::SpellIndex;
use crate::project::spelled_callers::BaseCallers;
use crate::project::{self, bare_calls, facts_cache, path_dependencies, BareCallHit, BareCallee, Finding, ProjectReport};

const PREFIX: &str = "doeff-linter defk-calls: ";
/// Bumped when the shape of the counts file changes (a file of another format is not read).
const FORMAT: u32 = 3;

/// What `count` writes: the base the gate may compare against.
#[derive(Debug, Serialize, Deserialize)]
struct Counts {
    format: u32,
    /// The commit the base tree was at (`git rev-parse HEAD` of the repo `count` ran in).
    rev: String,
    /// The linter build (`INPUT_KEY`): a hit is what this build says, so another build's counts are not compared.
    linter: String,
    /// How many defks the base tree's Hy files define (the names the gate reads from the fact cache `count` warmed).
    defks: usize,
    /// Which of the base tree's Hy files spell each name the tree defines: the gate finds the callers of a changed definition from it instead of reading the repo.
    callers: SpellIndex,
}

/// How a run ends.
#[derive(Debug)]
pub enum Outcome {
    /// Exit 0. The lines are printed on stdout (nothing to say = empty).
    Passed(Vec<String>),
    /// Exit 0 when `new` is empty, else 1. `reads` (what the gate read) is printed on stderr, each new hit with its hint on stdout and their count on stderr.
    Judged { reads: String, new: Vec<Finding> },
    /// Exit 2. The reason, printed on stderr.
    Unjudgeable(String),
}

impl Outcome {
    /// Exit code of the outcome (0 passed or judged with no new hit, 1 new hits, 2 cannot judge) with its lines and new hits printed on stdout and its reads, hit count and reason on stderr.
    pub fn finish(self) -> u8 {
        print(&self.said())
    }

    /// The exit code with the text for stdout and stderr (what `finish` prints).
    fn said(self) -> Said {
        match self {
            Outcome::Passed(lines) => Said { code: 0, out: lines.iter().map(|line| format!("{line}\n")).collect(), err: String::new() },
            Outcome::Judged { reads, new } if new.is_empty() => Said { code: 0, out: String::new(), err: format!("{PREFIX}{reads}\n") },
            Outcome::Judged { reads, new } => Said {
                code: 1,
                out: new.iter().map(|finding| format!("{}:{}: DOEFF126 {}\n  {}\n", finding.rel, finding.range.start.line + 1, finding.message, finding.hint)).collect(),
                err: format!("{PREFIX}{reads}\n{PREFIX}{} new bare call(s) of a defk — the change is refused\n", new.len()),
            },
            Outcome::Unjudgeable(reason) => Said { code: 2, out: String::new(), err: format!("{PREFIX}cannot judge — {reason}\n") },
        }
    }
}

/// Prints what a run says, and returns its exit code.
fn print(said: &Said) -> u8 {
    print!("{}", said.out);
    eprint!("{}", said.err);
    // Said before a host goes on to serve: its own answer does not depend on what happens after.
    let _ = std::io::stdout().flush();
    said.code
}

/// The one rule the gate judges: DOEFF126 (a defk called bare).
fn rules() -> BTreeSet<ProjectRule> {
    BTreeSet::from([ProjectRule::DefkCalledBare])
}

/// Ok when the run has no note and no read error, else the reason the run cannot be trusted.
fn trusted(report: &ProjectReport, root: &Path) -> Result<(), String> {
    if let Some(note) = report.notes.first() {
        return Err(format!("{note}{}", if report.notes.len() > 1 { format!(" (and {} more notes)", report.notes.len() - 1) } else { String::new() }));
    }
    if let Some(error) = report.errors.first() {
        return Err(format!("the run could not read something under {}: {error}", root.display()));
    }
    Ok(())
}

fn rev_of(root: &Path, name: &str) -> Result<String, String> {
    let spec = format!("{name}^{{commit}}");
    git(root, &["rev-parse", "--verify", "--quiet", &spec]).map(|out| String::from_utf8_lossy(&out).trim().to_string()).map_err(|_| format!("--base {name} is not a commit of this repo"))
}

/// The commit the tree is at, refusing a config root that is not the git root (the paths `gate` is given are read from the git root).
fn tree_rev(root: &Path) -> Result<String, String> {
    let toplevel = git_toplevel(root).map_err(|reason| format!("the repo root is not in a git working tree: {reason}"))?;
    if toplevel.canonicalize().ok() != root.canonicalize().ok() {
        return Err(format!("the config root {} is not the git root {} — --paths are read from the git root", root.display(), toplevel.display()));
    }
    git(root, &["rev-parse", "HEAD"]).map(|out| String::from_utf8_lossy(&out).trim().to_string()).map_err(|reason| format!("cannot read HEAD: {reason}"))
}

/// The counts of the base tree, or the reason the base cannot be trusted (not at a commit, or a path dependency is missing).
fn counts_of(root: &Path, named: &PathDependencyDirs) -> Result<Counts, String> {
    let rev = tree_rev(root)?;
    if let Some(note) = path_dependencies::missing_notes(root, named).first() {
        return Err(format!("the base tree cannot be judged: {note}"));
    }
    let files: Vec<(String, std::path::PathBuf)> = project::hy_files::collect(root).into_iter().filter_map(|path| project::relative_path(root, &path).map(|rel| (rel, path))).collect();
    let defks = crate::timing::timed("defk-calls.count", || bare_calls::defk_names_over(root, &rules(), facts_cache::Reach::Whole, &files, Reads::Alone)).len();
    let callers = crate::timing::timed("defk-calls.count.callers", || SpellIndex::build(root, &files));
    Ok(Counts { format: FORMAT, rev, linter: crate::INPUT_KEY.to_string(), defks, callers })
}

/// The base tree's counts as one JSON line on stdout (it also warms the fact cache of the defk names the gate reads).
pub fn count(root: &Path, named: &PathDependencyDirs) -> Outcome {
    match counts_of(root, named).and_then(|counts| serde_json::to_string(&counts).map_err(|error| format!("cannot turn the counts into JSON: {error}"))) {
        Ok(text) => Outcome::Passed(vec![text]),
        Err(reason) => Outcome::Unjudgeable(reason),
    }
}

/// The base tree's counts written to the file `out` (it also warms the fact cache of the defk names the gate reads).
pub fn count_to(root: &Path, named: &PathDependencyDirs, out: &Path) -> Outcome {
    match counts_of(root, named).and_then(|counts| serde_json::to_string(&counts).map_err(|error| format!("cannot turn the counts into JSON: {error}"))).and_then(|text| write_atomic(out, text.as_bytes())) {
        Ok(()) => Outcome::Passed(Vec::new()),
        Err(reason) => Outcome::Unjudgeable(reason),
    }
}

/// Places `bytes` at `path` through a temporary file in the same dir, so a reader never sees half a file.
fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), String> {
    if let Some(parent) = path.parent().filter(|parent| !parent.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent).map_err(|error| format!("cannot create {}: {error}", parent.display()))?;
    }
    let partial = path.with_extension(format!("partial-{}", std::process::id()));
    std::fs::write(&partial, bytes).map_err(|error| format!("cannot write {}: {error}", partial.display()))?;
    std::fs::rename(&partial, path).map_err(|error| {
        let _ = std::fs::remove_file(&partial);
        format!("cannot place {}: {error}", path.display())
    })
}

fn counts_text(path: &Path) -> Result<String, String> {
    std::fs::read_to_string(path).map_err(|error| format!("the counts file {} cannot be read: {error} (run `defk-calls count --out` in the base tree first)", path.display()))
}

/// The counts `text` holds, or the reason they are not those of `base` (`path` is the file it was read from, named in the reason).
fn counts_in(text: &str, path: &Path, base: &str) -> Result<Counts, String> {
    let counts: Counts = serde_json::from_str(text).map_err(|error| format!("the counts file {} is broken: {error}", path.display()))?;
    if counts.format != FORMAT {
        return Err(format!("the counts file {} has format {} (this build reads {FORMAT}) — write it again with `count`", path.display(), counts.format));
    }
    if counts.rev != base {
        return Err(format!("the counts file {} was written at rev {} but --base is {base} — write it again with `count` at the base", path.display(), counts.rev));
    }
    if counts.linter != crate::INPUT_KEY {
        return Err(format!("the counts file {} was written by another linter build ({}) — write it again with `count`", path.display(), counts.linter));
    }
    Ok(counts)
}

/// The changed files to judge: `.hy` files of `--paths` that still exist (a deleted file, and a file of another kind, has nothing to judge). Sorted, each once.
fn files_to_judge(root: &Path, paths: &[String]) -> Vec<String> {
    let mut found: Vec<String> = paths
        .iter()
        .map(|path| path.trim_start_matches("./").to_string())
        .filter(|path| Path::new(path).extension().and_then(|extension| extension.to_str()).is_some_and(|extension| HY_EXTENSIONS.contains(&extension)) && root.join(path).is_file())
        .collect();
    found.sort();
    found.dedup();
    found
}

/// What the tracked files differ by between the base and the tree.
struct Diff {
    /// The path a file had at the base, for the files this change renamed.
    renamed: BTreeMap<String, String>,
    /// The Hy files (paths from the root) the change touched, each side of a rename included: the files whose text the base's index does not describe.
    changed: BTreeSet<String>,
}

/// The tracked files that differ between the base and the tree (`git diff -M --name-status`: `R<score>\t<old>\t<new>`, `M\t<path>`, …).
fn diff_since(root: &Path, base: &str) -> Result<Diff, String> {
    let out = git(root, &["diff", "-M", "--name-status", base, "--"]).map_err(|reason| format!("cannot list the files that differ from {base}: {reason}"))?;
    let text = String::from_utf8_lossy(&out);
    let rows: Vec<Vec<&str>> = text.lines().map(|line| line.split('\t').collect()).collect();
    let renamed = rows.iter().filter(|fields| fields.first().is_some_and(|status| status.starts_with('R'))).filter_map(|fields| Some((fields.get(2)?.to_string(), fields.get(1)?.to_string()))).collect();
    let changed = rows.iter().flat_map(|fields| fields.iter().skip(1)).filter(|rel| project::hy_files::walks_to(&project::hy_files::HY_WALK, rel)).map(|rel| rel.to_string()).collect();
    Ok(Diff { renamed, changed })
}

/// The file's contents at the base: None when the base has no such file (Err with the reason when the blob cannot be read, which is not the same as being absent).
fn blob_at(repo: &GitRepo, base: &str, rel: &str) -> Result<Option<String>, String> {
    match repo.read_blob(&format!("{base}:{rel}")) {
        FileRead::Present(text) => Ok(Some(text)),
        FileRead::Absent => Ok(None),
        FileRead::Unreadable(reason) => Err(format!("{base}:{rel} cannot be read: {reason}")),
    }
}

/// The DOEFF126 hits of one one-file run of `source` as the file `rel` (the defks it needs are read from the working tree), or the reason the run cannot be trusted.
fn hits_in(root: &Path, settings: &ProjectSettings, named: &PathDependencyDirs, callers: BaseCallers<'_>, reads: Reads<'_>, rel: &str, source: &str) -> Result<Vec<BareCallHit>, String> {
    let (report, hits) = project::bare_call_hits(root, settings, named, callers, reads, root.join(rel), source);
    trusted(&report, root).map(|()| hits)
}

/// The new hits of `tip`: those beyond the base's count of the same callee and every one that calls a defk the change made a defk (`fresh`: names including the module).
fn new_among<Hit>(tip: Vec<(Hit, BareCallee)>, base: &[BareCallee], fresh: &BTreeSet<String>) -> Vec<Hit> {
    let mut left: BTreeMap<&BareCallee, usize> = BTreeMap::new();
    base.iter().for_each(|callee| *left.entry(callee).or_default() += 1);
    tip.into_iter()
        .filter(|(_, callee)| {
            if calls_one_of(callee, fresh) {
                return true;
            }
            match left.get_mut(callee) {
                Some(count) if *count > 0 => {
                    *count -= 1;
                    false
                }
                _ => true,
            }
        })
        .map(|(finding, _)| finding)
        .collect()
}

/// Whether the hit calls a defk named in `defks` (names including the module — an argument call names no defk of its own and is never one of them).
fn calls_one_of(callee: &BareCallee, defks: &BTreeSet<String>) -> bool {
    match callee {
        BareCallee::Defk { qualified, .. } => defks.contains(qualified),
        BareCallee::Argument { .. } => false,
    }
}

/// The defks the change made: those of the changed files that their base blobs did not have (names including the module, as a hit's `BareCallee` names its defk).
fn fresh_defks(root: &Path, files: &[(String, Option<String>)]) -> BTreeSet<String> {
    let mut fresh = BTreeSet::new();
    for (rel, blob) in files {
        let Ok(source) = std::fs::read_to_string(root.join(rel)) else { continue };
        let module = project::affected_tests::module_name(root, rel);
        let tip = bare_calls::defk_names_in(&source, &module);
        let base = blob.as_deref().map(|blob| bare_calls::defk_names_in(blob, &module)).unwrap_or_default();
        fresh.extend(tip.not_in(&base));
    }
    fresh
}

/// One changed file's judgment: its new hits, with two flags on its base blob (judged, had a hit) that the gate's reads line counts.
struct FileJudged {
    new: Vec<Finding>,
    base_judged: bool,
    base_had_hits: bool,
}

/// Judges one changed file against its base blob (`blob`: None when the base has no such file), or the reason it cannot be judged.
#[allow(clippy::too_many_arguments)]
fn judged_file(
    root: &Path,
    settings: &ProjectSettings,
    named: &PathDependencyDirs,
    callers: BaseCallers<'_>,
    reads: Reads<'_>,
    file: &str,
    blob: Option<&str>,
    fresh: &BTreeSet<String>,
) -> Result<FileJudged, String> {
    let source = std::fs::read_to_string(root.join(file)).map_err(|error| format!("cannot read {file}: {error}"))?;
    let tip = crate::timing::timed("defk-calls.gate.file", || hits_in(root, settings, named, callers, reads, file, &source)).map_err(|reason| format!("{file} cannot be judged: {reason}"))?;
    // A file with no hit at the tip has nothing that can be new: its base blob is not judged (the usual case, and half of the gate's cost).
    if tip.is_empty() {
        return Ok(FileJudged { new: Vec::new(), base_judged: false, base_had_hits: false });
    }
    let had: Vec<BareCallee> = match blob {
        None => Vec::new(),
        Some(blob) => crate::timing::timed("defk-calls.gate.base", || hits_in(root, settings, named, callers, reads, file, blob))
            .map_err(|reason| format!("the base of {file} cannot be judged: {reason}"))?
            .into_iter()
            .map(|hit| hit.callee)
            .collect(),
    };
    let base_had_hits = !had.is_empty();
    Ok(FileJudged { new: new_among(tip.into_iter().map(|hit| (hit.finding, hit.callee)).collect(), &had, fresh), base_judged: blob.is_some(), base_had_hits })
}

/// What the change touches: the files to judge with their base blobs, and what judging any of them needs to know of the others.
struct Changes {
    renamed: BTreeMap<String, String>,
    changed: BTreeSet<String>,
    /// Each file to judge with its contents at the base (None when the base has no such file), sorted by path.
    blobs: Vec<(String, Option<String>)>,
    fresh: BTreeSet<String>,
}

/// One change of one tree under judgment, with what was read for it kept: the runs that share it (`gate_share`) differ only in the path dependencies and the counts file they are asked with.
struct GateWork<'a> {
    root: &'a Path,
    settings: &'a ProjectSettings,
    base: String,
    paths: &'a [String],
    files: Vec<String>,
    /// The changed files share what they read (the registry, the lists, the modules they import): each is read once for the whole gate, and let go when the gate is done.
    memo: BatchMemo,
    changes: OnceLock<Result<Changes, String>>,
    /// The last counts read, by the text they were read from: the counts files of two rows hold the same text.
    counts: Mutex<Option<(String, Arc<Counts>)>>,
}

impl<'a> GateWork<'a> {
    fn new(root: &'a Path, settings: &'a ProjectSettings, base: &str, paths: &'a [String]) -> Result<Self, String> {
        tree_rev(root)?;
        Ok(Self { root, settings, base: rev_of(root, base)?, paths, files: files_to_judge(root, paths), memo: BatchMemo::default(), changes: OnceLock::new(), counts: Mutex::new(None) })
    }

    fn counts_at(&self, path: &Path) -> Result<Arc<Counts>, String> {
        let text = counts_text(path)?;
        let mut last = self.counts.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some((read, counts)) = last.as_ref() {
            if *read == text {
                return Ok(counts.clone());
            }
        }
        let counts = Arc::new(counts_in(&text, path, &self.base)?);
        *last = Some((text, counts.clone()));
        Ok(counts)
    }

    fn read_changes(&self) -> Result<Changes, String> {
        let Diff { renamed, changed } = diff_since(self.root, &self.base)?;
        let blobs: Vec<(String, Option<String>)> = crate::timing::timed("defk-calls.gate.blobs", || {
            let repo = GitRepo::new(self.root.to_path_buf());
            self.files.iter().map(|file| blob_at(&repo, &self.base, renamed.get(file).unwrap_or(file)).map(|blob| (file.clone(), blob))).collect::<Result<Vec<_>, String>>()
        })?;
        let fresh = crate::timing::timed("defk-calls.gate.fresh", || fresh_defks(self.root, &blobs));
        Ok(Changes { renamed, changed, blobs, fresh })
    }

    /// The outcome of judging the changed files against the base's hits with the path dependencies `named` (what it read and the new hits, or why it cannot judge).
    fn judge(&self, named: &PathDependencyDirs, counts_path: &Path) -> Outcome {
        self.judged(named, counts_path).unwrap_or_else(Outcome::Unjudgeable)
    }

    fn judged(&self, named: &PathDependencyDirs, counts_path: &Path) -> Result<Outcome, String> {
        let counts = self.counts_at(counts_path)?;
        if self.files.is_empty() {
            return Ok(Outcome::Passed(vec![format!("{PREFIX}nothing to judge — none of the {} given path(s) is a changed .hy file that still exists", self.paths.len())]));
        }
        let Changes { renamed, changed, blobs, fresh } = self.changes.get_or_init(|| self.read_changes()).as_ref().map_err(String::clone)?;
        let callers = BaseCallers { index: &counts.callers, changed };
        let reads = Reads::Shared(&self.memo);
        let judge = |(file, blob): &(String, Option<String>)| judged_file(self.root, self.settings, named, callers, reads, file, blob.as_deref(), fresh);
        // The first file is judged alone so the reads most files share (the registry, the lists, the modules a package's files all import) are made once and kept; the rest are judged
        // on every core. A gate of many files is otherwise one serial process that keeps running alone after the land gate's other linters are done (L27790: 75 files, the gate's wall
        // ran past 5 seconds with its CPU less than half the wall). The memo is shared: two threads that miss the same read both make it, the value is the same.
        let judged: Vec<Result<FileJudged, String>> = match blobs.split_first() {
            None => Vec::new(),
            Some((first, rest)) => std::iter::once(judge(first)).chain(rest.par_iter().map(judge).collect::<Vec<_>>()).collect(),
        };
        // The files are judged in their sorted order, so the first that cannot be judged is the one a serial gate would have stopped at.
        let judged: Vec<FileJudged> = judged.into_iter().collect::<Result<_, String>>()?;
        let reads = format!(
            "gate reads — paths={} judged={} base_blobs={} base_judged={} base_hit_files={} fresh_defks={} base_defks={} renamed={} whole_walk=no shared_reads_made={} shared_reads_kept={}",
            self.paths.len(),
            self.files.len(),
            blobs.iter().filter(|(_, blob)| blob.is_some()).count(),
            judged.iter().filter(|one| one.base_judged).count(),
            judged.iter().filter(|one| one.base_had_hits).count(),
            fresh.len(),
            counts.defks,
            renamed.len(),
            self.memo.made(),
            self.memo.kept()
        );
        Ok(Outcome::Judged { reads, new: judged.into_iter().flat_map(|one| one.new).collect() })
    }
}

/// `gate`: judges the changed files against the base's hits, prints the outcome and returns the exit code. A gate of the same change started beside this one shares its reads (`gate_share`).
pub fn gate(root: &Path, settings: &ProjectSettings, named: &PathDependencyDirs, base: &str, counts_path: &Path, paths: &[String]) -> u8 {
    let asked = Asked { named: named.clone(), counts: std::path::absolute(counts_path).unwrap_or_else(|_| counts_path.to_path_buf()) };
    let role = gate_share::join(Scope::of_this_run(root, base, paths), &asked);
    if let Role::Answered(said) = role {
        return print(&said);
    }
    let work = match GateWork::new(root, settings, base, paths) {
        Ok(work) => work,
        Err(reason) => return Outcome::Unjudgeable(reason).finish(),
    };
    let code = work.judge(named, counts_path).finish();
    if let Role::Host(host) = role {
        host.serve(|asked| {
            let mut said = work.judge(&asked.named, &asked.counts).said();
            said.err.push_str(&format!("{PREFIX}judged by the gate run {} started beside this one, with the reads it had made\n", std::process::id()));
            said
        });
    }
    code
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read_counts(path: &Path, base: &str) -> Result<Counts, String> {
        counts_in(&counts_text(path)?, path, base)
    }

    fn keys(items: &[&str]) -> Vec<String> {
        items.iter().map(|item| item.to_string()).collect()
    }

    #[test]
    fn files_to_judge_keeps_the_existing_hy_files_once_and_drops_the_rest() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("a")).unwrap();
        for name in ["a/x.hy", "a/y.hyk", "a/z.py", "a/w.md"] {
            std::fs::write(dir.path().join(name), "").unwrap();
        }
        let given = keys(&["./a/x.hy", "a/x.hy", "a/y.hyk", "a/z.py", "a/w.md", "a/gone.hy"]);
        assert_eq!(files_to_judge(dir.path(), &given), keys(&["a/x.hy", "a/y.hyk"]));
        assert!(files_to_judge(dir.path(), &[]).is_empty());
    }

    fn defk(definition: &str, qualified: &str) -> BareCallee {
        BareCallee::Defk { definition: definition.into(), qualified: qualified.into() }
    }

    #[test]
    fn a_hit_is_new_beyond_the_base_count_of_its_callee_or_when_it_calls_a_defk_the_change_made() {
        let fresh = BTreeSet::from(["app.b.load".to_string()]);
        let base = [defk("run", "app.a.fetch")];
        let tip = vec![
            ("kept", defk("run", "app.a.fetch")),
            ("second", defk("run", "app.a.fetch")),
            ("made-a-defk", defk("run", "app.b.load")),
            ("same-short-name-elsewhere", defk("run", "app.c.load")),
            ("argument", BareCallee::Argument { definition: "run".into(), param: "load".into() }),
        ];
        assert_eq!(new_among(tip, &base, &fresh), vec!["second", "made-a-defk", "same-short-name-elsewhere", "argument"]);
        let base = [defk("run", "app.c.load"), BareCallee::Argument { definition: "run".into(), param: "load".into() }];
        let tip = vec![("same-short-name-elsewhere", defk("run", "app.c.load")), ("argument", BareCallee::Argument { definition: "run".into(), param: "load".into() })];
        assert!(new_among(tip, &base, &fresh).is_empty(), "a hit of the base whose callee only shares the fresh defk's short name is not new");
    }

    #[test]
    fn a_rev_that_is_not_a_counts_rev_is_refused_with_both_revs_in_the_reason() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("counts.json");
        let counts = Counts { format: FORMAT, rev: "aaa".into(), linter: crate::INPUT_KEY.to_string(), defks: 0, callers: SpellIndex::default() };
        std::fs::write(&path, serde_json::to_string(&counts).unwrap()).unwrap();
        assert!(read_counts(&path, "aaa").is_ok());
        let reason = read_counts(&path, "bbb").unwrap_err();
        assert!(reason.contains("aaa") && reason.contains("bbb"), "{reason}");
    }

    #[test]
    fn counts_of_another_format_or_linter_build_or_a_broken_file_are_refused() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("counts.json");
        let mut counts = Counts { format: FORMAT + 1, rev: "aaa".into(), linter: crate::INPUT_KEY.to_string(), defks: 0, callers: SpellIndex::default() };
        std::fs::write(&path, serde_json::to_string(&counts).unwrap()).unwrap();
        assert!(read_counts(&path, "aaa").unwrap_err().contains("format"));
        counts.format = FORMAT;
        counts.linter = "another-build".into();
        std::fs::write(&path, serde_json::to_string(&counts).unwrap()).unwrap();
        assert!(read_counts(&path, "aaa").unwrap_err().contains("another linter build"));
        std::fs::write(&path, "{ nope").unwrap();
        assert!(read_counts(&path, "aaa").unwrap_err().contains("broken"));
        assert!(read_counts(&dir.path().join("absent.json"), "aaa").unwrap_err().contains("cannot be read"));
    }

    #[test]
    fn the_atomic_write_places_the_whole_file_and_creates_the_dir() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("deep/er/counts.json");
        write_atomic(&path, b"{}").unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "{}");
        assert_eq!(std::fs::read_dir(path.parent().unwrap()).unwrap().count(), 1, "no partial file is left");
    }
}
