//! The rule on declared effects that disagree with the inferred ones.

use crate::models::Severity;
use crate::position::LineIndex;
use super::definition_judge::is_definition_file;
use super::draft::Draft;
use super::explain::Explain;
use super::names::hy_mangle;
use super::rule::ProjectRule;
use super::settings;
use super::signatures;
use super::source_files::SourceFile;

/// DOEFF127: among the defks of business Hy files, for those that declare `:effects`, judge where the declaration and the inference disagree. Violation location = the head of the fired call that reaches an effect
/// not in the declaration / the name inside `:effects` of an effect that is not raised (shown at the violating place rather than as a count in the heading — #849).
pub(super) fn judge_effect_mismatches(
    file: &SourceFile,
    source: &str,
    definitions: &settings::DefinitionSettings,
    world: Option<&signatures::World>,
) -> Vec<Draft> {
    let Some(world) = world else { return Vec::new() };
    if !is_definition_file(&file.rel, definitions) || !source.contains(":effects") {
        return Vec::new();
    }
    let lines = LineIndex::new(source);
    signatures::effect_mismatches(world, &file.rel, source)
        .into_iter()
        .map(|mismatch| {
            let (start, end) = mismatch.span();
            let message = match &mismatch {
                signatures::EffectMismatch::Undeclared { definition, effect, via: Some(via), .. } => {
                    format!("{}: defk {} goes through {} and raises effect {}, which is not in :effects", file.rel, definition, via, effect)
                }
                signatures::EffectMismatch::Undeclared { definition, effect, via: None, .. } => {
                    format!("{}: defk {} fires effect {}, which is not in :effects", file.rel, definition, effect)
                }
                signatures::EffectMismatch::Unused { definition, effect, .. } => {
                    format!("{}: defk {} lists {} in :effects but does not raise it", file.rel, definition, effect)
                }
            };
            Draft {
                rule: ProjectRule::EffectsDisagreeWithInference,
                layer: None,
                rel: file.rel.clone(),
                path: file.path.clone(),
                range: lines.range(start, end),
                message,
                detail: Some(format!("{}::{}", hy_mangle(mismatch.definition()), mismatch.effect())),
                base: Severity::Warning,
                explain: Explain::EffectMismatch { mismatch },
            }
        })
        .collect()
}
