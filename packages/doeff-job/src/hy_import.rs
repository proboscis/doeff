//! The `import` and `require` forms of a Hy source, read by doeff-indexer's Rust Hy reader (`hy_import_forms`).
//!
//! It exists so the closure walk of a cold preparation (doeff-cluster's `code_plan.imported-names`) does not read every Hy source a second time with
//! `hy.read-many` just to learn the names it imports. The rules are those of that walk, one for one:
//! - a form is an Expression whose first item is the symbol `import` or `require`; the walk goes on into every sequence, so a form nested in `when`, a quote, a tag or a
//!   `#(…)` is found too (a form inside `#_` is not read, as in Hy);
//! - a keyword item is skipped together with the item after it (its value): `(import a :as b)` names `a` only, as the walk does — it steps over the keyword and the value;
//! - a symbol item names a module: its leading dots are the dot count, the rest is the raw name;
//! - an expression item `(. a b)` is a dotted module (`a.b` is read by Hy as `(. a b)`), `(. None b)` and `(.. None a b)` are relative ones whose dot count is the length of the
//!   head symbol; a `[…]` list right after a module names what to take from it (its symbols).
//!
//! Names are raw: nothing is mangled here (the caller applies `hy.mangle` to each `.`-separated part, so Hy's rule of mangling stays in one place).
//! A source the reader cannot read to its end gives `None`.

use doeff_indexer::hy_index::reader::{Delim, Form, Node, Reader, StrKind};

/// One module an `import` or `require` form names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportForm {
    /// The number of leading dots (a relative import); 0 for an absolute one.
    pub dots: usize,
    /// The raw module name without the leading dots (`.`-separated parts, not mangled).
    pub name: String,
    /// The raw names a `[…]` list after the module takes from it.
    pub names: Vec<String>,
}

/// The modules every `import` and `require` form of `text` names, in source order, or `None` when the source is not readable to its end.
pub fn import_forms(text: &str) -> Option<Vec<ImportForm>> {
    let mut reader = Reader::new(text, 0, text.len());
    let forms = reader.read_all();
    if !reader.issues.is_empty() {
        return None;
    }
    let mut found = Vec::new();
    for form in &forms {
        walk(text, form, &mut found);
    }
    Some(found)
}

/// The text of a form that is a symbol, or `None` for any other form.
fn symbol_text<'a>(src: &'a str, form: &Form) -> Option<&'a str> {
    match form.node {
        Node::Symbol => Some(&src[form.span.start..form.span.end]),
        _ => None,
    }
}

/// The items Hy would see: a `#_` form is dropped by Hy's reader.
fn visible(items: &[Form]) -> Vec<&Form> {
    items.iter().filter(|item| !matches!(item.node, Node::Discarded)).collect()
}

/// Whether Hy still reads the text as a symbol: one with a dot inside or in front (`a.b`, `.a`) becomes the expression `(. a b)`, while dots only (`.`, `..`) stay a symbol.
fn is_symbol_in_hy(text: &str) -> bool {
    !text.contains('.') || text.chars().all(|c| c == '.')
}

/// Finds the import and require forms in `form` and in every form below it, appending them to `found` in source order.
fn walk(src: &str, form: &Form, found: &mut Vec<ImportForm>) {
    match &form.node {
        Node::Seq { delim, items } => {
            let items = visible(items);
            if *delim == Delim::Paren {
                if let Some(head) = items.first().and_then(|first| symbol_text(src, first)) {
                    if head == "import" || head == "require" {
                        collect(src, &items[1..], found);
                    }
                }
            }
            for item in items {
                walk(src, item, found);
            }
        }
        Node::Prefixed { inner, .. } | Node::Tagged { inner } => {
            if let Some(inner) = inner {
                walk(src, inner, found);
            }
        }
        Node::Annotated { annotation, target } => {
            for part in [target, annotation].into_iter().flatten() {
                walk(src, part, found);
            }
        }
        // Hy reads the replacement fields of an f-string as forms (`f"{(import a)}"` holds an import form).
        Node::Str { kind: StrKind::Format | StrKind::FormatBracket, body } => {
            for (start, end) in Reader::format_fields(src, body.start, body.end) {
                if let Some(field) = Reader::new(src, start, end).read_form() {
                    walk(src, &field, found);
                }
            }
        }
        Node::Str { .. } | Node::Symbol | Node::Keyword | Node::Number | Node::Discarded => {}
    }
}

/// The items after `import` or `require`.
fn collect(src: &str, items: &[&Form], found: &mut Vec<ImportForm>) {
    let mut current: Option<usize> = None;
    let mut at = 0;
    while at < items.len() {
        let item = items[at];
        at += 1;
        match &item.node {
            // The walk steps over the keyword and the item after it (the value of `:as`).
            Node::Keyword => at += 1,
            Node::Symbol => {
                let text = &src[item.span.start..item.span.end];
                let name = text.trim_start_matches('.');
                found.push(ImportForm { dots: text.len() - name.len(), name: name.to_string(), names: Vec::new() });
                current = Some(found.len() - 1);
            }
            Node::Seq { delim: Delim::Paren, items: parts } => {
                let parts = visible(parts);
                let dotted_head = parts.first().and_then(|head| symbol_text(src, head)).filter(|head| head.trim_matches('.').is_empty());
                if let Some(head) = dotted_head {
                    let rest = &parts[1..];
                    let relative = rest.first().and_then(|first| symbol_text(src, first)) == Some("None");
                    let named = if relative { &rest[1..] } else { rest };
                    let name = named.iter().map(|part| &src[part.span.start..part.span.end]).collect::<Vec<_>>().join(".");
                    found.push(ImportForm { dots: if relative { head.len() } else { 0 }, name, names: Vec::new() });
                    current = Some(found.len() - 1);
                }
            }
            Node::Seq { delim: Delim::Bracket, items: taken } => {
                if let Some(owner) = current {
                    for part in visible(taken) {
                        if let Some(text) = symbol_text(src, part).filter(|text| is_symbol_in_hy(text)) {
                            found[owner].names.push(text.to_string());
                        }
                    }
                }
            }
            _ => {}
        }
    }
}

#[cfg(feature = "python")]
mod python {
    use super::import_forms;
    use pyo3::prelude::*;
    use pyo3::types::PyTuple;

    /// The modules the `import` and `require` forms of a Hy source name: a list of `(dots, raw name, (raw taken names, …))`, or `None` for a source that cannot be read to its end.
    /// Nothing is mangled — the caller applies `hy.mangle` to each `.`-separated part of a name.
    #[pyfunction]
    pub fn hy_import_forms<'py>(py: Python<'py>, text: &str) -> PyResult<Option<Vec<Bound<'py, PyTuple>>>> {
        let Some(forms) = import_forms(text) else { return Ok(None) };
        let mut rows = Vec::with_capacity(forms.len());
        for form in forms {
            let names = PyTuple::new(py, form.names)?;
            rows.push(PyTuple::new(py, [form.dots.into_pyobject(py)?.into_any(), form.name.into_pyobject(py)?.into_any(), names.into_any()])?);
        }
        Ok(Some(rows))
    }
}

#[cfg(feature = "python")]
pub use python::hy_import_forms;

#[cfg(test)]
mod tests {
    use super::*;

    fn form(dots: usize, name: &str, names: &[&str]) -> ImportForm {
        ImportForm { dots, name: name.to_string(), names: names.iter().map(|n| n.to_string()).collect() }
    }

    fn forms(text: &str) -> Vec<ImportForm> {
        import_forms(text).expect("readable")
    }

    #[test]
    fn a_dotted_name_with_a_taken_list() {
        assert_eq!(forms("(import doeff-hy.macros [defk deff])"), vec![form(0, "doeff-hy.macros", &["defk", "deff"])]);
    }

    #[test]
    fn a_name_in_a_string_or_a_comment_is_not_a_form() {
        assert_eq!(forms("(print \"(import os)\") ; (import sys)\n(import json)"), vec![form(0, "json", &[])]);
    }

    #[test]
    fn a_form_discarded_with_the_reader_is_not_read() {
        assert_eq!(forms("#_ (import os)\n(import json)"), vec![form(0, "json", &[])]);
    }

    #[test]
    fn a_require_inside_when_is_found() {
        assert_eq!(forms("(when x (require m.n [a b]))"), vec![form(0, "m.n", &["a", "b"])]);
    }

    #[test]
    fn a_relative_import_of_dots_only_is_kept() {
        assert_eq!(forms("(import . [a])"), vec![form(1, "", &["a"])]);
        assert_eq!(forms("(import .. [a])"), vec![form(2, "", &["a"])]);
    }

    #[test]
    fn a_relative_name_counts_its_leading_dots() {
        assert_eq!(forms("(import .foo)"), vec![form(1, "foo", &[])]);
        assert_eq!(forms("(import ..foo.bar [x y])"), vec![form(2, "foo.bar", &["x", "y"])]);
    }

    #[test]
    fn an_expression_item_is_a_dotted_or_relative_name() {
        assert_eq!(forms("(import (. a b) [x])"), vec![form(0, "a.b", &["x"])]);
        assert_eq!(forms("(import (. None b))"), vec![form(1, "b", &[])]);
        assert_eq!(forms("(import (.. None a b))"), vec![form(2, "a.b", &[])]);
    }

    #[test]
    fn a_keyword_is_skipped_with_the_value_after_it() {
        assert_eq!(forms("(import a.b :as c)"), vec![form(0, "a.b", &[])]);
        assert_eq!(forms("(import a :as c d)"), vec![form(0, "a", &[]), form(0, "d", &[])]);
        assert_eq!(forms("(require m :readers [r] [x])"), vec![form(0, "m", &["x"])]);
    }

    #[test]
    fn a_dotted_symbol_in_the_taken_list_is_not_a_taken_name() {
        assert_eq!(forms("(import m [a b.c])"), vec![form(0, "m", &["a"])]);
    }

    #[test]
    fn a_form_inside_a_quote_a_tuple_or_an_f_string_is_found() {
        assert_eq!(forms("'(import q)"), vec![form(0, "q", &[])]);
        assert_eq!(forms("#(1 (import t))"), vec![form(0, "t", &[])]);
        assert_eq!(forms("f\"{(import fz)}\""), vec![form(0, "fz", &[])]);
    }

    #[test]
    fn a_bracket_after_a_module_only_takes_when_a_module_came_first() {
        assert_eq!(forms("(import [a])"), Vec::<ImportForm>::new());
    }

    #[test]
    fn an_unreadable_source_is_none() {
        assert_eq!(import_forms("(import a"), None);
        assert_eq!(import_forms("(import a))"), None);
        assert_eq!(import_forms("(print \"x)"), None);
    }

    #[test]
    fn forms_come_in_source_order_and_nested_ones_after_their_parent() {
        assert_eq!(forms("(import a) (when x (import b)) (require c)"), vec![form(0, "a", &[]), form(0, "b", &[]), form(0, "c", &[])]);
    }
}
