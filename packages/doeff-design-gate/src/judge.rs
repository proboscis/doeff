//! The judgment of the changed paths against the base. A type is judged only if the change made it: one the base's version of the same file does not have, or has in
//! another shape. A type the base already had in the same shape is not judged here even if the ledger lacks it — that is the base's debt, not this change's (the daily
//! whole-repo run still reports it). The ledgers and the approvals are read at the base; the declaration after the change must equal the base's unless an approval at the
//! base covers the new spelling.

use std::cell::OnceCell;
use std::collections::{BTreeMap, BTreeSet};

use doeff_linter::project::architecture::DesignEvidenceDecl;
use doeff_linter::project::design_evidence::{self as evidence, ExistingShapes};
use doeff_linter::project::field_cohesion as cohesion;
use doeff_linter::project::ledger_guard::{
    self as guard, declaration_fingerprint, ApprovalLedger, Approvals, BaseApprovals, GuardHit,
};
use doeff_linter::project::type_substitutes::{self as substitutes, SubstituteCounts};
use doeff_linter::project::typed_values::substitute_hits;
use serde::Serialize;

use crate::declaration::{spelling_now, BaseDeclaration};
use crate::git::{BaseTree, ChangedTree, FileRead};
use crate::timings::Clock;

/// One reason to refuse the change.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Hit {
    pub(crate) rel: String,
    pub(crate) rule: &'static str,
    pub(crate) detail: String,
    pub(crate) reason: String,
}

const TYPE_SUBSTITUTE: &str = "DOEFF213";
const LEDGER_GUARD: &str = "DOEFF214";
/// The value of a `declaration` approval that lets the declaration be removed.
const REMOVED_DECLARATION: &str = "absent";

/// The approvals at the base as written and as their pattern spells them.
struct BaseApprovalsRead {
    raw: Approvals,
    spelled: BaseApprovals,
    pattern: Option<regex::Regex>,
}

/// What the base holds for the judgment, each ledger read and parsed on its first use and once (a change that touches no module of the population and no ledger
/// parses none of the ledgers — they are a megabyte or more on a large repo, and a fifth of a run's fixed time). A ledger at the base that cannot be parsed fails
/// the judgment that needs it.
struct AtBase<'a> {
    base: &'a BaseTree,
    declaration: &'a BaseDeclaration,
    shapes: OnceCell<ExistingShapes>,
    substitutes: OnceCell<SubstituteCounts>,
    approvals: OnceCell<BaseApprovalsRead>,
    review_pattern: Option<regex::Regex>,
}

fn base_text(base: &BaseTree, rel: Option<&str>) -> Result<Option<String>, String> {
    match rel.map(|rel| (rel, base.read(rel))) {
        None | Some((_, FileRead::Absent)) => Ok(None),
        Some((_, FileRead::Present(text))) => Ok(Some(text)),
        Some((rel, FileRead::Unreadable(reason))) => Err(format!("{} at the base cannot be read: {}", rel, reason)),
    }
}

fn parsed<T: Default>(rel: Option<&str>, text: Option<String>, parse: impl Fn(&str) -> Result<T, String>) -> Result<T, String> {
    match text {
        None => Ok(T::default()),
        Some(text) => parse(&text).map_err(|reason| format!("{} at the base cannot be parsed: {}", rel.unwrap_or(""), reason)),
    }
}

/// The value of `cell`, made by `make` on the first call.
fn once<T>(cell: &OnceCell<T>, make: impl FnOnce() -> Result<T, String>) -> Result<&T, String> {
    if let Some(known) = cell.get() {
        return Ok(known);
    }
    let made = make()?;
    Ok(cell.get_or_init(|| made))
}

impl<'a> AtBase<'a> {
    fn load(base: &'a BaseTree, declaration: &'a BaseDeclaration) -> AtBase<'a> {
        let review_pattern = declaration.decl.review_pattern.as_deref().and_then(|p| regex::Regex::new(p).ok());
        AtBase { base, declaration, shapes: OnceCell::new(), substitutes: OnceCell::new(), approvals: OnceCell::new(), review_pattern }
    }

    fn decl(&self) -> &DesignEvidenceDecl {
        &self.declaration.decl
    }

    fn shapes(&self) -> Result<&ExistingShapes, String> {
        let rel = self.decl().existing.as_deref();
        once(&self.shapes, || parsed(rel, base_text(self.base, rel)?, ExistingShapes::parse))
    }

    fn substitutes(&self) -> Result<&SubstituteCounts, String> {
        let rel = self.decl().existing_substitutes.as_deref();
        once(&self.substitutes, || parsed(rel, base_text(self.base, rel)?, SubstituteCounts::parse))
    }

    fn approvals(&self) -> Result<&BaseApprovalsRead, String> {
        once(&self.approvals, || {
            let guard = self.decl().guard.as_ref();
            let rel = guard.and_then(|g| g.approvals.as_deref());
            let raw = parsed(rel, base_text(self.base, rel)?, Approvals::parse)?;
            let pattern = guard.and_then(guard::approval_pattern);
            let spelled = raw.clone().spelled(pattern.as_ref());
            Ok(BaseApprovalsRead { raw, spelled, pattern })
        })
    }
}

#[derive(Serialize)]
struct ShapesLedger {
    shapes: BTreeMap<String, String>,
}

#[derive(Serialize)]
struct CountsLedger {
    counts: BTreeMap<String, u32>,
}

fn from_guard(rule: &'static str, hits: Vec<GuardHit>) -> impl Iterator<Item = Hit> {
    hits.into_iter().map(move |h| Hit { rel: h.rel, rule, detail: h.detail, reason: h.reason })
}

/// The base's version of a file as a source (None if the base has no such file).
fn base_source(at: &AtBase, rel: &str) -> Result<Option<String>, String> {
    base_text(at.base, Some(rel))
}

/// The ledger one module is judged with: the base ledger's lines of the module, then every type of the base's version of the module in its base shape (a type unchanged
/// from the base passes).
fn module_shapes(at: &AtBase, rel: &str, base: Option<&str>) -> Result<ExistingShapes, String> {
    let prefix = format!("{}::", rel);
    let mut shapes: BTreeMap<String, String> =
        at.shapes()?.lines().filter(|(key, _)| key.starts_with(&prefix)).map(|(k, v)| (k.to_string(), v.to_string())).collect();
    for shape in base.map(|text| evidence::shapes_of(rel, text)).transpose()?.unwrap_or_default() {
        shapes.insert(format!("{}{}", prefix, shape.name), shape.fingerprint());
    }
    let text = toml::to_string(&ShapesLedger { shapes }).map_err(|e| e.to_string())?;
    ExistingShapes::parse(&text)
}

/// The counts one module is judged with: the larger of the base ledger's count and the base version's count, per kind.
fn module_counts(at: &AtBase, rel: &str, base: Option<&str>) -> Result<SubstituteCounts, String> {
    let prefix = format!("{}::", rel);
    let mut counts: BTreeMap<String, u32> =
        at.substitutes()?.lines().filter(|(key, _)| key.starts_with(&prefix)).map(|(k, v)| (k.to_string(), v)).collect();
    let mut found: BTreeMap<String, u32> = BTreeMap::new();
    for hit in base.map(substitute_hits).transpose()?.unwrap_or_default().into_iter().filter(|h| h.kind.stops()) {
        *found.entry(format!("{}{}", prefix, hit.kind.word())).or_insert(0) += 1;
    }
    for (key, count) in found {
        let allowed = counts.entry(key).or_insert(0);
        *allowed = (*allowed).max(count);
    }
    let text = toml::to_string(&CountsLedger { counts }).map_err(|e| e.to_string())?;
    SubstituteCounts::parse(&text)
}

/// The hits of one module of the population, as it is after the change (`source`).
fn judge_module(at: &AtBase, now: &ChangedTree, rel: &str, source: String) -> Result<Vec<Hit>, String> {
    let evidence_rel = evidence::evidence_rel(rel);
    let evidence_text = match now.read(&evidence_rel) {
        FileRead::Present(text) => Some(text),
        FileRead::Absent => None,
        FileRead::Unreadable(reason) => return Err(reason),
    };
    let base = base_source(at, rel)?;
    let ledger = module_shapes(at, rel, base.as_deref())?;
    let mut hits: Vec<Hit> = evidence::judge(rel, &source, evidence_text.as_deref(), &ledger, at.review_pattern.as_ref())?
        .into_iter()
        .chain(match at.decl().guard {
            Some(_) => evidence::grown_fields(rel, &source, at.shapes()?, || base.clone(), &at.approvals()?.spelled)?,
            None => Vec::new(),
        })
        .chain(cohesion::judge(rel, &source, base.as_deref(), &at.approvals()?.spelled)?)
        .map(|h| Hit { rel: rel.to_string(), rule: h.problem.rule(), detail: h.problem.key_detail(&h.name), reason: h.problem.describe(&h.name, &evidence_rel) })
        .collect();
    if substitutes::wants(rel, at.decl()) {
        let counts = module_counts(at, rel, base.as_deref())?;
        hits.extend(substitutes::judge(rel, &source, &counts)?.into_iter().map(|excess| Hit {
            rel: rel.to_string(),
            rule: TYPE_SUBSTITUTE,
            detail: excess.kind.word().to_string(),
            reason: format!(
                "{} has {} {} values standing in for a type (the base allows {}) — give the value a type (defrecord) instead",
                rel,
                excess.hits.len(),
                excess.kind.word(),
                excess.allowed
            ),
        }));
    }
    Ok(hits)
}

/// The hits of a changed ledger or approvals file (DOEFF214), against its version at the base.
fn judge_guarded(at: &AtBase, now: &ChangedTree, rel: &str) -> Result<Vec<Hit>, String> {
    let decl = at.decl();
    let read = |parse: &dyn Fn(&str) -> Result<(), String>| -> Result<Option<String>, String> {
        match now.read(rel) {
            FileRead::Present(text) => parse(&text).map(|_| Some(text)).map_err(|reason| format!("{} cannot be parsed: {}", rel, reason)),
            FileRead::Absent => Ok(None),
            FileRead::Unreadable(reason) => Err(reason),
        }
    };
    let mut hits = Vec::new();
    if decl.existing.as_deref() == Some(rel) {
        let text = read(&|t| ExistingShapes::parse(t).map(|_| ()))?;
        let shapes = text.map(|t| ExistingShapes::parse(&t)).transpose()?.unwrap_or_default();
        hits.extend(from_guard(LEDGER_GUARD, guard::grown_shapes(rel, &shapes, at.shapes()?, &at.approvals()?.spelled)));
    }
    if decl.existing_substitutes.as_deref() == Some(rel) {
        let text = read(&|t| SubstituteCounts::parse(t).map(|_| ()))?;
        let counts = text.map(|t| SubstituteCounts::parse(&t)).transpose()?.unwrap_or_default();
        hits.extend(from_guard(LEDGER_GUARD, guard::grown_substitutes(rel, &counts, at.substitutes()?, &at.approvals()?.spelled)));
    }
    if decl.guard.as_ref().and_then(|g| g.approvals.as_deref()) == Some(rel) {
        let text = read(&|t| Approvals::parse(t).map(|_| ()))?;
        let approvals = text.map(|t| Approvals::parse(&t)).transpose()?.unwrap_or_default();
        hits.extend(from_guard(LEDGER_GUARD, guard::unspelled_approvals(rel, &approvals, &at.approvals()?.raw, at.approvals()?.pattern.as_ref())));
    }
    Ok(hits)
}

/// The hit if the declaration after the change differs from the base's and no approval at the base covers the new spelling (removing it needs the value `absent`).
fn judge_declaration(at: &AtBase, now: &ChangedTree) -> Result<Option<Hit>, String> {
    let file = &at.declaration.file;
    let spelled = spelling_now(now, file)?;
    if spelled.as_deref() == Some(at.declaration.spelling.as_str()) {
        return Ok(None);
    }
    let value = spelled.as_deref().map(declaration_fingerprint).unwrap_or_else(|| REMOVED_DECLARATION.to_string());
    if at.approvals()?.spelled.covers(ApprovalLedger::Declaration, ":design-evidence", &value) {
        return Ok(None);
    }
    Ok(Some(Hit {
        rel: file.clone(),
        rule: LEDGER_GUARD,
        detail: "declaration:design-evidence".to_string(),
        reason: format!(
            "{} changes the :design-evidence declaration of the base (now {}) without an approval at the base — narrowing it or removing it is a way around DOEFF212 to 214",
            file, value
        ),
    }))
}

/// Judges the changed paths (Err = cannot judge: something the judgment reads at the base or in the tree cannot be read).
pub(crate) fn judge(base: &BaseTree, now: &ChangedTree, declaration: &BaseDeclaration, paths: &[String], clock: &Clock) -> Result<Vec<Hit>, String> {
    let at = AtBase::load(base, declaration);
    clock.mark("judge_load");
    let mut hits: Vec<Hit> = judge_declaration(&at, now)?.into_iter().collect();
    for rel in paths {
        hits.extend(judge_guarded(&at, now, rel)?);
    }
    // A module the change removed has no type after the change, so nothing of it can be made or grow: it is judged without reading its
    // base (a land that removes hundreds of modules reads none of them). What a removal can loosen is still judged: a removed ledger or
    // approvals file against the base's (judge_guarded above), and a removed evidence file through the module next to it that stays.
    let mut removed = 0;
    for rel in modules(now, paths, Some(at.decl())) {
        match now.read(&rel) {
            FileRead::Present(source) => hits.extend(judge_module(&at, now, &rel, source)?),
            FileRead::Absent => removed += 1,
            FileRead::Unreadable(reason) => return Err(reason),
        }
    }
    clock.tally("removed_modules_skipped", removed);
    clock.mark("judge");
    Ok(hits)
}

/// Judges the changed paths of a base without a `:design-evidence` declaration (`--undeclared`): only DOEFF215 and DOEFF216, which read the source and its base
/// version alone. DOEFF212 to 214 read the declaration, its ledgers, and its approvals, so they do not apply; no approval is at the base, so none covers a field.
pub(crate) fn judge_undeclared(base: &BaseTree, now: &ChangedTree, paths: &[String], clock: &Clock) -> Result<Vec<Hit>, String> {
    let approvals = BaseApprovals::default();
    clock.mark("judge_load");
    let mut hits = Vec::new();
    let mut removed = 0;
    for rel in modules(now, paths, None) {
        match now.read(&rel) {
            FileRead::Present(source) => {
                let was = base_text(base, Some(&rel))?;
                let evidence_rel = evidence::evidence_rel(&rel);
                hits.extend(cohesion::judge(&rel, &source, was.as_deref(), &approvals)?.into_iter().map(|h| Hit {
                    rel: rel.clone(),
                    rule: h.problem.rule(),
                    detail: h.problem.key_detail(&h.name),
                    reason: h.problem.describe(&h.name, &evidence_rel),
                }));
            }
            FileRead::Absent => removed += 1,
            FileRead::Unreadable(reason) => return Err(reason),
        }
    }
    clock.tally("removed_modules_skipped", removed);
    clock.mark("judge");
    Ok(hits)
}

/// The modules of the population a change touches: each changed .hy or .rs, and the module next to each changed evidence file. Without a declaration (None —
/// `--undeclared`) every changed .hy and .rs is of the population.
pub(crate) fn modules(now: &ChangedTree, paths: &[String], decl: Option<&DesignEvidenceDecl>) -> BTreeSet<String> {
    let suffix = ".evidence.toml";
    let mut modules: BTreeSet<String> = BTreeSet::new();
    for rel in paths {
        if let Some(stem) = rel.strip_suffix(suffix) {
            modules.extend([format!("{}.hy", stem), format!("{}.rs", stem)].into_iter().filter(|m| now.has(m)));
        } else {
            modules.insert(rel.clone());
        }
    }
    match decl {
        Some(decl) => modules.retain(|rel| evidence::wants(rel, decl)),
        None => modules.retain(|rel| rel.ends_with(".hy") || rel.ends_with(".rs")),
    }
    modules
}
