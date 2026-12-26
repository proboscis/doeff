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
//! after) as one JSON object on stdout, with the same exit code (with `--head`, `binary` lists the paths of the whole diff base..head that git judges binary, read with the base's attributes, and
//! `hy_lines` counts the code lines of its `.hy` files before and after — src/hy_lines.rs); `--classify-trigger` adds whether the change needs the Tier 2 SRP review and why
//! (`srp_review_required`, `triggers`). DOEFF217 (LCOM4 rose) refuses by default; `--disable DOEFF217` keeps it to the facts (the way back without a pin change).
//!
//! `--timings` writes the milliseconds of the run's stages (open, the declaration's listing, reading and parsing, facts, the ledgers' load, judging, output) as one JSON
//! object on stderr after the outcome (src/timings.rs), with `reads`: the files read at the base (`base_blob_reads`) and the modules of the population the change
//! removed, judged without reading their base (`removed_modules_skipped`). The refusal line of the text format ends with the same two counts.
//!
//! `--undeclared` judges a base without a `:design-evidence` declaration instead of refusing to (exit 2): DOEFF212 to 214 read the declaration, its ledgers, and its
//! approvals, so they are `not_applicable`; DOEFF215, 216, and 217 and the facts (LCOM4 among them) read the source alone, so they are judged over every changed .hy
//! and .rs. The JSON outcome of such a run says `declaration` (`present` or `absent`) and `not_applicable`; without the flag the outcome is as before.
//!
//! `doeff-design-gate cohesion …` writes the EntityCohesionIR measures (k_fn, LCOM4 + TCC, k_mod / k_mod*, carrier branches, ResponsibilitySpec) of files or of
//! the changed paths as one JSON object (src/cohesion.rs) — facts only, read from the source alone.
//!
//! `doeff-design-gate inventory --repo <dir> --rev <rev> --paths <path>…` writes the types, tables, and views that already stand in the tree of a commit as one JSON line
//! (src/inventory.rs) — the material of the SRP design review; it reads the commit's tree only.
#![forbid(unsafe_code)]

mod base_tables;
mod call_span;
mod cohesion;
mod declaration;
mod facts;
mod git;
mod hy_lines;
mod inventory;
mod judge;
mod moves;
mod timings;

use std::path::PathBuf;
use std::process::ExitCode;

use doeff_complexity::land_gate::Unparsed;
use facts::{Fact, Trigger};
use git::ReadSource;
use hy_lines::FileLines;
use judge::Hit;
use serde::Serialize;
use timings::Clock;

/// The outcome of one run.
enum Verdict {
    Pass,
    Reject(Vec<Hit>),
    Unjudgeable(String),
    /// A changed file has a syntax error, so it cannot be judged.
    Unparsed(Unparsed),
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

/// What a base without a `:design-evidence` declaration gets (`--undeclared`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Undeclared {
    /// It cannot be judged (exit 2) — the default.
    Refused,
    /// The rules and facts that read the source alone are judged.
    Judged,
}

/// Whether the base declared `:design-evidence`, as a run with `--undeclared` reports it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Declared {
    Present,
    Absent,
}

/// The rules that read the declaration, which a base without one does not have.
const DECLARATION_RULES: [&str; 3] = ["DOEFF212", "DOEFF213", "DOEFF214"];

/// The choices of a run besides what it judges.
struct Report {
    format: Format,
    lcom4: Lcom4,
    timings: Timings,
    undeclared: Undeclared,
}

#[derive(Serialize)]
struct JsonHit<'a> {
    path: &'a str,
    rule: &'a str,
    detail: &'a str,
    reason: &'a str,
}

/// The verdict part of a JSON outcome, written as the fields verdict, reason (only when unjudgeable) and hits.
#[derive(Serialize)]
struct JsonVerdict<'a> {
    verdict: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    reason: Option<&'a str>,
    hits: Vec<JsonHit<'a>>,
}

impl<'a> JsonVerdict<'a> {
    /// The verdict part that a verdict is written as.
    fn of(verdict: &'a Verdict) -> JsonVerdict<'a> {
        let (name, reason, hits): (&str, Option<&str>, &[Hit]) = match verdict {
            Verdict::Pass => ("pass", None, &[]),
            Verdict::Reject(hits) => ("reject", None, hits),
            Verdict::Unjudgeable(reason) | Verdict::Unparsed(Unparsed { reason, .. }) => ("unjudgeable", Some(reason.as_str()), &[]),
        };
        JsonVerdict {
            verdict: name,
            reason,
            hits: hits.iter().map(|h| JsonHit { path: &h.rel, rule: h.rule, detail: &h.detail, reason: &h.reason }).collect(),
        }
    }
}

/// Whether the change needs the Tier 2 review and why — written only with `--classify-trigger`. A change that cannot be judged needs the review (fail closed).
#[derive(Serialize)]
struct JsonClassification {
    srp_review_required: bool,
    triggers: Vec<Trigger>,
}

impl JsonClassification {
    /// The classification that the triggers of the facts give (an unjudgeable verdict needs the review, fail closed).
    fn of(verdict: &Verdict, facts: &[Fact]) -> JsonClassification {
        let triggers = facts::triggers(facts);
        JsonClassification { srp_review_required: !triggers.is_empty() || matches!(verdict, Verdict::Unjudgeable(_) | Verdict::Unparsed(_)), triggers }
    }
}

/// Whether the base declared `:design-evidence` and the rules that did not apply — written only with `--undeclared`.
#[derive(Serialize)]
struct JsonDeclaration {
    declaration: &'static str,
    not_applicable: &'static [&'static str],
}

impl JsonDeclaration {
    /// The declaration part that whether the base declared `:design-evidence` is written as.
    fn of(declared: Declared) -> JsonDeclaration {
        match declared {
            Declared::Present => JsonDeclaration { declaration: "present", not_applicable: &[] },
            Declared::Absent => JsonDeclaration { declaration: "absent", not_applicable: &DECLARATION_RULES },
        }
    }
}

#[derive(Serialize)]
struct JsonOutcome<'a> {
    #[serde(flatten)]
    verdict: JsonVerdict<'a>,
    facts: &'a [Fact],
    #[serde(flatten)]
    classification: Option<JsonClassification>,
    #[serde(flatten)]
    declaration: Option<JsonDeclaration>,
    #[serde(flatten)]
    diff: Option<JsonDiff>,
}

/// What is measured over the whole diff base..head — written only with `--head` and only when git could list it (no field = not measured).
#[derive(Serialize)]
struct JsonDiff {
    /// The paths git judges binary.
    binary: Vec<String>,
    /// The code lines of its `.hy` files (no field = not counted, with the reason on stderr).
    #[serde(skip_serializing_if = "Option::is_none")]
    hy_lines: Option<Vec<FileLines>>,
}

impl JsonDiff {
    /// The measures of the diff of a run that writes JSON of a commit, `None` for any other run or when git cannot list the diff.
    fn of(report: &Report, args: &Args) -> Option<JsonDiff> {
        let ReadSource::Commit(head) = &args.source else { return None };
        if report.format == Format::Text {
            return None;
        }
        let diff = git::whole_diff(&args.repo, &args.base, head)?;
        let counted = git::BaseTree::open(&args.repo, &args.base).and_then(|base| hy_lines::of_change(&base, head, &diff.changed));
        let hy_lines = counted.inspect_err(|why| eprintln!("doeff-design-gate: hy_lines not counted — {}", why)).ok();
        Some(JsonDiff { binary: diff.binary, hy_lines })
    }
}

fn exit_code(verdict: &Verdict) -> ExitCode {
    match verdict {
        Verdict::Pass => ExitCode::SUCCESS,
        Verdict::Reject(_) => ExitCode::from(1),
        Verdict::Unjudgeable(_) | Verdict::Unparsed(_) => ExitCode::from(2),
    }
}

fn write_text(verdict: &Verdict, declared: Option<Declared>, clock: &Clock) {
    if declared == Some(Declared::Absent) {
        eprintln!("doeff-design-gate: no :design-evidence declaration at the base — {} not applicable", DECLARATION_RULES.join(", "));
    }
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
        Verdict::Unjudgeable(reason) | Verdict::Unparsed(Unparsed { reason, .. }) => eprintln!("doeff-design-gate: cannot judge — {}", reason),
    }
}

/// The JSON outcome.
fn write_json(verdict: &Verdict, facts: &[Fact], declared: Option<Declared>, classification: Option<JsonClassification>, diff: Option<JsonDiff>) {
    let outcome = JsonOutcome { verdict: JsonVerdict::of(verdict), facts, classification, declaration: declared.map(JsonDeclaration::of), diff };
    match serde_json::to_string(&outcome) {
        Ok(text) => println!("{}", text),
        Err(error) => eprintln!("doeff-design-gate: cannot write the JSON outcome — {}", error),
    }
}

const USAGE: &str =
    "usage: doeff-design-gate --base <commit> [--repo <dir>] [--index | --head <commit>] [--format text|json] [--classify-trigger] [--disable DOEFF217] [--timings] [--undeclared] --paths <path>…";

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
    let mut undeclared = Undeclared::Refused;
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
            "--undeclared" => undeclared = Undeclared::Judged,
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
    Ok((Args { base: base.ok_or("--base is required")?, repo, source, paths }, Report { format, lcom4, timings, undeclared }))
}

/// The outcome of a run: the verdict, the facts, and whether the base declared (None unless `--undeclared`).
type Outcome = (Verdict, Vec<Fact>, Option<Declared>);

fn run(args: Args, report: &Report, clock: &Clock) -> Outcome {
    let base = match git::BaseTree::open(&args.repo, &args.base) {
        Ok(base) => base,
        Err(reason) => return (Verdict::Unjudgeable(reason), Vec::new(), None),
    };
    let outcome = judge_at(&base, args, report, clock);
    clock.tally("base_blob_reads", base.blobs_read());
    outcome
}

fn judge_at(base: &git::BaseTree, args: Args, report: &Report, clock: &Clock) -> Outcome {
    let now = match git::ChangedTree::open(base, args.source) {
        Ok(now) => now,
        Err(reason) => return (Verdict::Unjudgeable(reason), Vec::new(), None),
    };
    clock.mark("open");
    let declared = match declaration::at_base(base, clock) {
        Ok(declared) => declared,
        Err(reason) => return (Verdict::Unjudgeable(reason), Vec::new(), None),
    };
    let reported = |d: Declared| (report.undeclared == Undeclared::Judged).then_some(d);
    let (decl, state) = match &declared {
        declaration::Declaration::Declared(found) => (Some(found), reported(Declared::Present)),
        declaration::Declaration::Absent(reason) => match report.undeclared {
            Undeclared::Refused => return (Verdict::Unjudgeable(reason.clone()), Vec::new(), None),
            Undeclared::Judged => (None, reported(Declared::Absent)),
        },
    };
    let facts = match facts::facts(base, &now, decl.map(|d| &d.decl), &args.paths) {
        Ok(facts) => facts,
        Err(facts::Stopped::Cannot(reason)) => return (Verdict::Unjudgeable(reason), Vec::new(), state),
        Err(facts::Stopped::Unparsed(file)) => return (Verdict::Unparsed(file), Vec::new(), state),
    };
    clock.mark("facts");
    let judged = match decl {
        Some(declaration) => judge::judge(base, &now, declaration, &args.paths, clock),
        None => judge::judge_undeclared(base, &now, &args.paths, clock),
    };
    let verdict = match judged {
        Ok(mut hits) => {
            if report.lcom4 == Lcom4::Refuses {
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
    (verdict, facts, state)
}

/// What the first word of a call names: a subcommand, or the judgment of changed paths (`Gate`) when it names none.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Subcommand {
    Cohesion,
    Inventory,
    Gate,
}

impl Subcommand {
    /// The subcommand the first word of a call names (the judgment of changed paths for any other word or none).
    fn of(first: Option<&str>) -> Subcommand {
        match first {
            Some("cohesion") => Subcommand::Cohesion,
            Some("inventory") => Subcommand::Inventory,
            Some(_) | None => Subcommand::Gate,
        }
    }

    /// The name its span carries.
    fn name(self) -> &'static str {
        match self {
            Subcommand::Cohesion => "cohesion",
            Subcommand::Inventory => "inventory",
            Subcommand::Gate => "gate",
        }
    }
}

fn main() -> ExitCode {
    let mut given = std::env::args().skip(1).peekable();
    let subcommand = Subcommand::of(given.peek().map(String::as_str));
    let _span = call_span::CallSpan::open(subcommand.name());
    dispatch(subcommand, given)
}

/// Runs the subcommand on the words of the call: a named one reads the words after its name.
fn dispatch(subcommand: Subcommand, given: impl Iterator<Item = String>) -> ExitCode {
    match subcommand {
        Subcommand::Cohesion => cohesion::main(given.skip(1)),
        Subcommand::Inventory => inventory::main(given.skip(1)),
        Subcommand::Gate => judge_paths(given),
    }
}

/// The outcome of the judgment of the changed paths: its verdict in the format asked for, its stage times on stderr when `--timings` asks, its exit code.
fn judge_paths(given: impl Iterator<Item = String>) -> ExitCode {
    let clock = Clock::start();
    let (verdict, facts, declared, format, timings, diff) = match args(given) {
        Ok((args, report)) => {
            let diff = JsonDiff::of(&report, &args);
            let (verdict, facts, declared) = run(args, &report, &clock);
            (verdict, facts, declared, report.format, report.timings, diff)
        }
        Err(reason) => (Verdict::Unjudgeable(reason), Vec::new(), None, Format::Text, Timings::Kept, None),
    };
    match format {
        Format::Text => write_text(&verdict, declared, &clock),
        Format::Json => write_json(&verdict, &facts, declared, None, diff),
        Format::JsonClassified => write_json(&verdict, &facts, declared, Some(JsonClassification::of(&verdict, &facts)), diff),
    }
    // The land gate reads this line in every format, so it is not part of the text one.
    if let Verdict::Unparsed(file) = &verdict {
        eprintln!("{}", file.line());
    }
    clock.mark("output");
    if timings == Timings::Written {
        clock.write();
    }
    exit_code(&verdict)
}
