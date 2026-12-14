//! The names an `import` or `require` form binds, as they are written to the evidence.

use serde::ser::SerializeMap;
use serde::Serialize;

/// How a form binds names: by `import` or by `require` (a `require` name is a macro).
#[derive(Serialize, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub(super) enum Via {
    Import,
    Require,
}

impl Via {
    /// The form's word.
    pub(super) fn word(self) -> &'static str {
        match self {
            Via::Import => "import",
            Via::Require => "require",
        }
    }
}

/// What a binding takes from its module: the module itself (`(import a.b)` or `:as`), one name, or all of it (`*`).
#[derive(Clone, PartialEq, Eq)]
pub(super) enum Target {
    Module,
    Name(String),
    All,
}

impl Serialize for Target {
    /// Writes the `name` of the binding (nothing for the module itself, `*` for all of it).
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let name = match self {
            Target::Module => None,
            Target::Name(name) => Some(name.as_str()),
            Target::All => Some("*"),
        };
        let mut map = serializer.serialize_map(Some(usize::from(name.is_some())))?;
        if let Some(name) = name {
            map.serialize_entry("name", name)?;
        }
        map.end()
    }
}

/// One name an `import` or `require` form binds.
#[derive(Serialize, Clone, PartialEq, Eq)]
pub(super) struct Binding {
    pub(super) via: Via,
    pub(super) module: String,
    #[serde(flatten)]
    pub(super) target: Target,
    #[serde(rename = "as", skip_serializing_if = "Option::is_none")]
    pub(super) alias: Option<String>,
}

