//! The facts of one Hy file: every top-level form classified in a closed way with the sha256 of its bytes, and the names its `import` and `require` forms bind.

use std::collections::BTreeSet;

use doeff_indexer::hy_index::reader::{Delim, Form, Node, Reader};
use doeff_linter::project::entity_cohesion::ir::Def;
use doeff_linter::project::entity_cohesion::{self, EntityKind};
use serde::Serialize;
use sha2::{Digest, Sha256};

/// One top-level form, classified (`class` = def | import | require | decl | other).
#[derive(Serialize)]
pub(super) struct FormFact {
    pub(super) class: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    kind: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) name: Option<String>,
    /// The head of a definition (`defrecord`, `val`, …).
    #[serde(skip_serializing_if = "Option::is_none")]
    head: Option<String>,
    /// sha256 of the form's bytes.
    digest: String,
    /// What a definition reads: the names it mentions, and `macro:<head>`.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    reads: Vec<String>,
    /// Where a definition's spec is written: `docstring`, `comment` (the block right above it), or `none`.
    #[serde(skip_serializing_if = "Option::is_none")]
    spec: Option<&'static str>,
    /// sha256 of the comment block right above a definition whose spec is that comment.
    #[serde(skip_serializing_if = "Option::is_none")]
    above: Option<String>,
}

/// One name an `import` or `require` form binds: `name` None = the module itself (`(import a.b)` or `:as`), `*` = all of it.
#[derive(Serialize, Clone, PartialEq, Eq)]
pub(super) struct Binding {
    pub(super) via: &'static str,
    pub(super) module: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) name: Option<String>,
    #[serde(rename = "as", skip_serializing_if = "Option::is_none")]
    alias: Option<String>,
}

/// One side (base or after) of a Hy file.
#[derive(Serialize, Default)]
pub(super) struct FileFacts {
    pub(super) forms: Vec<FormFact>,
    pub(super) bindings: Vec<Binding>,
    /// How many bindings of the module's declaration variable the file has, at any depth.
    decl_count: usize,
    unresolved: Vec<String>,
}

/// The sha256 of `bytes` in lower-case hex.
fn sha(bytes: &[u8]) -> String {
    Sha256::digest(bytes).iter().map(|b| format!("{:02x}", b)).collect()
}

/// A Hy name with `-` read as `_`.
pub(super) fn normal(name: &str) -> String {
    name.replace('-', "_")
}

/// The bytes of `form` in `source` (empty when the span is not inside it).
pub(super) fn text<'a>(source: &'a str, form: &Form) -> &'a str {
    source.get(form.span.start..form.span.end).unwrap_or("")
}

/// The items that are not discarded (`#_`).
fn live(items: &[Form]) -> Vec<&Form> {
    items.iter().filter(|f| !matches!(f.node, Node::Discarded)).collect()
}

/// The head symbol of a `( … )` form and its live items.
pub(super) fn head<'a, 'f>(source: &'a str, form: &'f Form) -> Option<(&'a str, Vec<&'f Form>)> {
    let items = live(form.paren_items()?);
    let first = items.first()?;
    matches!(first.node, Node::Symbol).then(|| (text(source, first), items))
}

/// The heads of the forms that bind a value at the top (the declaration of a module is one of them).
const BINDERS: &[&str] = &["setv", "val", "var", "setx"];
/// The heads that define a macro or a reader: not types or values, so they are `other`.
const MACRO_HEADS: &[&str] = &["defmacro", "defmacro!", "defreader", "deftag", "defmacro/g!"];

/// The comment block right above byte `start` (the lines that start with `;`, no blank line between) as written, None when there is none.
fn comment_block(source: &str, start: usize) -> Option<String> {
    let before = &source[..start];
    let line_start = before.rfind('\n').map(|i| i + 1).unwrap_or(0);
    let mut block: Vec<&str> = before[..line_start].lines().rev().take_while(|l| l.trim().starts_with(';')).collect();
    block.reverse();
    (!block.is_empty()).then(|| block.join("\n"))
}

/// Counts the bindings of `variable` at any depth of `form` (`(setv a 1 b 2)` binds each target).
fn count_binding(source: &str, form: &Form, variable: &str, out: &mut usize) {
    if let Some((name, items)) = head(source, form) {
        if BINDERS.contains(&name) {
            *out += items.iter().skip(1).step_by(2).filter(|f| matches!(f.node, Node::Symbol) && normal(text(source, f)) == variable).count();
        }
    }
    match &form.node {
        Node::Seq { items, .. } => items.iter().for_each(|item| count_binding(source, item, variable, out)),
        Node::Prefixed { inner: Some(inner), .. } | Node::Tagged { inner: Some(inner) } => count_binding(source, inner, variable, out),
        Node::Annotated { annotation, target } => [annotation, target].into_iter().flatten().for_each(|part| count_binding(source, part, variable, out)),
        _ => {}
    }
}

/// The bindings of an `import` or `require` form whose live items are `items` (the head first): `(import a.b [X :as Y] c.d)`.
fn bindings_of(source: &str, via: &'static str, items: &[&Form], out: &mut Vec<Binding>, unresolved: &mut Vec<String>) {
    let mut pending: Option<String> = None;
    let mut rest = items.iter().skip(1).peekable();
    let flush = |pending: &mut Option<String>, out: &mut Vec<Binding>| {
        if let Some(module) = pending.take() {
            out.push(Binding { via, module, name: None, alias: None });
        }
    };
    while let Some(item) = rest.next() {
        match &item.node {
            Node::Symbol if text(source, item) == "*" => match pending.take() {
                Some(module) => out.push(Binding { via, module, name: Some("*".to_string()), alias: None }),
                None => unresolved.push(format!("{} `*` without a module", via)),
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
                            unresolved.push(format!("{} of {}: a name that is not a symbol", via, module));
                            continue;
                        }
                        let alias = match at.peek() {
                            Some(next) if matches!(next.node, Node::Keyword) && text(source, next) == ":as" => {
                                at.next();
                                at.next().filter(|a| matches!(a.node, Node::Symbol)).map(|a| normal(text(source, a)))
                            }
                            _ => None,
                        };
                        out.push(Binding { via, module: module.clone(), name: Some(normal(text(source, name))), alias });
                    }
                }
                None => unresolved.push(format!("{} names without a module", via)),
            },
            Node::Keyword if text(source, item) == ":as" => match (pending.take(), rest.next()) {
                (Some(module), Some(alias)) if matches!(alias.node, Node::Symbol) => {
                    out.push(Binding { via, module, name: None, alias: Some(normal(text(source, alias))) })
                }
                _ => unresolved.push(format!("{} :as that is not read", via)),
            },
            _ => {
                flush(&mut pending, out);
                unresolved.push(format!("{} form with a part that is not read: {}", via, text(source, item)));
            }
        }
    }
    flush(&mut pending, out);
}

/// The facts of one Hy text for the declaration variable `variable`.
pub(super) fn file_facts(rel: &str, source: &str, variable: &str) -> FileFacts {
    let mut facts = FileFacts::default();
    let mut reader = Reader::new(source, 0, source.len());
    let forms = reader.read_all();
    if !reader.issues.is_empty() {
        facts.unresolved.push("the Hy reader cannot read the file".to_string());
        return facts;
    }
    let defs: Vec<Def> = match entity_cohesion::read(rel, source) {
        Ok(ir) => ir.defs,
        Err(error) => {
            facts.unresolved.push(format!("the file cannot be measured: {}", error));
            return facts;
        }
    };
    let mut next_def = 0;
    for form in forms.iter().filter(|f| !matches!(f.node, Node::Discarded)) {
        count_binding(source, form, variable, &mut facts.decl_count);
        let digest = sha(text(source, form).as_bytes());
        let other = |facts: &mut FileFacts| {
            facts.forms.push(FormFact { class: "other", kind: None, name: None, head: None, digest: digest.clone(), reads: Vec::new(), spec: None, above: None })
        };
        let Some((head_name, items)) = head(source, form) else {
            other(&mut facts);
            continue;
        };
        match head_name {
            "import" | "require" => {
                let via = if head_name == "import" { "import" } else { "require" };
                bindings_of(source, via, &items, &mut facts.bindings, &mut facts.unresolved);
                facts.forms.push(FormFact { class: via, kind: None, name: None, head: Some(head_name.to_string()), digest, reads: Vec::new(), spec: None, above: None });
            }
            _ if MACRO_HEADS.contains(&head_name) => other(&mut facts),
            _ => match defs.get(next_def).filter(|def| def.text == text(source, form)) {
                None => other(&mut facts),
                Some(def) => {
                    next_def += 1;
                    let declared = BINDERS.contains(&head_name) && def.name == variable;
                    let above = comment_block(source, form.span.start);
                    let joined = above.as_ref().map(|block| block.lines().map(|l| l.trim().trim_start_matches(';').trim()).collect::<Vec<_>>().join(" "));
                    let spec = match (&def.doc, &joined) {
                        (Some(doc), Some(joined)) if doc == joined => "comment",
                        (Some(_), _) => "docstring",
                        (None, _) => "none",
                    };
                    let mut reads: BTreeSet<String> = def.names.clone();
                    reads.insert(format!("macro:{}", normal(head_name)));
                    facts.forms.push(FormFact {
                        class: if declared { "decl" } else { "def" },
                        kind: Some(match def.kind {
                            EntityKind::Function => "function",
                            EntityKind::Type => "type",
                            EntityKind::Value => "value",
                            EntityKind::Module => "module",
                        }),
                        name: Some(def.name.clone()),
                        head: Some(head_name.to_string()),
                        digest,
                        reads: reads.into_iter().collect(),
                        spec: Some(spec),
                        above: (spec == "comment").then(|| above.as_deref().map(|block| sha(block.as_bytes()))).flatten(),
                    });
                }
            },
        }
    }
    facts
}

/// The facts of a path that is not Hy: nothing about it is resolved.
pub(super) fn not_hy(rel: &str) -> FileFacts {
    FileFacts { unresolved: vec![format!("{} is not a Hy file: its forms and imports are not read", rel)], ..FileFacts::default() }
}
