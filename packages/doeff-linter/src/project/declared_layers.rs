//! The layers a declaration places modules in, read for a reader that has the declaration and not the project settings.

use super::layers::{self, LayerSettings, LayerSpec};
use super::settings::{ProjectSections, ProjectSettings};
use super::layer_files::{classify_layer_file, infer_layer_site};
use super::architecture;

/// The layers of one architecture declaration, with the placement the layer rules judge modules by.
pub struct DeclaredLayers(LayerSettings);

impl DeclaredLayers {
    /// Reads the layers and roles of `arch` alone, with the root its `:role` tags are inferred under, as config.rs does when the declaration is the only source.
    pub fn from_declaration(arch: &architecture::Architecture) -> Result<Self, Vec<String>> {
        let (layer_section, role_section) = (arch.layers_section(), arch.roles_section());
        let sections = ProjectSections {
            layers: Some(&layer_section),
            tags: None,
            roles: Some(&role_section),
            environment_names: None,
            raw_side_effects: None,
            laws: &[],
            registry: None,
            services: None,
            definitions: None,
            program_sleep: None,
            bare_calls: None,
            test_sleep: None,
        };
        let mut settings = ProjectSettings::validate(&sections)?.layers.ok_or_else(|| vec!["the declaration has no layers".to_string()])?;
        settings.infer_root = Some(layers::normalize_dir(&arch.root));
        Ok(Self(settings))
    }

    /// The layer the module `rel` with the text `source` is placed in by its declared location, else by its `:role` tag, or None when it is in no layer.
    pub fn layer_of(&self, rel: &str, source: &str) -> Option<&LayerSpec> {
        let layers = &self.0;
        classify_layer_file(rel, layers).or_else(|| infer_layer_site(rel, source, layers)).map(|(site, _)| &layers.layers[site.layer.0])
    }
}
