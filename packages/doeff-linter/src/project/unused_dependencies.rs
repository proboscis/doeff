//! DOEFF117: the service dependencies that are declared but never read.

use std::collections::BTreeSet;
use std::path::Path;

use crate::models::Severity;
use super::architecture;
use super::draft::Draft;
use super::explain::Explain;
use super::paths::declared_rel;
use super::rule::ProjectRule;

/// DOEFF117 (info): a declared dependency that no module of that service reads. Positioned at the defservice name in architecture.hy.
pub(super) fn judge_unused_dependencies(root: &Path, architecture: &architecture::Architecture, crossings: &BTreeSet<(String, String)>) -> Vec<Draft> {
    let mut drafts = Vec::new();
    for service in &architecture.services {
        for dependency in &service.depends_on {
            if crossings.contains(&(service.name.clone(), dependency.clone())) {
                continue;
            }
            drafts.push(Draft {
                rule: ProjectRule::UnusedDependency,
                layer: None,
                rel: declared_rel(root, &service.file),
                path: service.file.clone(),
                range: service.range,
                message: format!("{}'s :depends-on entry {} is not read by any module of {}", service.name, dependency, service.name),
                detail: Some(format!("{}>{}", service.name, dependency)),
                base: Severity::Info,
                explain: Explain::UnusedDependency { service: service.name.clone(), dependency: dependency.clone() },
            });
        }
    }
    drafts
}
