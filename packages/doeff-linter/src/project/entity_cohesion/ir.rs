//! The language-neutral reading of one module (`EntityCohesionIR`): what the Python, Hy, and Rust readers produce and what every measure reads.
//!
//! An entity is a function, a type, a top-level value, or the module itself. A function's body is a list of units — one binding, one output it returns, or one
//! effect it causes — each with the names it reads (`Access`), the calls it makes, and the conditions it runs under. The readers decide only the spelling; the
//! measures (k_fn, LCOM4 + TCC, k_mod / k_mod*, ResponsibilitySpec) are written once over this reading.

use std::collections::BTreeSet;

use serde::Serialize;

/// The language a module is written in (decided by the file's extension).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Language {
    Python,
    Hy,
    Rust,
}

impl Language {
    /// The language of a path (None = not a source the linter reads).
    pub fn of(rel: &str) -> Option<Language> {
        if rel.ends_with(".py") {
            Some(Language::Python)
        } else if rel.ends_with(".hy") {
            Some(Language::Hy)
        } else if rel.ends_with(".rs") {
            Some(Language::Rust)
        } else {
            None
        }
    }
}

/// What an entity is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum EntityKind {
    Function,
    /// A Python `if __name__ == "__main__":` block: a process entry measured like a function, whose responsibility the function it calls carries.
    MainGuard,
    Type,
    Value,
    Module,
}

/// How far a definition is seen (`pub(in path)` names an ancestor; Python and Hy have only Private and Pub).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Visibility {
    Private,
    PubSuper,
    PubCrate,
    PubIn,
    Pub,
}

impl Visibility {
    /// The visibility of a language that knows only private and public names.
    pub fn of_private(private: bool) -> Visibility {
        if private {
            Visibility::Private
        } else {
            Visibility::Pub
        }
    }

    /// Whether the definition is seen outside its own module (by the parent at least) — what a module boundary exposes.
    pub fn exposed(self) -> bool {
        self != Visibility::Private
    }
}

/// One read of a name: the name alone, or one field of it (`x.f`, `x["f"]`, `(get x "f")`, `(:f x)`). Hy names are kept with `-` read as `_`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Access {
    pub root: String,
    pub field: Option<String>,
}

impl Access {
    pub fn name(root: &str) -> Access {
        Access { root: root.to_string(), field: None }
    }

    pub fn field(root: &str, field: &str) -> Access {
        Access { root: root.to_string(), field: Some(field.to_string()) }
    }

    /// The spelling in the output (`args.dry_run`).
    pub fn spelled(&self) -> String {
        match &self.field {
            Some(field) => format!("{}.{}", self.root, field),
            None => self.root.clone(),
        }
    }
}

/// One call in a unit: the callee's last name, the reads of its receiver, and the reads of each argument (a keyword argument carries its keyword).
#[derive(Debug, Clone, Default)]
pub struct CallSite {
    pub callee: String,
    /// The reads of the receiver of a method call (`self` for `self.f(x)`, `self.inner` for `self.inner.f(x)`, `conn` for `conn.f()`); empty when the receiver is
    /// an expression with no name to read (`g().f()`), `None` when the call has no receiver (`f(x)`, `Type::f(x)`).
    pub receiver: Option<Vec<Access>>,
    pub args: Vec<(Option<String>, Vec<Access>)>,
}

/// What a unit of a function body does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnitKind {
    /// Binds local names (`x = …`, `(setv x …)`, `let x = …;`) — not an output.
    Bind,
    /// Binds the exception a handler caught to the name the handler gives it — not an output, and no input of the function either.
    Caught,
    /// One part of what the function returns (a returned tuple or dict literal is one unit per element).
    Return,
    /// An effect the function causes (a call whose value is dropped, a write to a field or a subscript, a yield).
    Effect,
    /// A refusal the function raises — an output like a return, and not an effect (a converter that refuses a bad input is still pure).
    Raise,
}

impl UnitKind {
    /// Whether a unit of this kind only gives a value its name, and so is no output.
    pub fn is_binding(self) -> bool {
        matches!(self, UnitKind::Bind | UnitKind::Caught)
    }
}

/// One unit of a function body.
#[derive(Debug, Clone)]
pub struct Unit {
    pub kind: UnitKind,
    pub line: usize,
    /// The local names a Bind unit binds.
    pub binds: Vec<String>,
    /// The reads outside the arguments of its calls.
    pub uses: Vec<Access>,
    pub calls: Vec<CallSite>,
    /// The reads of the conditions the unit runs under (enclosing branches, loops, and earlier guards that return).
    pub conds: Vec<Access>,
}

/// One branch of a function body: where it is and what its condition reads.
#[derive(Debug, Clone)]
pub struct Branch {
    pub line: usize,
    /// The reads outside the arguments of its calls (the receiver of a method call is one).
    pub uses: Vec<Access>,
    pub calls: Vec<CallSite>,
}

/// The default value of a parameter, as far as the measures read it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DefaultValue {
    Bool,
    None,
    Other,
}

/// One parameter of a function.
#[derive(Debug, Clone)]
pub struct Param {
    pub name: String,
    /// The annotation's spelling (`argparse.Namespace`, `bool`, `Option<u32>`, `(| str None)`).
    pub annotation: Option<String>,
    pub default: Option<DefaultValue>,
}

/// The body of a function.
#[derive(Debug, Clone, Default)]
pub struct FunctionBody {
    pub params: Vec<Param>,
    pub returns: Option<String>,
    pub units: Vec<Unit>,
    pub branches: Vec<Branch>,
    /// Local names bound from a carrier source (`parse_args()`, `os.environ`, `vars(…)`, a dict literal, `json.loads(…)`).
    pub carriers: BTreeSet<String>,
}

/// What a type or a value says outside its functions.
#[derive(Debug, Clone, Default)]
pub struct Declaration {
    /// The names it reads there: the types and the defaults of a type's fields, the text of a value (not the bases and decorators of a class).
    pub names: BTreeSet<String>,
    /// It holds a function (a method, a `lambda`, a closure) or declares an operation (a trait, an effect): more than data written down. Set too when the
    /// reader cannot tell.
    pub acts: bool,
}

/// What a definition is, with the reading only its kind has.
#[derive(Debug, Clone)]
pub enum Content {
    Function(FunctionBody),
    MainGuard(FunctionBody),
    Type(Declaration),
    Value(Declaration),
}

impl Content {
    /// The kind of the definition.
    pub fn kind(&self) -> EntityKind {
        match self {
            Content::Function(_) => EntityKind::Function,
            Content::MainGuard(_) => EntityKind::MainGuard,
            Content::Type(_) => EntityKind::Type,
            Content::Value(_) => EntityKind::Value,
        }
    }

    /// The body of a function or a main guard (None for a type and a value).
    pub(super) fn body(&self) -> Option<&FunctionBody> {
        match self {
            Content::Function(body) => Some(body),
            Content::MainGuard(body) => Some(body),
            Content::Type(_) => None,
            Content::Value(_) => None,
        }
    }
}

/// One top-level definition (or a method, which names its type in `owner`).
#[derive(Debug, Clone)]
pub struct Def {
    pub name: String,
    pub content: Content,
    pub line: usize,
    /// Not part of the module's surface (`_name` in Python, no `pub` in Rust, `-name`/`_name` in Hy).
    pub private: bool,
    /// The spelling of `private` in full (`pub(super)`, `pub(crate)`, …).
    pub visibility: Visibility,
    pub doc: Option<String>,
    /// Every name its text reads (the module's other definitions among them are its edges in k_mod).
    pub names: BTreeSet<String>,
    /// Every name it reads as a field (`x.f`, `:f`, `T { f }`).
    pub members: BTreeSet<String>,
    /// The type a method belongs to (Python class body, Rust `impl T`).
    pub owner: Option<String>,
    /// The trait a method of `impl Trait for T` implements (Rust only) — the trait's definition, not the method, decides the signature.
    pub implements: Option<TraitImpl>,
    /// The definition's source text (the gate compares it with the base to know which entities the change touched).
    pub text: String,
}

/// The trait an `impl Trait for T` block implements: its last name (`Formatter` for `serde_json::ser::Formatter`) and where it is defined.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TraitImpl {
    pub name: String,
    pub origin: TraitOrigin,
}

/// Where a trait is defined, as far as one file shows it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TraitOrigin {
    /// The crate of the file: defined in the file, or named through `crate::`, `self::`, `super::`, a module of the file, or a glob of those.
    ThisCrate,
    /// Another crate (std's prelude among them) — its signature is not the implementation's to change.
    Foreign,
}

/// One function of a type, as LCOM4 and TCC read it.
#[derive(Debug, Clone)]
pub struct Method {
    pub name: String,
    /// The fields of the type it reads or writes.
    pub fields: BTreeSet<String>,
    pub calls: BTreeSet<String>,
}

/// One record, struct, or class with the functions of it.
#[derive(Debug, Clone)]
pub struct TypeShape {
    pub name: String,
    pub line: usize,
    pub fields: Vec<String>,
    pub methods: Vec<Method>,
    /// The fields that hold a callable (Rust — `callable`; empty for Python and Hy): k_type* reads a method that touches only these as touching no field.
    pub callable: BTreeSet<String>,
}

/// The reading of one module.
#[derive(Debug, Clone)]
pub struct ModuleIr {
    pub rel: String,
    pub language: Language,
    pub doc: Option<String>,
    pub defs: Vec<Def>,
    pub types: Vec<TypeShape>,
    /// The effects the module defines (Hy only — empty for Python and Rust).
    pub effects: Vec<EffectDecl>,
    /// What the module adds to the module tree (read by `meso` across the modules of one crate; empty for Python and Hy).
    pub meso: MesoFacts,
}

/// One Hy effect declaration (`defeffect` or `defclass` on `EffectBase`) with the `:answer` types it joins or declares, along with the types of its input fields.
///
/// `answer` holds the same-module types joined to it in k_mod (empty for `defclass`); `declared` holds every `:answer` type named (sorted, less `:absent` / `:failure` members);
/// `inputs` holds every type the input fields `(: name T)` name (sorted — empty when the effect has no input field; None when a field is not written that way, and for `defclass`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct EffectDecl {
    pub name: String,
    pub line: usize,
    pub answer: Vec<String>,
    pub declared: Vec<String>,
    pub inputs: Option<Vec<String>>,
}

/// The facts of one module that only matter across modules.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MesoFacts {
    /// The types the module has an inherent `impl Type` block for (`impl Trait for Type` is not one).
    pub inherent_impls: BTreeSet<String>,
    /// The `use super::*;` outside inline modules (`mod tests { … }` is not counted).
    pub use_super_globs: usize,
    /// The lines holding code outside inline modules (comments, attributes, and blank lines are not counted).
    pub impl_lines: usize,
}
