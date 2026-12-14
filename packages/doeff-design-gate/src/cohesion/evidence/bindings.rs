//! The names an `import` or `require` form binds, as they are written to the evidence.

use doeff_indexer::hy_index::reader::{Delim, Form, Node};
use serde::ser::SerializeMap;
use serde::Serialize;

use super::facts::{head, live, normal, text};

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

/// The bindings of the top-level `import` and `require` forms `forms` of `source`, with the diagnoses of what it cannot read.
pub(super) fn file_bindings(source: &str, forms: &[Form]) -> (Vec<Binding>, Vec<String>) {
    let (mut bound, mut unresolved) = (Vec::new(), Vec::new());
    for form in forms {
        let Some((head_name, items)) = head(source, form) else { continue };
        let via = match head_name {
            "import" => Via::Import,
            "require" => Via::Require,
            _ => continue,
        };
        let (found, unread) = bindings_of(source, via, &items);
        bound.extend(found);
        unresolved.extend(unread);
    }
    (bound, unresolved)
}

/// The bindings of an `import` or `require` form whose live items are `items` (the head first) with the diagnoses of what it cannot read: `(import a.b [X :as Y] c.d)`.
pub(super) fn bindings_of(source: &str, via: Via, items: &[&Form]) -> (Vec<Binding>, Vec<String>) {
    let (mut bound, mut unresolved) = (Vec::new(), Vec::new());
    let out = &mut bound;
    let mut pending: Option<String> = None;
    let mut rest = items.iter().skip(1).peekable();
    let flush = |pending: &mut Option<String>, out: &mut Vec<Binding>| {
        if let Some(module) = pending.take() {
            out.push(Binding { via, module, target: Target::Module, alias: None });
        }
    };
    while let Some(item) = rest.next() {
        match &item.node {
            Node::Symbol if text(source, item) == "*" => match pending.take() {
                Some(module) => out.push(Binding { via, module, target: Target::All, alias: None }),
                None => unresolved.push(format!("{} `*` without a module", via.word())),
            },
            Node::Symbol => {
                flush(&mut pending, out);
                pending = Some(normal(text(source, item)));
            }
            Node::Seq { delim: Delim::Bracket, items: names } => match pending.take() {
                Some(module) => {
                    let names = live(names);
                    let mut at = names.iter().peekable();
                    while let Some(name) = at.next() {
                        if !matches!(name.node, Node::Symbol) {
                            unresolved.push(format!("{} of {}: a name that is not a symbol", via.word(), module));
                            continue;
                        }
                        let alias = match at.peek() {
                            Some(next) if matches!(next.node, Node::Keyword) && text(source, next) == ":as" => {
                                at.next();
                                at.next().filter(|a| matches!(a.node, Node::Symbol)).map(|a| normal(text(source, a)))
                            }
                            _ => None,
                        };
                        out.push(Binding { via, module: module.clone(), target: Target::Name(normal(text(source, name))), alias });
                    }
                }
                None => unresolved.push(format!("{} names without a module", via.word())),
            },
            Node::Keyword if text(source, item) == ":as" => match (pending.take(), rest.next()) {
                (Some(module), Some(alias)) if matches!(alias.node, Node::Symbol) => {
                    out.push(Binding { via, module, target: Target::Module, alias: Some(normal(text(source, alias))) })
                }
                _ => unresolved.push(format!("{} :as that is not read", via.word())),
            },
            _ => {
                flush(&mut pending, out);
                unresolved.push(format!("{} form with a part that is not read: {}", via.word(), text(source, item)));
            }
        }
    }
    flush(&mut pending, out);
    (bound, unresolved)
}
