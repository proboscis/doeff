//! The draft of a violation, which every rule makes before laws and the registry are applied.

use std::path::PathBuf;

use crate::models::Severity;
use crate::position::Range;
use super::explain::Explain;
use super::layers::LayerId;
use super::rule::ProjectRule;

/// A draft of a violation (before laws and the registry are applied).
pub(super) struct Draft {
    pub(super) rule: ProjectRule,
    pub(super) layer: Option<LayerId>,
    pub(super) rel: String,
    pub(super) path: PathBuf,
    pub(super) range: Range,
    pub(super) message: String,
    /// Detail after the `<rule>` of the key (None if none).
    pub(super) detail: Option<String>,
    pub(super) base: Severity,
    /// Material for the explanation.
    pub(super) explain: Explain,
}
