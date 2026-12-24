//! The facts of one Hy file (its top-level forms classified in a closed way with the sha256 of their bytes; the names its `import` and `require` forms bind).

use std::collections::BTreeSet;

use doeff_indexer::hy_index::reader::{Form, Node, Reader};
use doeff_linter::project::entity_cohesion::ir::{Def, EffectDecl};
use doeff_linter::project::entity_cohesion::{self, EntityKind};
use serde::Serialize;
use sha2::{Digest, Sha256};

use super::bindings::{bindings_of, Binding, Via};
use super::forms::{DefDetail, DefKind, Defined, FormFact, Header, Ident, Spec};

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
pub(super) fn live(items: &[Form]) -> Vec<&Form> {
    items.iter().filter(|f| !matches!(f.node, Node::Discarded)).collect()
}

/// The head symbol of a `( … )` form and its live items.
pub(super) fn head<'a, 'f>(source: &'a str, form: &'f Form) -> Option<(&'a str, Vec<&'f Form>)> {
    let items = live(form.paren_items()?);
    let first = items.first()?;
    matches!(first.node, Node::Symbol).then(|| (text(source, first), items))
}

/// The head of an effect's definition (the only one whose form carries `answers`).
const EFFECT_HEAD: &str = "defeffect";
/// The head of a value's definition (the only one whose form says whether it is a closed union).
const VAL_HEAD: &str = "val";
/// The head of a union type `(| A B …)`.
const UNION_HEAD: &str = "|";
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

/// The facts of one Hy text for the declaration variable `variable`.
pub(super) fn file_facts(rel: &str, source: &str, variable: &str) -> FileFacts {
    let mut facts = FileFacts::default();
    let mut reader = Reader::new(source, 0, source.len());
    let forms = reader.read_all();
    if !reader.issues.is_empty() {
        facts.unresolved.push("the Hy reader cannot read the file".to_string());
        return facts;
    }
    let (defs, effects): (Vec<Def>, Vec<EffectDecl>) = match entity_cohesion::read(rel, source) {
        Ok(ir) => (ir.defs, ir.effects),
        Err(error) => {
            facts.unresolved.push(format!("the file cannot be measured: {}", error));
            return facts;
        }
    };
    let mut next_def = 0;
    for form in forms.iter().filter(|f| !matches!(f.node, Node::Discarded)) {
        count_binding(source, form, variable, &mut facts.decl_count);
        let digest = sha(text(source, form).as_bytes());
        let other = |facts: &mut FileFacts| facts.forms.push(FormFact::Other { digest: digest.clone() });
        let Some((head_name, items)) = head(source, form) else {
            other(&mut facts);
            continue;
        };
        match head_name {
            "import" | "require" => {
                let via = if head_name == "import" { Via::Import } else { Via::Require };
                let (bound, unread) = bindings_of(source, via, &items);
                facts.bindings.extend(bound);
                facts.unresolved.extend(unread);
                let header = Header { head: head_name.to_string(), digest };
                facts.forms.push(if via == Via::Import { FormFact::Import(header) } else { FormFact::Require(header) });
            }
            _ if MACRO_HEADS.contains(&head_name) => other(&mut facts),
            _ => match defs.get(next_def).filter(|def| def.text == text(source, form)) {
                None => other(&mut facts),
                Some(def) => {
                    next_def += 1;
                    let declared = BINDERS.contains(&head_name) && def.name == variable;
                    let defined = defined_of(def, head_name, digest, comment_block(source, form.span.start));
                    facts.forms.push(if declared {
                        FormFact::Decl(defined)
                    } else {
                        let detail = match head_name {
                            EFFECT_HEAD => {
                                let effect = effects.iter().find(|effect| effect.name == def.name);
                                DefDetail::Effect { answers: effect.map(|effect| effect.declared.clone()), inputs: effect.and_then(|effect| effect.inputs.clone()) }
                            }
                            VAL_HEAD => DefDetail::Val { closed_union: closed_union(source, &items) },
                            _ => DefDetail::Plain {},
                        };
                        FormFact::Def { defined, detail }
                    });
                }
            },
        }
    }
    facts
}

/// Whether the value of the `val` form with `items` (`(val Name (| A B …))`) is a union of plain names, each written once.
fn closed_union(source: &str, items: &[&Form]) -> bool {
    let [_, _, value] = items else { return false };
    let Some((UNION_HEAD, branches)) = head(source, value) else { return false };
    let names: Vec<&str> = branches.iter().skip(1).filter(|f| matches!(f.node, Node::Symbol)).map(|f| text(source, f)).collect();
    names.len() + 1 == branches.len() && !names.is_empty() && names.iter().collect::<BTreeSet<_>>().len() == names.len()
}

/// The definition `def` the head `head_name` defines, with the sha256 `digest` of its bytes and the comment block `above` right above it (if any).
fn defined_of(def: &Def, head_name: &str, digest: String, above: Option<String>) -> Defined {
    let joined = above.as_ref().map(|block| block.lines().map(|l| l.trim().trim_start_matches(';').trim()).collect::<Vec<_>>().join(" "));
    let spec = match (&def.doc, &joined, &above) {
        (Some(doc), Some(joined), Some(block)) if doc == joined => Spec::Comment { above: sha(block.as_bytes()) },
        (Some(_), ..) => Spec::Docstring,
        (None, ..) => Spec::Absent,
    };
    let kind = match def.content.kind() {
        EntityKind::Function | EntityKind::MainGuard => DefKind::Function,
        EntityKind::Type => DefKind::Type,
        EntityKind::Value => DefKind::Value,
        EntityKind::Module => DefKind::Module,
    };
    let mut reads: BTreeSet<String> = def.names.clone();
    reads.insert(format!("macro:{}", normal(head_name)));
    Defined { ident: Ident { kind, name: def.name.clone(), head: head_name.to_string() }, digest, reads: reads.into_iter().collect(), spec }
}

/// The facts of a path that is not Hy: nothing about it is resolved.
pub(super) fn not_hy(rel: &str) -> FileFacts {
    FileFacts { unresolved: vec![format!("{} is not a Hy file: its forms and imports are not read", rel)], ..FileFacts::default() }
}
