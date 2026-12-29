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

mod change;
mod counts;
mod judge;
mod outcome;
mod reads_note;
mod tree;

use std::path::Path;
use std::sync::Arc;

use change::Change;
use counts::BaseCounts;
use judge::{FileJudge, OneFileRun, Stopped};
use outcome::PREFIX;
use reads_note::{JudgedBy, ReadsSince};

use doeff_indexer::hy_index::source_forms::KeptForms;

use crate::gate_share::{self, Asked, CpuBudget, Role, Said, Scope, GUEST_THREADS};
use crate::path_dep_flag::PathDependencyDirs;
use crate::project::batch_memo::{BatchMemo, Reads};
use crate::project::settings::ProjectSettings;
use crate::project::spelled_callers::BaseCallers;

pub use counts::{count, count_to};
pub use outcome::Outcome;

/// One change of one tree under judgment, with what was read for it kept: the runs that share it (`gate_share`) differ only in the path dependencies and the counts file they are asked with.
struct GateWork<'a> {
    settings: &'a ProjectSettings,
    change: Change<'a>,
    counts: BaseCounts,
    /// The changed files share what they read (the registry, the lists, the modules they import): each is read once for the whole gate, and let go when the gate is done.
    memo: BatchMemo,
    /// The questions asked of one source share its parse, in this run and in those of the guests.
    forms: Arc<KeptForms>,
}

impl<'a> GateWork<'a> {
    /// The work of judging `paths` of the tree `root` against the commit `base`, or the reason there is none to do (`Change::since`).
    fn new(root: &'a Path, settings: &'a ProjectSettings, base: &str, paths: &[String]) -> Result<Self, String> {
        let change = Change::since(root, base, paths)?;
        let counts = BaseCounts::of(change.base.clone());
        Ok(Self { settings, change, counts, memo: BatchMemo::default(), forms: KeptForms::open() })
    }

    /// The outcome of judging the changed files against the base's hits as it was asked (what it read and the new hits, or why it cannot judge), or None when it was judged for a guest and this process's
    /// CPU limit came near.
    fn judge(&self, asked: &Asked, by: JudgedBy) -> Option<Outcome> {
        match self.judged(&asked.named, &asked.counts, by) {
            Ok(outcome) => Some(outcome),
            Err(Stopped::Cannot(reason)) => Some(Outcome::Unjudgeable(reason)),
            Err(Stopped::NoRoom) => None,
        }
    }

    /// The outcome of a judgment that could be made with the path dependencies `named` and the counts file at `counts_path`, or why it was not.
    fn judged(&self, named: &PathDependencyDirs, counts_path: &Path, by: JudgedBy) -> Result<Outcome, Stopped> {
        let since = ReadsSince::now(self.forms.reads());
        let counts = self.counts.at(counts_path)?;
        if self.change.files.is_empty() {
            return Ok(Outcome::Passed(vec![format!("{PREFIX}nothing to judge — none of the {} given path(s) is a changed .hy file that still exists", self.change.given)]));
        }
        let touched = self.change.touched()?;
        let callers = BaseCallers { index: &counts.callers, changed: &touched.changed };
        let may_go_on: fn() -> bool = match by {
            JudgedBy::Itself => || true,
            JudgedBy::GateBeside(_) => || CpuBudget::of_this_process().may_go_on(),
        };
        let run = OneFileRun { root: self.change.root, settings: self.settings, named, callers, reads: Reads::Shared(&self.memo) };
        let judge = FileJudge { run, may_go_on };
        let judged = judge.judge_all(touched)?;
        let reads = format!(
            "gate reads — paths={} judged={} base_blobs={} base_judged={} base_hit_files={} fresh_defks={} base_defks={} renamed={} whole_walk=no shared_reads_made={} shared_reads_kept={}",
            self.change.given,
            touched.files.len(),
            touched.files.iter().filter(|file| file.at_base.is_some()).count(),
            judged.iter().filter(|one| one.base_judged).count(),
            judged.iter().filter(|one| one.base_had_hits).count(),
            touched.fresh.len(),
            counts.defks,
            touched.renamed,
            self.memo.made(),
            self.memo.kept()
        );
        Ok(Outcome::Judged { reads, note: since.note(by), new: judged.into_iter().flat_map(|one| one.new).collect() })
    }

    /// What a gate started beside this one says: its judgment made from the reads kept here, with a line on stderr that tells so (None when it was not judged to the end: the guest judges for itself).
    fn said_to_guest(&self, asked: &Asked) -> Option<Said> {
        let few = rayon::ThreadPoolBuilder::new().num_threads(GUEST_THREADS).build().ok()?;
        let mut said = few.install(|| self.judge(asked, JudgedBy::GateBeside(std::process::id())))?.said();
        said.err.push_str(&format!("{PREFIX}judged by the gate run {} started beside this one, with the reads it had made\n", std::process::id()));
        Some(said)
    }
}

/// The exit code of judging the changed files against the base's hits, after printing the outcome on stdout and stderr (a gate of the same change started beside this one shares its reads — `gate_share`).
pub fn gate(root: &Path, settings: &ProjectSettings, named: &PathDependencyDirs, base: &str, counts_path: &Path, paths: &[String]) -> u8 {
    let asked = Asked { named: named.clone(), counts: std::path::absolute(counts_path).unwrap_or_else(|_| counts_path.to_path_buf()) };
    let mut host = match gate_share::join(Scope::of_this_run(root, base, paths), &asked) {
        Role::Answered(said) => return outcome::print(&said),
        Role::Host(host) => Some(host),
        Role::Alone => None,
    };
    let work = match GateWork::new(root, settings, base, paths) {
        Ok(work) => work,
        Err(reason) => return Outcome::Unjudgeable(reason).finish(),
    };
    // A run is never stopped on the way of its own judgment (`JudgedBy::Itself`).
    if let Some(said) = host.as_mut().and_then(|host| host.hand_over(&asked)) {
        return outcome::print(&said);
    }
    let judge = || work.judge(&asked, JudgedBy::Itself);
    let outcome = match &mut host {
        Some(host) => host.watch_while(judge),
        None => judge(),
    }
    .unwrap_or_else(|| Outcome::Unjudgeable("the CPU limit came near".to_string()));
    // A run that judged no file has no reads to share, nor a cost to tell a guest's by.
    let host = host.filter(|_| matches!(outcome, Outcome::Judged { .. }));
    let code = outcome.finish();
    if let Some(host) = host {
        host.serve(|asked| work.said_to_guest(asked));
    }
    code
}
