//! The ledgers of the `:design-evidence` declaration read at the base: the shapes ledger (`:existing`) and the approvals (`:guard :approvals`, spelled by
//! `:approval-pattern`). The judgment (DOEFF212・DOEFF214) and the base rules of `cohesion --include-base-rules` open them here, so the facts a review is
//! given are read the same way the change is judged.

use doeff_linter::project::architecture::DesignEvidenceDecl;
use doeff_linter::project::design_evidence::ExistingShapes;
use doeff_linter::project::ledger_guard::{self as guard, Approvals, BaseApprovals};

use crate::git::{BaseTree, FileRead};

/// The approvals at the base as written and as their pattern spells them.
pub(crate) struct BaseApprovalsRead {
    pub(crate) raw: Approvals,
    pub(crate) spelled: BaseApprovals,
    pub(crate) pattern: Option<regex::Regex>,
}

/// The text of `rel` at the base (None = the base has no such file, or a link — a symlink or a submodule — holds the path; Err = the file cannot be read).
pub(crate) fn base_text(base: &BaseTree, rel: &str) -> Result<Option<String>, String> {
    match base.read(rel) {
        FileRead::Absent => Ok(None),
        FileRead::Present(text) => Ok(Some(text)),
        FileRead::Unreadable(reason) => Err(format!("{} at the base cannot be read: {}", rel, reason)),
        // A link holds no source of its own: the base has no text at this path.
        FileRead::Link(_) => Ok(None),
    }
}

/// The ledger at `rel` of the base parsed by `parse`, the empty ledger when the base has no such file.
pub(crate) fn ledger_at<T: Default>(base: &BaseTree, rel: &str, parse: impl Fn(&str) -> Result<T, String>) -> Result<T, String> {
    match base_text(base, rel)? {
        None => Ok(T::default()),
        Some(text) => parse(&text).map_err(|reason| format!("{} at the base cannot be parsed: {}", rel, reason)),
    }
}

/// The ledger of a declaration that may name no path: the empty ledger when it names none.
pub(crate) fn declared_ledger<T: Default>(base: &BaseTree, named: &NamedLedger, parse: impl Fn(&str) -> Result<T, String>) -> Result<T, String> {
    match named {
        NamedLedger::Absent => Ok(T::default()),
        NamedLedger::At(rel) => ledger_at(base, rel, parse),
    }
}

/// Whether a declaration names the path of a ledger.
pub(crate) enum NamedLedger<'a> {
    Absent,
    At(&'a str),
}

impl<'a> From<Option<&'a str>> for NamedLedger<'a> {
    /// A declaration's optional path read as the case it is.
    fn from(rel: Option<&'a str>) -> Self {
        rel.map_or(NamedLedger::Absent, NamedLedger::At)
    }
}

/// The shapes ledger `decl` names, at the base.
pub(crate) fn base_shapes(base: &BaseTree, decl: &DesignEvidenceDecl) -> Result<ExistingShapes, String> {
    declared_ledger(base, &decl.existing.as_deref().into(), ExistingShapes::parse)
}

/// The approvals `decl`'s guard names, at the base.
pub(crate) fn base_approvals(base: &BaseTree, decl: &DesignEvidenceDecl) -> Result<BaseApprovalsRead, String> {
    let guard = decl.guard.as_ref();
    let rel = guard.and_then(|g| g.approvals.as_deref());
    let raw = declared_ledger(base, &rel.into(), Approvals::parse)?;
    let pattern = guard.and_then(guard::approval_pattern);
    let spelled = raw.clone().spelled(pattern.as_ref());
    Ok(BaseApprovalsRead { raw, spelled, pattern })
}
