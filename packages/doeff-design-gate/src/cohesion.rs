//! `doeff-design-gate cohesion` — the EntityCohesionIR measures (doeff-linter's `entity_cohesion`) as one JSON object on stdout, read from the source alone.
//!
//! - `cohesion --files <path>…` measures files of the work tree (relative to `--repo`, default the current dir): `{"modules": [<ModuleCohesion>…]}`;
//! - `cohesion --base <commit> [--index | --head <commit>] --paths <path>…` measures each changed .py/.hy/.rs path at the base and after the change, and names
//!   the entities the change touched (new, or their text differs) and the findings on them the base did not have (a k of `split-function`,
//!   `split-type` or `module-islands` counts only when it rose above the base's or the base had none: a kept or lowered k is not new — the islands of the base
//!   are counted with the hubs of the module after the change unpacked too, so islands a removed definition only uncovered are not new);
//! - `--include-meso` (before `--paths`) adds the meso findings of the crates the changed .rs paths are in to the same `new_findings` (`meso`): without it the
//!   JSON and the `kind` words are what they were, so a reader that refuses unknown words is not broken by the flag existing;
//! - with `--head`, a path the base does not have that is a file moved inside its dir (`moves` — the same blob, the old file gone, the same standing in the
//!   declaration) carries `moved_from`: the old path, the blob, and the `existing` findings — those of its `new_findings` the old body, measured under the new
//!   path, already had (the same entity and kind at no lower k; meso findings are of the placement and never existing). `new_findings` stays whole: whether
//!   the existing ones count is the review's decision, and a reader that drops `moved_from` still sees them all. Without a move the JSON is what it was.
//!
//! - each changed Hy path names the effects the change added (`operations` — an effect the base did not define, with the types of the same file its
//!   `defeffect` `:answer` joins it to, and `declared`: every type that `:answer` names, those of another file and shared ones too) and how the components
//!   behind k_mod* moved (`island_shift` — the components after the change the base did not have,
//!   and those of the base it no longer has, each the sorted names of its definitions): the review decides from them whether a raised k_mod* is one new
//!   operation with its own answer types, and that an added operation is reviewed even when no count rose. `island_shift` also names the definitions the
//!   change added that no component holds (`unplaced` — a type a Bag Hub hides from the components). A Hy path with a base is read against it: the base's
//!   effects decide which answer types are shared, so an effect added beside them does not regroup them. Each is left out when empty, so a path with no
//!   effect added and no component moved is written as it was;
//! - `--include-base-rules <watched>` (with `--base`) adds `base_rules`: the types the base's shapes ledger holds in the dirs of the changed paths with
//!   the fields the base's approvals let each grow, and the watched file `<watched>` at the base (src/cohesion/base_rules.rs). Without it the outcome is what
//!   it was;
//! - a changed module the base's declaration places in a `:types-only` layer has no `module-islands` finding: its k_mod* stays a fact of `after` and
//!   `before` (src/cohesion/types_only.rs — v1.md 5.6 item 6, DOEFF221);
//! - a Hy or Python function that only calls an attribute of an imported module no .py or .hy of the repo holds, passing its own parameters as they are, and a
//!   value bound to such an attribute as it is, are no islands of a `module-islands` finding: the islands made of them alone are left out of the count the
//!   finding and its comparison with the base read, and stay in `after`, `before` and `island_shift` (src/cohesion/foreign_forwarders.rs — a body moved to Rust);
//! - a changed path a git link holds after the change (a symlink, mode 120000, or a submodule, 160000 — src/git.rs) has no source: it is not parsed, and
//!   its entry carries `link` (`symlink` | `submodule`) with the measure of an empty module as `after`, nothing touched and no finding — the file a symlink
//!   points at is measured under its own path when the change has it. A link at the base is no base;
//! - each measured path carries `function_readers`: every function of the file after the change with the sorted names of the other non-main-guard
//!   definitions in the same file that mention it (`entity_cohesion::function_readers`);
//! - the outcome carries `measure_version` (`MEASURE_VERSION`), so a reader can refuse the facts of an older reading that lacks the fields above.
//!
//! The measures are facts: the exit code is 0 when they were written, 2 when the trees or the arguments cannot be read (a file one reader cannot parse is
//! an `error` of its entry, not a failure of the run). Whether a finding refuses a change is the review's decision (srp-design-gate v2), not this command's.
//! The JSON of the gate's own run (`--format json`) is unchanged: its readers refuse fields they do not know.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Instant;

use doeff_linter::project::entity_cohesion::{self, EntityKind, FunctionReaders, Language, ModuleCohesion, ModuleIr, SpecProblem};
use serde::Serialize;

use crate::git::{BaseTree, ChangedTree, FileRead, LinkKind, ReadSource};
use evidence::{Ask, Evidence, Reading, Scope};
use crate::moves::{moved_paths, Moved};
use foreign_forwarders::RepoModules;

mod base_rules;
mod evidence;
mod foreign_forwarders;
mod meso;
mod types_only;

const USAGE: &str =
    "usage: doeff-design-gate cohesion [--repo <dir>] (--files <path>… | --base <commit> [--index | --head <commit>] [--include-meso] [--include-evidence] [--include-base-rules <watched>] --paths <path>…)";

/// One finding of the measures on one entity.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize)]
struct Finding {
    entity: String,
    kind: &'static str,
    detail: String,
}

/// One changed path of `--base` as read at the base (None = the base has no such file, or a git link holds the path: a link has no text) and after the change.
struct Change {
    rel: String,
    was: Option<String>,
    now: After,
}

/// What a changed path is after the change: a file's text, a git link (a symlink or a submodule — no text of its own), or gone.
enum After {
    Present(String),
    Linked(LinkKind),
    Gone,
}

impl After {
    /// What the read `read` of the tree after the change gives (Err with the reason when the file cannot be read).
    fn of(read: FileRead) -> Result<After, String> {
        match read {
            FileRead::Present(text) => Ok(After::Present(text)),
            FileRead::Link(kind) => Ok(After::Linked(kind)),
            FileRead::Absent => Ok(After::Gone),
            FileRead::Unreadable(reason) => Err(reason),
        }
    }

    /// The text after the change (None for a link and for a removed path).
    fn text(&self) -> Option<&str> {
        match self {
            After::Present(text) => Some(text),
            After::Linked(_) | After::Gone => None,
        }
    }
}

/// One file of `--files`.
#[derive(Serialize)]
struct FileEntry {
    path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    measures: Option<ModuleCohesion>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
}

/// One changed path of `--base`.
#[derive(Serialize)]
struct ChangedEntry {
    path: String,
    /// The measure after the change, written flat: `after` with the base's `before` or `moved_from`, an `error`, or neither when the file is gone.
    #[serde(flatten)]
    measure: Measure,
    /// The entities the change touched: `<kind>:<name>` (the module is `module:<path>`).
    touched: Vec<String>,
    /// The findings on the touched entities that the base did not have (a count finding: only a k above the base's, or one the base had not).
    new_findings: Vec<Finding>,
    /// With `--include-evidence`: the forms of the file at the base and after the change, classified, with the names its imports bind (src/cohesion/evidence.rs).
    #[serde(skip_serializing_if = "Option::is_none")]
    evidence: Option<Evidence>,
}

/// How the shape of a measured path changed (each part only when it did): the effects added and the move of the components behind k_mod*.
#[derive(Serialize)]
struct Reshape {
    /// The effects the change added (the module's head comment).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    operations: Vec<Operation>,
    /// How the components behind k_mod* moved, with the added definitions no component holds (the module's head comment — None when nothing did).
    #[serde(skip_serializing_if = "Option::is_none")]
    island_shift: Option<IslandShift>,
}

/// One effect a change added: `effect` = its name, `answer` = the types of the same file its `defeffect` `:answer` joins it to (sorted), `declared` = every
/// type its `:answer` names, those of another file and shared ones too (sorted — left out when empty: a `defclass` effect or an `:answer` that names no type).
/// The review reads `declared` to tell an effect that declares no answer from one whose answer types this file cannot join.
#[derive(Serialize)]
struct Operation {
    effect: String,
    answer: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    declared: Vec<String>,
}

/// The components behind k_mod* the change added and removed, each the sorted names of its definitions (two lists sorted).
#[derive(Serialize)]
struct IslandShift {
    added: Vec<Vec<String>>,
    removed: Vec<Vec<String>>,
    /// The definitions (not values) the change added that no component holds — a type that joined a Bag Hub is hidden from the components (sorted).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    unplaced: Vec<String>,
}

/// The baseline effects, components and non-value definition names of a module.
struct BaseShape {
    effects: Vec<String>,
    islands: Vec<Vec<String>>,
    definitions: BTreeSet<String>,
}

/// What a changed path is at the base: its text, the file of its dir it was moved from whole (`moves`), or nothing (absent, or unreadable — every entity is
/// then touched: more findings, never fewer).
enum BaseState<'c> {
    Existing(&'c str),
    Moved(&'c Moved),
    Absent,
}

/// The measure of a changed path after the change: measured (with where its base came from), unparsable, a git link left out of the measures (`Linked`), or
/// gone.
#[derive(Serialize)]
#[serde(untagged)]
enum Measure {
    Measured {
        after: ModuleCohesion,
        function_readers: Vec<FunctionReaders>,
        #[serde(flatten)]
        origin: BaseOrigin,
        #[serde(flatten)]
        reshape: Reshape,
    },
    Error {
        error: String,
    },
    /// A git link holds the path after the change (`link` = `symlink` or `submodule`): it has no source, so it is left out of the measures — `after` is
    /// the measure of an empty module and nothing is touched (the file a symlink points at is measured under its own path when the change has it).
    Linked {
        link: LinkKind,
        after: ModuleCohesion,
    },
    Gone {},
}

/// The base of a measured path: its k_mod* and counts, the file it was moved from, or none (no such file, or one that cannot be read or parsed).
#[derive(Serialize)]
#[serde(untagged)]
enum BaseOrigin {
    Existing { before: BeforeCounts },
    Moved { moved_from: MovedFrom },
    Absent {},
}

/// Where a moved path came from: `path` = the old path, `oid` = the blob both name, `existing` = the findings of `new_findings` the old body already had.
#[derive(Serialize)]
struct MovedFrom {
    path: String,
    oid: String,
    existing: Vec<Finding>,
}

#[derive(Serialize)]
struct BeforeCounts {
    k_mod_star: usize,
    counts: entity_cohesion::ViolationCounts,
}

#[derive(Serialize)]
struct FilesOutcome {
    modules: Vec<FileEntry>,
}

/// The version of what `--base` measures, for a reader to tell the facts of this reading from an older one that lacks them: 1 = a Hy `defeffect` is a type
/// joined only to its `:answer` types (the shared ones decided at the base), with `operations` and `island_shift` (and its `unplaced`). It rises when a
/// change of the reading changes what a reader may conclude from the same fields.
const MEASURE_VERSION: u32 = 1;

#[derive(Serialize)]
struct ChangeOutcome {
    /// `MEASURE_VERSION`.
    measure_version: u32,
    base: String,
    modules: Vec<ChangedEntry>,
    /// With `--include-evidence`: what the tree after the change still says about the modules the change removed names from.
    #[serde(skip_serializing_if = "Option::is_none")]
    scope: Option<Scope>,
    /// With `--include-base-rules`: the machine rules of the base (src/cohesion/base_rules.rs).
    #[serde(skip_serializing_if = "Option::is_none")]
    base_rules: Option<base_rules::BaseRules>,
}

fn kind_name(kind: EntityKind) -> &'static str {
    match kind {
        EntityKind::Function | EntityKind::MainGuard => "function",
        EntityKind::Type => "type",
        EntityKind::Value => "value",
        EntityKind::Module => "module",
    }
}

/// The findings of a module's measures, keyed by the entity they are on, each with the count it reads (the k of `split-function`, `split-type` and
/// `module-islands`; None for the other kinds, which are compared whole).
fn findings(m: &ModuleCohesion, k_mod_star: usize) -> Vec<(Finding, Option<usize>)> {
    let mut out = Vec::new();
    let at = |kind: EntityKind, name: &str| format!("{}:{}", kind_name(kind), name);
    for f in m.functions.iter().filter(|f| f.folded_into.is_none()) {
        let entity = at(EntityKind::Function, &f.name);
        if f.k_fn >= 2 {
            out.push((Finding { entity: entity.clone(), kind: "split-function", detail: format!("k_fn={}", f.k_fn) }, Some(f.k_fn)));
        }
        out.extend(f.carrier_branches.iter().map(|b| (Finding { entity: entity.clone(), kind: "carrier-branch", detail: b.read.clone() }, None)));
        out.extend(f.mode_params.iter().map(|p| (Finding { entity: entity.clone(), kind: "mode-param", detail: p.name.clone() }, None)));
    }
    for t in m.types.iter().filter(|t| t.k_type_star >= 2) {
        out.push((Finding { entity: at(EntityKind::Type, &t.name), kind: "split-type", detail: format!("k_type*={}", t.k_type_star) }, Some(t.k_type_star)));
    }
    for spec in &m.responsibility {
        let kind = match spec.problem {
            Some(SpecProblem::Missing) => "missing-spec",
            Some(SpecProblem::Compound) => "compound-spec",
            Some(SpecProblem::Vague) => "vague-spec",
            None => continue,
        };
        out.push((Finding { entity: at(spec.entity, &spec.name), kind, detail: spec.detail.clone().unwrap_or_default() }, None));
    }
    if k_mod_star >= 2 {
        let finding = Finding { entity: at(EntityKind::Module, &m.path), kind: "module-islands", detail: format!("k_mod*={}", k_mod_star) };
        out.push((finding, Some(k_mod_star)));
    }
    out
}

/// Whether a finding after the change is one the base did not have: a count finding is new when the base had no count for its entity and kind or a
/// smaller one (kept or lowered counts pass, so a change that lowers a k is not refused for the k it left); any other finding is new when the base had
/// no equal one.
fn added(old: &[(Finding, Option<usize>)], finding: &Finding, count: Option<usize>) -> bool {
    match count {
        Some(k) => !old.iter().any(|(f, was)| f.entity == finding.entity && f.kind == finding.kind && was.is_some_and(|was| k <= was)),
        None => !old.iter().any(|(f, _)| f == finding),
    }
}

/// The entities of a module with their text (methods as `Type.method`).
fn entity_texts(ir: &ModuleIr) -> BTreeMap<String, String> {
    ir.defs
        .iter()
        .filter(|d| matches!(d.content.kind(), EntityKind::Function | EntityKind::Type))
        .map(|d| {
            let name = match &d.owner {
                Some(owner) => format!("{}.{}", owner, d.name),
                None => d.name.clone(),
            };
            (format!("{}:{}", kind_name(d.content.kind()), name), d.text.split_whitespace().collect::<Vec<_>>().join(" "))
        })
        .collect()
}

/// The entry of a changed path that was not measured after the change (`measure` says why).
fn unmeasured(rel: &str, measure: Measure) -> ChangedEntry {
    ChangedEntry { path: rel.to_string(), measure, touched: Vec::new(), new_findings: Vec::new(), evidence: None }
}

/// The entry of the changed path `change` given the moves `moved` of the comparison (a path the change removed is gone).
fn entry_of(change: &Change, moved: &BTreeMap<String, Moved>, reading: &Reading, repo: &RepoModules) -> ChangedEntry {
    match &change.now {
        After::Present(now) => changed_entry(&change.rel, base_state(change, moved), now, reading, repo),
        After::Linked(link) => linked_entry(&change.rel, *link),
        After::Gone => unmeasured(&change.rel, Measure::Gone {}),
    }
}

/// The entry of the changed path `rel` that the git link `link` holds after the change: left out of the measures, written as an empty module with the link.
fn linked_entry(rel: &str, link: LinkKind) -> ChangedEntry {
    match entity_cohesion::analyze(rel, "") {
        Ok(after) => unmeasured(rel, Measure::Linked { link, after }),
        Err(error) => unmeasured(rel, Measure::Error { error }),
    }
}

/// The number of the islands `islands` of the module `rel` with the text `text` that a `module-islands` finding counts (the forwards abroad are left out; a
/// text that does not parse has none).
fn counted_islands(repo: &RepoModules, rel: &str, text: &str, islands: &[Vec<String>]) -> usize {
    repo.counted_islands(&entity_cohesion::forwards(rel, text).unwrap_or_default(), islands)
}

/// The entry of the changed path `rel` from what it is at the base and its text `now` after the change.
fn changed_entry(rel: &str, base: BaseState, now: &str, reading: &Reading, repo: &RepoModules) -> ChangedEntry {
    let was = match base {
        BaseState::Existing(text) => Some(text),
        BaseState::Moved(_) | BaseState::Absent => None,
    };
    // Read against the base, a change that adds an effect does not regroup the effects the base had (the shared answer types are the base's).
    let read_after = match was {
        Some(text) => entity_cohesion::read_against(rel, now, text),
        None => entity_cohesion::read(rel, now),
    };
    let after_ir = match read_after {
        Ok(ir) => ir,
        Err(error) => return unmeasured(rel, Measure::Error { error }),
    };
    let after = entity_cohesion::measure(&after_ir);
    let before = was.and_then(|text| entity_cohesion::read(rel, text).ok());
    let before_measures = before.as_ref().map(entity_cohesion::measure);
    let (was_texts, now_texts) = (before.as_ref().map(entity_texts).unwrap_or_default(), entity_texts(&after_ir));
    let mut touched: BTreeSet<String> = now_texts.iter().filter(|(k, t)| was_texts.get(*k) != Some(*t)).map(|(k, _)| k.clone()).collect();
    if was != Some(now) {
        touched.insert(format!("module:{}", rel));
    }
    let counted_now = counted_islands(repo, rel, now, &after.module.islands);
    let old = match (was, &before, &before_measures) {
        (Some(text), Some(ir), Some(m)) => {
            // What the change removed can make a hub of a type that was there, which shows the islands the base had behind it. A raised count is held
            // against the base counted with the same hubs unpacked, so only islands the change made are new.
            let alone = counted_islands(repo, rel, text, &m.module.islands);
            let as_after = || counted_islands(repo, rel, text, &entity_cohesion::module_graph(ir, &after.module.hubs).islands);
            findings(m, if counted_now > alone { alone.max(as_after()) } else { alone })
        }
        _ => Vec::new(),
    };
    // What the base defined, for the operations and the moved components: a moved file's base is its own body (the same blob), no base defines nothing.
    let shape = |ir: &ModuleIr, islands: &[Vec<String>]| BaseShape {
        effects: ir.effects.iter().map(|e| e.name.clone()).collect(),
        islands: islands.to_vec(),
        definitions: definitions(ir),
    };
    let base_shape: Option<BaseShape> = match (&base, &before, &before_measures) {
        (BaseState::Moved(_), _, _) => Some(shape(&after_ir, &after.module.islands)),
        (_, Some(ir), Some(m)) => Some(shape(ir, &m.module.islands)),
        _ => None,
    };
    let new: Vec<(Finding, Option<usize>)> = findings(&after, counted_now).into_iter().filter(|(f, k)| touched.contains(&f.entity) && added(&old, f, *k)).collect();
    let origin = match (base, before_measures) {
        (BaseState::Moved(moved), _) => {
            // A move holds only for the same blob, so the old body read under the new path is `after` itself.
            let had = findings(&after, counted_now);
            let existing = new.iter().filter(|(f, k)| !added(&had, f, *k)).map(|(f, _)| f.clone()).collect();
            BaseOrigin::Moved { moved_from: MovedFrom { path: moved.from.clone(), oid: moved.oid.clone(), existing } }
        }
        (_, Some(m)) => BaseOrigin::Existing { before: BeforeCounts { k_mod_star: m.module.k_mod_star, counts: m.counts } },
        (_, None) => BaseOrigin::Absent {},
    };
    let new_findings = new.into_iter().map(|(f, _)| f).collect();
    let operations = operations(base_shape.as_ref().map(|b| b.effects.as_slice()), &after_ir);
    let island_shift = island_shift(base_shape.as_ref(), &after_ir, &after.module.islands);
    let evidence = reading.evidence_of(rel, was, now, base_shape.as_ref().map(|b| b.islands.clone()));
    let function_readers = entity_cohesion::function_readers(&after_ir);
    let measure = Measure::Measured { after, function_readers, origin, reshape: Reshape { operations, island_shift } };
    ChangedEntry { path: rel.to_string(), measure, touched: touched.into_iter().collect(), new_findings, evidence }
}

/// The effects of `after` whose names the base's effects `base` (None = no base) do not have.
fn operations(base: Option<&[String]>, after: &ModuleIr) -> Vec<Operation> {
    let had = |name: &String| base.is_some_and(|names| names.contains(name));
    after.effects.iter().filter(|e| !had(&e.name)).map(|e| Operation { effect: e.name.clone(), answer: e.answer.clone(), declared: e.declared.clone() }).collect()
}

/// The names of the definitions of `ir` that are not values (a method stands for its type) — the nodes the components are made of.
fn definitions(ir: &ModuleIr) -> BTreeSet<String> {
    ir.defs.iter().filter(|d| d.owner.is_some() || d.content.kind() != EntityKind::Value).map(|d| d.owner.clone().unwrap_or_else(|| d.name.clone())).collect()
}

/// How the components behind k_mod* shifted from `base` (None = no base) to `after` (None when nothing changed).
///
/// Lists components added in `after`, components removed from `base`, and non-value definitions added in `after_ir` that no component holds.
fn island_shift(base: Option<&BaseShape>, after_ir: &ModuleIr, after: &[Vec<String>]) -> Option<IslandShift> {
    let (base_islands, base_definitions) = base.map(|b| (b.islands.as_slice(), Some(&b.definitions))).unwrap_or_default();
    let mut added: Vec<Vec<String>> = after.iter().filter(|c| !base_islands.contains(c)).cloned().collect();
    let mut removed: Vec<Vec<String>> = base_islands.iter().filter(|c| !after.contains(c)).cloned().collect();
    added.sort();
    removed.sort();
    let placed: BTreeSet<&String> = after.iter().flatten().collect();
    let unplaced: Vec<String> = definitions(after_ir)
        .into_iter()
        .filter(|name| !base_definitions.is_some_and(|had| had.contains(name)) && !placed.contains(name))
        .collect();
    (!added.is_empty() || !removed.is_empty() || !unplaced.is_empty()).then_some(IslandShift { added, removed, unplaced })
}

/// What the changed path `change` is at the base, given the moves `moved` of the comparison.
fn base_state<'c>(change: &'c Change, moved: &'c BTreeMap<String, Moved>) -> BaseState<'c> {
    match (change.was.as_deref(), moved.get(&change.rel)) {
        (Some(text), _) => BaseState::Existing(text),
        (None, Some(moved)) => BaseState::Moved(moved),
        (None, None) => BaseState::Absent,
    }
}

/// The text a read gives (None = no such file, or a link — a link has no text of its own).
fn text_of(read: FileRead) -> Result<Option<String>, String> {
    match read {
        FileRead::Present(text) => Ok(Some(text)),
        FileRead::Absent | FileRead::Link(_) => Ok(None),
        FileRead::Unreadable(reason) => Err(reason),
    }
}

/// Whether `--base` adds the meso findings of the changed crates (`--include-meso`).
enum Meso {
    Left,
    Included,
}

enum Mode {
    Files(Vec<String>),
    Change { base: String, source: ReadSource, paths: Vec<String>, meso: Meso, evidence: Ask, watched: Option<String> },
}

fn parse(given: impl Iterator<Item = String>) -> Result<(PathBuf, Mode), String> {
    let (mut repo, mut base, mut source, mut files, mut paths) = (PathBuf::from("."), None, ReadSource::Worktree, None::<Vec<String>>, Vec::new());
    let mut meso = Meso::Left;
    let mut evidence = Ask::Left;
    let mut watched = None;
    let mut given = given.peekable();
    while let Some(word) = given.next() {
        match word.as_str() {
            "--repo" => repo = PathBuf::from(given.next().ok_or("--repo needs a dir")?),
            "--base" => base = Some(given.next().ok_or("--base needs a commit")?),
            "--index" => source = ReadSource::Index,
            "--head" => source = ReadSource::Commit(given.next().ok_or("--head needs a commit")?),
            "--include-meso" => meso = Meso::Included,
            "--include-evidence" => evidence = Ask::Included,
            "--include-base-rules" => watched = Some(given.next().ok_or("--include-base-rules needs the watched file")?),
            "--files" => files = Some(given.by_ref().collect()),
            "--paths" => paths.extend(given.by_ref()),
            other => return Err(format!("unknown argument {} ({})", other, USAGE)),
        }
    }
    match (files, base) {
        (Some(_), None) if matches!(meso, Meso::Included) => Err(format!("--include-meso needs --base ({})", USAGE)),
        (Some(_), None) if matches!(evidence, Ask::Included) => Err(format!("--include-evidence needs --base ({})", USAGE)),
        (Some(_), None) if watched.is_some() => Err(format!("--include-base-rules needs --base ({})", USAGE)),
        (Some(files), None) => Ok((repo, Mode::Files(files))),
        (None, Some(_)) if matches!(evidence, Ask::Included) && !matches!(source, ReadSource::Commit(_)) => {
            Err(format!("--include-evidence reads the tree after the change at a commit: give --head ({})", USAGE))
        }
        (None, Some(base)) => Ok((repo, Mode::Change { base, source, paths, meso, evidence, watched })),
        _ => Err(format!("give --files or --base, one of them ({})", USAGE)),
    }
}

fn write<T: Serialize>(outcome: &T) -> ExitCode {
    match serde_json::to_string(outcome) {
        Ok(text) => {
            println!("{}", text);
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("doeff-design-gate cohesion: cannot write the JSON outcome — {}", error);
            ExitCode::from(2)
        }
    }
}

fn run(repo: PathBuf, mode: Mode) -> Result<ExitCode, String> {
    match mode {
        Mode::Files(files) => {
            let modules = files
                .iter()
                .map(|rel| match std::fs::read_to_string(repo.join(rel)).map_err(|e| e.to_string()).and_then(|text| entity_cohesion::analyze(rel, &text)) {
                    Ok(measures) => FileEntry { path: rel.clone(), measures: Some(measures), error: None },
                    Err(reason) => FileEntry { path: rel.clone(), measures: None, error: Some(reason) },
                })
                .collect();
            Ok(write(&FilesOutcome { modules }))
        }
        Mode::Change { base, source, paths, meso, evidence, watched } => {
            let tree = BaseTree::open(&repo, &base)?;
            let now = ChangedTree::open(&tree, source)?;
            let mut changes = Vec::new();
            let mut absent = Vec::new();
            for rel in paths.iter().filter(|rel| Language::of(rel).is_some()) {
                let at_base = tree.read(rel);
                if matches!(at_base, FileRead::Absent) {
                    absent.push(rel.clone());
                }
                // A base that cannot be read counts as no base: every entity is then touched (more findings, never fewer).
                let was = text_of(at_base).unwrap_or(None);
                changes.push(Change { rel: rel.clone(), was, now: After::of(now.read(rel))? });
            }
            let moved = now.as_commit().map(|head| moved_paths(&tree.as_commit(), &head, &absent)).unwrap_or_default();
            eprintln!("doeff-design-gate cohesion: {} moved of {} added", moved.len(), absent.len());
            // The evidence names its module variable from the settings at the base and reads the tree after the change at a commit.
            let reading = Reading::of(evidence, &tree, &now)?;
            let repo = RepoModules::new(&tree, &changes);
            let mut modules: Vec<ChangedEntry> = changes.iter().map(|change| entry_of(change, &moved, &reading, &repo)).collect();
            types_only::keep_types_only_islands_as_facts(&tree, &changes, &mut modules);
            let evidences: Vec<(&str, &Evidence)> = modules.iter().filter_map(|entry| entry.evidence.as_ref().map(|evidence| (entry.path.as_str(), evidence))).collect();
            let scope = reading.scope_of(&evidences)?.map(|(scope, stats)| {
                eprintln!("doeff-design-gate cohesion scope: {}", stats.line());
                scope
            });
            if let Meso::Included = meso {
                let mut found = meso::new_findings(&tree, &changes)?;
                for entry in &mut modules {
                    entry.new_findings.extend(found.remove(&entry.path).unwrap_or_default());
                }
            }
            if let Some(reason) = repo.unlisted() {
                eprintln!("doeff-design-gate cohesion: the modules of the repo are unknown, no forward is left out of the islands — {}", reason);
            }
            let base_rules = watched.map(|watched| base_rules::base_rules(&tree, &watched, &paths));
            Ok(write(&ChangeOutcome { measure_version: MEASURE_VERSION, base, modules, scope, base_rules }))
        }
    }
}

/// The `cohesion` subcommand (the words after it).
pub(crate) fn main(given: impl Iterator<Item = String>) -> ExitCode {
    let started = Instant::now();
    let code = match parse(given).and_then(|(repo, mode)| run(repo, mode)) {
        Ok(code) => code,
        Err(reason) => {
            eprintln!("doeff-design-gate cohesion: cannot measure — {}", reason);
            ExitCode::from(2)
        }
    };
    eprintln!("doeff-design-gate cohesion: {} ms", started.elapsed().as_millis());
    code
}
