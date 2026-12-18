//! The modules of a types-only layer keep their k_mod* as a fact and are not refused for it (code-quality docs/design/unified-srp-refactoring-pipeline/v1.md
//! 5.6 item 6 and DOEFF221): a module the base's declaration places in a layer declared `:types-only` holds data the layer's operations name — its types do
//! not read each other, so every type it adds is a component of its own and a rise of k_mod* says nothing about a second responsibility. Such a module's rise
//! is left out of `new_findings` (and of a move's `existing`); `after.module.k_mod_star` and `before.k_mod_star` still carry the count.
//!
//! Whether a module is of a types-only layer is read from the declaration (the layer's `:types-only`, the placement the layer rules judge with — its declared
//! location, else its `:role` tag under the root), not inferred from the kinds of its definitions: a module value such as `MODULE-TAGS` is not a type, and a
//! module that may hold functions is never such a layer's (DOEFF103 refuses them there). A base whose declaration cannot be read keeps every finding.

use std::path::Path;

use doeff_linter::project::architecture::Architecture;
use doeff_linter::project::declared_layers::DeclaredLayers;

use super::{BaseOrigin, Change, ChangedEntry, Measure};
use crate::declaration::declaration_files;
use crate::git::BaseTree;

const ISLANDS: &str = "module-islands";

/// Leaves the `module-islands` findings of the changed modules the base's declaration places in a types-only layer out of `modules` (the entries of
/// `changes`, in their order). The declaration is read only when such a finding is there.
pub(super) fn keep_types_only_islands_as_facts(tree: &BaseTree, changes: &[Change], modules: &mut [ChangedEntry]) {
    if !modules.iter().any(|entry| entry.new_findings.iter().any(|f| f.kind == ISLANDS)) {
        return;
    }
    let layers = declaration_files(&tree.as_commit()).and_then(|files| {
        let files = files.ok_or_else(|| "no declaration at the base".to_string())?;
        let sources: Vec<(&Path, &str)> = files.iter().map(|(rel, text)| (Path::new(rel.as_str()), text.as_str())).collect();
        let arch = Architecture::parse_sources(&sources, tree.repo()).map_err(|problems| problems.join("; "))?;
        DeclaredLayers::from_declaration(&arch).map_err(|problems| problems.join("; "))
    });
    let layers = match layers {
        Ok(layers) => layers,
        Err(reason) => {
            eprintln!("doeff-design-gate cohesion: the types-only layers are unknown, every module-islands finding is kept — {}", reason);
            return;
        }
    };
    for (change, entry) in changes.iter().zip(modules.iter_mut()) {
        let Some(now) = change.now.as_deref() else { continue };
        if !layers.layer_of(&change.rel, now).is_some_and(|layer| layer.types_only) {
            continue;
        }
        entry.new_findings.retain(|f| f.kind != ISLANDS);
        if let Measure::Measured { origin: BaseOrigin::Moved { moved_from }, .. } = &mut entry.measure {
            moved_from.existing.retain(|f| f.kind != ISLANDS);
        }
    }
}
