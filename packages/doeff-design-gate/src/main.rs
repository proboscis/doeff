//! doeff-design-gate — the merge-time gate of DOEFF212 (a type changes only with its design evidence), DOEFF213 (values that stand in for a type), DOEFF214 (the
//! ledgers only shrink), DOEFF215 (a type the change made is at most 5 fields wide), and DOEFF216 (a field an existing type gains is used by its own module). Called by the repo-charter gate before a merge (`exec doeff-design-gate --base {base} --paths {paths}`) and by the commit hook.
//!
//! Why a separate binary: the gate has 5 seconds, and doeff-linter builds the project's facts (minutes on a cold tree) even for one file. This binary reads only the
//! changed paths, their sibling evidence, and the declaration, ledgers, and approvals at the base — never the facts.
//!
//! The tree after the change is the work tree by default; `--index` reads the staged index instead (the one `GIT_INDEX_FILE` names, as a commit hook is given) and
//! `--head <commit>` reads a commit (the tip a push hook pushes), so a hook judges what it commits or pushes, not a work tree that differs from it.
//!
//! Exit code: 0 = pass, 1 = refuse (the reasons on stdout), 2 = cannot judge (the reason on stderr — the gate holds the change; nothing passes unjudged).
//!
//! `--format json` writes the verdict, the hits, and the facts of the changed types (width, gained fields, fields the defining module never touches, LCOM4 before and
//! after) as one JSON object on stdout, with the same exit code; `--classify-trigger` adds whether the change needs the Tier 2 SRP review and why
//! (`srp_review_required`, `triggers`). DOEFF217 (LCOM4 rose) refuses by default; `--disable DOEFF217` keeps it to the facts (the way back without a pin change).
//!
//! `--timings` writes the milliseconds of the run's stages (open, the declaration's listing, reading and parsing, facts, the ledgers' load, judging, output) as one JSON
//! object on stderr after the outcome (src/timings.rs), with `reads`: the files read at the base (`base_blob_reads`) and the modules of the population the change
//! removed, judged without reading their base (`removed_modules_skipped`). The refusal line of the text format ends with the same two counts.
//!
//! `doeff-design-gate cohesion …` writes the EntityCohesionIR measures (k_fn, LCOM4 + TCC, k_mod / k_mod*, carrier branches, ResponsibilitySpec) of files or of
//! the changed paths as one JSON object (src/cohesion.rs) — facts only, read from the source alone.
#![forbid(unsafe_code)]

mod cohesion;
mod declaration;
mod facts;
mod git;
mod judge;
mod timings;

use std::path::PathBuf;
use std::process::ExitCode;

use facts::{Fact, Trigger};
use git::ReadSource;
use judge::Hit;
use serde::Serialize;
use timings::Clock;

/// The outcome of one run.
enum Verdict {
    Pass,
    Reject(Vec<Hit>),
    Unjudgeable(String),
}

/// How the outcome is written.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Format {
    /// One line per hit on stdout, the reason it cannot judge on stderr.
    Text,
    /// One JSON object on stdout.
    Json,
    /// One JSON object on stdout with whether the Tier 2 review is required.
    JsonClassified,
}

/// Whether DOEFF217 refuses a change or is only a fact.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Lcom4 {
    Refuses,
    FactOnly,
}

/// Whether the run writes the seconds of its stages on stderr (`--timings`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Timings {
    Written,
    Kept,
}

/// The choices of a run besides what it judges.
struct Report {
    format: Format,
    lcom4: Lcom4,
    timings: Timings,
}

#[derive(Serialize)]
struct JsonHit<'a> {
    path: &'a str,
    rule: &'a str,
    detail: &'a str,
    reason: &'a str,
}

#[derive(Serialize)]
struct JsonOutcome<'a> {
    verdict: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    reason: Option<&'a str>,
    hits: Vec<JsonHit<'a>>,
    facts: &'a [Fact],
    #[serde(skip_serializing_if = "Option::is_none")]
    srp_review_required: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    triggers: Option<Vec<Trigger>>,
}

fn exit_code(verdict: &Verdict) -> ExitCode {
    match verdict {
        Verdict::Pass => ExitCode::SUCCESS,
        Verdict::Reject(_) => ExitCode::from(1),
        Verdict::Unjudgeable(_) => ExitCode::from(2),
    }
}

fn write_text(verdict: &Verdict, clock: &Clock) {
    match verdict {
        Verdict::Pass => {}
        Verdict::Reject(hits) => {
            for hit in hits {
                println!("{}: {} {} — {}", hit.rel, hit.rule, hit.detail, hit.reason);
            }
            println!(
                "doeff-design-gate: {} hit(s) — the change is refused (base_blob_reads={} removed_modules_skipped={})",
                hits.len(),
                clock.tallied("base_blob_reads"),
                clock.tallied("removed_modules_skipped")
            );
        }
        Verdict::Unjudgeable(reason) => eprintln!("doeff-design-gate: cannot judge — {}", reason),
    }
}

/// The JSON outcome. A change that cannot be judged needs the review (fail closed).
fn write_json(verdict: &Verdict, facts: &[Fact], classified: bool) {
    let (name, reason, hits): (&str, Option<&str>, &[Hit]) = match verdict {
        Verdict::Pass => ("pass", None, &[]),
        Verdict::Reject(hits) => ("reject", None, hits),
        Verdict::Unjudgeable(reason) => ("unjudgeable", Some(reason.as_str()), &[]),
    };
    let triggers = classified.then(|| facts::triggers(facts));
    let outcome = JsonOutcome {
        verdict: name,
        reason,
        hits: hits.iter().map(|h| JsonHit { path: &h.rel, rule: h.rule, detail: &h.detail, reason: &h.reason }).collect(),
        facts,
        srp_review_required: triggers.as_ref().map(|t| !t.is_empty() || matches!(verdict, Verdict::Unjudgeable(_))),
        triggers,
    };
    match serde_json::to_string(&outcome) {
        Ok(text) => println!("{}", text),
        Err(error) => eprintln!("doeff-design-gate: cannot write the JSON outcome — {}", error),
    }
}

const USAGE: &str =
    "usage: doeff-design-gate --base <commit> [--repo <dir>] [--index | --head <commit>] [--format text|json] [--classify-trigger] [--disable DOEFF217] [--timings] --paths <path>…";

/// The arguments: `--base <commit>` (required), `--repo <dir>` (default the current dir), where the tree after the change is read (`--index` or `--head <commit>`,
/// default the work tree), `--paths <path>…` (the rest).
struct Args {
    base: String,
    repo: PathBuf,
    source: ReadSource,
    paths: Vec<String>,
}

fn args(given: impl Iterator<Item = String>) -> Result<(Args, Report), String> {
    let mut base = None;
    let mut repo = PathBuf::from(".");
    let mut source = None;
    let mut read_from = |chosen: ReadSource| match source.replace(chosen) {
        None => Ok(()),
        Some(_) => Err(format!("--index and --head are one choice of where the change is read, given twice ({})", USAGE)),
    };
    let mut paths = Vec::new();
    let (mut json, mut classify, mut lcom4, mut timings) = (false, false, Lcom4::Refuses, Timings::Kept);
    let mut given = given.peekable();
    while let Some(word) = given.next() {
        match word.as_str() {
            "--base" => base = Some(given.next().ok_or("--base needs a commit")?),
            "--repo" => repo = PathBuf::from(given.next().ok_or("--repo needs a dir")?),
            "--index" => read_from(ReadSource::Index)?,
            "--head" => read_from(ReadSource::Commit(given.next().ok_or("--head needs a commit")?))?,
            "--format" => match given.next().as_deref() {
                Some("text") => json = false,
                Some("json") => json = true,
                other => return Err(format!("--format takes text or json, not {:?} ({})", other, USAGE)),
            },
            "--classify-trigger" => classify = true,
            "--disable" => match given.next().as_deref() {
                Some("DOEFF217") => lcom4 = Lcom4::FactOnly,
                other => return Err(format!("--disable takes DOEFF217, not {:?} ({})", other, USAGE)),
            },
            "--timings" => timings = Timings::Written,
            "--paths" => paths.extend(given.by_ref()),
            other => return Err(format!("unknown argument {} ({})", other, USAGE)),
        }
    }
    let format = match (json, classify) {
        (false, false) => Format::Text,
        (true, false) => Format::Json,
        (true, true) => Format::JsonClassified,
        (false, true) => return Err(format!("--classify-trigger needs --format json ({})", USAGE)),
    };
    let source = source.unwrap_or(ReadSource::Worktree);
    Ok((Args { base: base.ok_or("--base is required")?, repo, source, paths }, Report { format, lcom4, timings }))
}

fn run(args: Args, lcom4: Lcom4, clock: &Clock) -> (Verdict, Vec<Fact>) {
    let base = match git::BaseTree::open(&args.repo, &args.base) {
        Ok(base) => base,
        Err(reason) => return (Verdict::Unjudgeable(reason), Vec::new()),
    };
    let outcome = judge_at(&base, args, lcom4, clock);
    clock.tally("base_blob_reads", base.blobs_read());
    outcome
}

fn judge_at(base: &git::BaseTree, args: Args, lcom4: Lcom4, clock: &Clock) -> (Verdict, Vec<Fact>) {
    let now = match git::ChangedTree::open(base, args.source) {
        Ok(now) => now,
        Err(reason) => return (Verdict::Unjudgeable(reason), Vec::new()),
    };
    clock.mark("open");
    let declaration = match declaration::at_base(base, clock) {
        Ok(declaration) => declaration,
        Err(reason) => return (Verdict::Unjudgeable(reason), Vec::new()),
    };
    let facts = match facts::facts(base, &now, &declaration.decl, &args.paths) {
        Ok(facts) => facts,
        Err(reason) => return (Verdict::Unjudgeable(reason), Vec::new()),
    };
    clock.mark("facts");
    let verdict = match judge::judge(base, &now, &declaration, &args.paths, clock) {
        Ok(mut hits) => {
            if lcom4 == Lcom4::Refuses {
                hits.extend(facts::lcom4_hits(&facts));
            }
            if hits.is_empty() {
                Verdict::Pass
            } else {
                Verdict::Reject(hits)
            }
        }
        Err(reason) => Verdict::Unjudgeable(reason),
    };
    (verdict, facts)
}

fn main() -> ExitCode {
    let mut given = std::env::args().skip(1).peekable();
    if given.peek().map(String::as_str) == Some("cohesion") {
        return cohesion::main(given.skip(1));
    }
    let clock = Clock::start();
    let (verdict, facts, format, timings) = match args(given) {
        Ok((args, report)) => {
            let (verdict, facts) = run(args, report.lcom4, &clock);
            (verdict, facts, report.format, report.timings)
        }
        Err(reason) => (Verdict::Unjudgeable(reason), Vec::new(), Format::Text, Timings::Kept),
    };
    match format {
        Format::Text => write_text(&verdict, &clock),
        Format::Json => write_json(&verdict, &facts, false),
        Format::JsonClassified => write_json(&verdict, &facts, true),
    }
    clock.mark("output");
    if timings == Timings::Written {
        clock.write();
    }
    exit_code(&verdict)
}
