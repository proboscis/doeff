//! The rule on what a domain layer uses of the lower layers.

use crate::models::Severity;
use crate::position::LineIndex;
use super::architecture;
use super::business_fakes;
use super::draft::Draft;
use super::explain::Explain;
use super::layer_files::LayerFile;
use super::layers::LayerSettings;
use super::names::hy_mangle;
use super::rule::ProjectRule;
use super::settings;
use super::signatures;

/// The handler package of DOEFF174 — for one spelling of :lower-layer-modules, the module with the last separator removed (`doeff_records.effects` ->
/// `doeff_records`). If there is no separator, the spelling itself. So that handlers of other modules of the same package (signal source, record client) are also counted.
fn lower_layer_package(pattern: &str) -> &str {
    let module = pattern.trim_end_matches('*').trim_end_matches('.');
    module.rsplit_once('.').map(|(package, _)| package).unwrap_or(module)
}

/// DOEFF174: judge where a business-layer definition emits a lower-layer effect (including forms reached by following defks) and where it wraps a handler of a lower-layer package
/// (error — a violation of the responsibility boundary).
pub(super) fn judge_lower_layer_uses(
    file: &LayerFile,
    source: &str,
    layers: &LayerSettings,
    translation: &settings::TranslationSettings,
    decl: &architecture::BusinessFakes,
    world: &signatures::World,
) -> Vec<Draft> {
    let packages: Vec<&str> = decl.lower_layer_modules.iter().map(|p| lower_layer_package(p)).collect();
    let is_handler = |qualified: &str| {
        let module = business_fakes::module_of_effect(qualified);
        packages.iter().any(|package| module == *package || module.starts_with(&format!("{}.", package)))
    };
    // Effects = those of modules in :lower-layer-modules. Running a definition outside the repo in another module of the same package (a defk that wraps an effect, such as read-typed of doeff_records.typed)
    // is also counted — a definition outside the repo is not in the inference table and its effects cannot be followed, so the moment it is run it is regarded as a raw operation.
    let is_effect = |qualified: &str| {
        business_fakes::lower_layer_module(business_fakes::module_of_effect(qualified), decl)
            || (is_handler(qualified) && !world.definitions.contains_key(qualified))
    };
    let lines = LineIndex::new(source);
    let layer = layers.layers[file.site.layer.0].name.clone();
    signatures::lower_layer_uses(world, &file.file.rel, source, &is_effect, &is_handler, translation.max_depth)
        .into_iter()
        .map(|found| {
            let message = match (&found.kind, found.via()) {
                (signatures::LowerLayerKind::Handler, _) => format!(
                    "{}: definition {} (layer {}) wraps the lower-layer handler {} — wrapping a handler that answers the record service's raw operations is the job of the assembly layer; a business layer emits only domain effects",
                    file.file.rel, found.definition, layer, found.name()
                ),
                (_, Some(via)) => format!(
                    "{}: definition {} (layer {}) goes through {} and emits the lower-layer effect {} — raw operations of the record service are the handler's job; a business layer emits only domain effects",
                    file.file.rel, found.definition, layer, via, found.name()
                ),
                (_, None) => format!(
                    "{}: definition {} (layer {}) emits the lower-layer effect {} — raw operations of the record service are the handler's job; a business layer emits only domain effects",
                    file.file.rel, found.definition, layer, found.name()
                ),
            };
            Draft {
                rule: ProjectRule::LowerLayerInDomain,
                layer: Some(file.site.layer),
                rel: file.file.rel.clone(),
                path: file.file.path.clone(),
                range: lines.range(found.start, found.end),
                message,
                detail: Some(format!("{}::{}", hy_mangle(&found.definition), found.qualified)),
                base: Severity::Error,
                explain: Explain::LowerLayerUse { found, layer: layer.clone() },
            }
        })
        .collect()
}
