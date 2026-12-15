//! The closed kinds of a Hy file's top-level forms, as they are written to the evidence.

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

/// What only some definitions carry: an effect (`defeffect`) names the types its `:answer` answers with and the types of its input fields, a value (`val`) says whether it is
/// a closed union of names, every other definition has nothing more.
#[derive(Serialize)]
#[serde(untagged)]
pub(super) enum DefDetail {
    Plain {},
    /// Every type the `:answer` names before the shared ones are dropped from `reads` (the ones of another file too; less its `:absent` / `:failure` members — the same
    /// facts as an operation's `declared`). `reads` leaves out a type that two effects list (the module's head comment joins only the private ones), so a reader finds
    /// the types an effect answers with here. Absent when the effect is not among the file's effects.
    Effect {
        #[serde(skip_serializing_if = "Option::is_none")]
        answers: Option<Vec<String>>,
        /// Every type the `T` of an input field `(: name T)` of `:fields` names (sorted — written, as an empty list, for an effect with no input field, so a reader never mistakes
        /// an effect with no input for one whose inputs were not read). Absent with `answers` when the effect is not among the file's effects, and for an effect whose
        /// input fields are not written that way.
        #[serde(skip_serializing_if = "Option::is_none")]
        inputs: Option<Vec<String>>,
    },
    /// Whether the value of a `val` is a union of plain names `(| A B …)` (each name once): the names are in `reads`.
    Val { closed_union: bool },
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
    Def {
        #[serde(flatten)]
        defined: Defined,
        #[serde(flatten)]
        detail: DefDetail,
    },
    Decl(Defined),
    Import(Header),
    Require(Header),
    Other { digest: String },
}
