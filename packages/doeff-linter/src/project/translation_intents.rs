//! The rule on the intents a translation handler emits.

use crate::models::Severity;
use crate::position::LineIndex;
use super::draft::Draft;
use super::explain::Explain;
use super::layer_files::{LayerFile, SiteIndex};
use super::layers::{LayerId, LayerSettings};
use super::names::hy_mangle;
use super::rule::ProjectRule;
use super::settings;
use super::signatures;

/// DOEFF130: judge where a translation-layer handler emits a business intent (error — a violation of the responsibility boundary). A business intent = a fired call whose head is
/// a capitalized name (a type) of a module in the settings' intent_layers and belongs to the same service as the handler (public intents of other services are not counted). If the fired call's head is a repo defk, follow it down to max_depth levels —
/// names in the definition's own text alone would let an intent through via an imported function (the independent review of #942).
pub(super) fn judge_translation_intents(
    file: &LayerFile,
    source: &str,
    layers: &LayerSettings,
    translation: &settings::TranslationSettings,
    index: &SiteIndex<'_>,
    world: &signatures::World,
) -> Vec<Draft> {
    let intent_layer_of = |qualified: &str| -> Option<LayerId> {
        let (module, name) = qualified.rsplit_once('.')?;
        // Only type names (capitalized head) — the intent layer holds only types
        if !name.starts_with(|c: char| c.is_ascii_uppercase()) {
            return None;
        }
        let site = index.get(module).or_else(|| index.get(&format!("{}.__init__", module)))?;
        // Emitting another service's public intent is the translation's job (the same reading as DOEFF156's "public effects of other services").
        // Only intents of the same service as the handler are stopped. If either service cannot be decided (a layer-first location), it is counted as before.
        let other_service = matches!((&site.service, &file.site.service), (Some(intent), Some(handler)) if intent != handler);
        (translation.intent_layers.contains(&site.layer) && !other_service).then_some(site.layer)
    };
    let is_intent = |qualified: &str| intent_layer_of(qualified).is_some();
    let lines = LineIndex::new(source);
    let handler_layer = &layers.layers[file.site.layer.0].name;
    signatures::translation_intents(world, &file.file.rel, source, &is_intent, translation.max_depth)
        .into_iter()
        .map(|intent| {
            let intent_layer = intent_layer_of(&intent.qualified).map(|id| layers.layers[id.0].name.clone()).unwrap_or_default();
            let message = match intent.via() {
                Some(via) => format!(
                    "{}: handler {} (layer {}) goes through {} and emits, from layer {}, the business intent {} — a translation handler emits only doeff's generic effects",
                    file.file.rel, intent.handler, handler_layer, via, intent_layer, intent.effect()
                ),
                None => format!(
                    "{}: handler {} (layer {}) emits, from layer {}, the business intent {} — a translation handler emits only doeff's generic effects",
                    file.file.rel, intent.handler, handler_layer, intent_layer, intent.effect()
                ),
            };
            Draft {
                rule: ProjectRule::TranslationEmitsIntent,
                layer: Some(file.site.layer),
                rel: file.file.rel.clone(),
                path: file.file.path.clone(),
                range: lines.range(intent.start, intent.end),
                message,
                detail: Some(format!("{}::{}", hy_mangle(&intent.handler), intent.qualified)),
                base: Severity::Error,
                explain: Explain::TranslationIntent { intent, handler_layer: handler_layer.clone(), intent_layer },
            }
        })
        .collect()
}
