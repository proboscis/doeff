//! The closed kinds of a Hy file's top-level forms and of the names its `import` and `require` forms bind, as they are written to the evidence.

use serde::ser::SerializeMap;
use serde::Serialize;

/// What a definition is (the kind of its entity).
#[derive(Serialize, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub(super) enum DefKind {
    Function,
    Type,
    Value,
    Module,
}

/// Where a definition's spec is written: in its docstring, in the comment block right above it (with the sha256 of that block), or nowhere.
#[derive(Serialize)]
#[serde(tag = "spec", rename_all = "lowercase")]
pub(super) enum Spec {
    Docstring,
    Comment { above: String },
    #[serde(rename = "none")]
    Absent,
}

/// What names a definition: its entity kind, its name and the head that defines it (`defrecord`, `val`, …).
#[derive(Serialize)]
pub(super) struct Ident {
    pub(super) kind: DefKind,
    pub(super) name: String,
    pub(super) head: String,
}

/// A definition or the module's declaration with its ident, the sha256 of its bytes, what it reads (the names it mentions and `macro:<head>`) and its spec.
#[derive(Serialize)]
pub(super) struct Defined {
    #[serde(flatten)]
    pub(super) ident: Ident,
    pub(super) digest: String,
    pub(super) reads: Vec<String>,
    #[serde(flatten)]
    pub(super) spec: Spec,
}

/// An `import` or `require` form: its head and the sha256 of its bytes.
#[derive(Serialize)]
pub(super) struct Header {
    pub(super) head: String,
    pub(super) digest: String,
}

/// One top-level form, classified in a closed way (`class` = def | decl | import | require | other).
#[derive(Serialize)]
#[serde(tag = "class", rename_all = "lowercase")]
pub(super) enum FormFact {
    Def(Defined),
    Decl(Defined),
    Import(Header),
    Require(Header),
    Other { digest: String },
}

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

