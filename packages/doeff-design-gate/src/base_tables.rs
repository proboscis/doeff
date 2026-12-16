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

/// The text of `rel` at the base (None = no path, or the base has no such file; Err = the file cannot be read).
pub(crate) fn base_text(base: &BaseTree, rel: Option<&str>) -> Result<Option<String>, String> {
    match rel.map(|rel| (rel, base.read(rel))) {
        None | Some((_, FileRead::Absent)) => Ok(None),
        Some((_, FileRead::Present(text))) => Ok(Some(text)),
        Some((rel, FileRead::Unreadable(reason))) => Err(format!("{} at the base cannot be read: {}", rel, reason)),
    }
}

/// `text` (of `rel`) parsed by `parse`, or the empty ledger when there is no text.
pub(crate) fn parsed<T: Default>(rel: Option<&str>, text: Option<String>, parse: impl Fn(&str) -> Result<T, String>) -> Result<T, String> {
    match text {
        None => Ok(T::default()),
        Some(text) => parse(&text).map_err(|reason| format!("{} at the base cannot be parsed: {}", rel.unwrap_or(""), reason)),
    }
}

/// The shapes ledger `decl` names, at the base.
pub(crate) fn base_shapes(base: &BaseTree, decl: &DesignEvidenceDecl) -> Result<ExistingShapes, String> {
    let rel = decl.existing.as_deref();
    parsed(rel, base_text(base, rel)?, ExistingShapes::parse)
}

/// The approvals `decl`'s guard names, at the base.
pub(crate) fn base_approvals(base: &BaseTree, decl: &DesignEvidenceDecl) -> Result<BaseApprovalsRead, String> {
    let guard = decl.guard.as_ref();
    let rel = guard.and_then(|g| g.approvals.as_deref());
    let raw = parsed(rel, base_text(base, rel)?, Approvals::parse)?;
    let pattern = guard.and_then(guard::approval_pattern);
    let spelled = raw.clone().spelled(pattern.as_ref());
    Ok(BaseApprovalsRead { raw, spelled, pattern })
}
