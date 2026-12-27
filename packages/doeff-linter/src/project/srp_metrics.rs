//! DOEFF217: the cohesion of a type within the module that defines it (LCOM4 — Hitz & Montazeri 1995, after Chidamber & Kemerer 1994), and the fields of a type the
//! defining module never touches (the fact DOEFF216 and the Tier 2 review read). One reading of the module's functions serves both, so the reference analysis has
//! one source (docs/design/srp-design-gate/artifacts/v1/design.md of agora-controllers, S2).
//!
//! LCOM4 of a type T in its defining file:
//! - the functions of T are the functions of the module that defines T (Hy: the file's `defn`, `defk`, `deff`, `defp`, `defh`, `defhandler`; Rust: `fn` at the top
//!   level or in an `impl` block — of the file's top level, or of the same inline `mod` T is defined in, never of another `mod`) whose text names T (Rust: also
//!   the signature, and `Self` in an `impl T`);
//! - a function touches a field `f` of T when its text reads or writes it — Hy: a dotted symbol `x.f` or `(. x f)`, a keyword `:f`, `(getattr x "f")`; Rust: `.f`,
//!   or `f` as a member of a `T { … }` / `Self { … }` literal or pattern (kebab and snake spellings are one name);
//! - two functions of T are joined when they touch a common field of T or one calls the other by name;
//! - LCOM4(T) is the number of connected groups that touch at least one field of T (a function that touches no field and joins nothing says nothing about how the
//!   fields cluster, so it is not a group of its own). 0 = the file has no function of T; 1 = cohesive; 2 or more = the fields fall into unrelated groups.
//!
//! The grouping itself is entity_cohesion's `lcom4_groups` — the one LCOM4 the EntityCohesionIR's type granularity also reports.
//!
//! A change degrades T (DOEFF217) when LCOM4 after the change is above max(1, LCOM4 at the base) — a new type counts its base as 0. Enums are not judged: their
//! "fields" are cases of a sum, not facts of a record.

use std::collections::BTreeSet;

use doeff_indexer::hy_index::reader::{Form, Node, Reader};

use super::design_evidence::{shapes_of, tokenize_rust, RecordShape, ShapeKind, Token, TokenKind};
use super::entity_cohesion::callable::callable_fields;
use super::entity_cohesion::graph::{lcom4_groups, MethodRef};
use super::entity_cohesion::ir::{Method, TypeShape};
use super::rust_items::{rust_items, RustItems};

/// The heads of the Hy forms that define a function.
const HY_FUNCTION_HEADS: &[&str] = &["defn", "defn/a", "defk", "deff", "defp", "defh", "defhandler"];
/// The Hy calls whose string argument names an attribute.
const HY_ATTRIBUTE_CALLS: &[&str] = &["getattr", "setattr", "hasattr", "delattr"];

/// The cohesion of one type in the file that defines it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cohesion {
    pub type_name: String,
    /// The number of connected groups of the type's functions that touch a field of the type.
    pub lcom4: usize,
    /// The groups, each the sorted names of its functions (sorted by their first name — the order is part of the output, so it is fixed).
    pub groups: Vec<Vec<String>>,
    /// The fields no function of the file touches, in written order (empty when the file defines no function: a types-only module is not judged).
    pub unused_fields: Vec<String>,
}

/// A type whose cohesion the change made worse.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Lcom4Degraded {
    pub type_name: String,
    /// LCOM4 at the base (None = the base has no such type).
    pub before: Option<usize>,
    pub after: usize,
    pub groups: Vec<Vec<String>>,
}

/// One function of the file as the analysis reads it.
#[derive(Debug, Clone, Default)]
struct Function {
    name: String,
    /// The type names the function's text names (Rust: `Self` is spelled as the impl's type).
    types: BTreeSet<String>,
    /// The names it touches as a field (normalized: `-` read as `_`).
    members: BTreeSet<String>,
    /// The names it calls.
    calls: BTreeSet<String>,
    /// Rust: the type of the `impl` block the function is a method of (`impl T` / `impl Trait for T`); None for a free function and for Hy.
    impl_type: Option<String>,
}

/// A function with the innermost inline `mod` it is in (an index into `RustItems::mods`; None = the top level of the file, and always None for Hy).
type Placed = (Option<usize>, Function);

fn normal(name: &str) -> String {
    name.replace('-', "_")
}

/// The cohesion of every record and struct the file defines (Err if the source cannot be read).
pub fn cohesion_of(rel: &str, source: &str) -> Result<Vec<Cohesion>, String> {
    let shapes = shapes_of(rel, source)?;
    let (functions, scopes) = read_module(rel, source, &shapes)?;
    Ok(shapes.iter().zip(&scopes).filter(|(s, _)| s.kind != ShapeKind::Enum).map(|(shape, scope)| cohesion(shape, &in_scope(&functions, *scope))).collect())
}

/// The functions of the file and the module scope of each shape (the innermost inline `mod` the type is defined in; None = the top level). A type is measured with
/// the functions of its own scope only.
fn read_module(rel: &str, source: &str, shapes: &[RecordShape]) -> Result<(Vec<Placed>, Vec<Option<usize>>), String> {
    if rel.ends_with(".rs") {
        let items = rust_items(source)?;
        let scopes = shapes.iter().map(|s| items.module_at(s.start)).collect();
        Ok((rust_functions(source, &items), scopes))
    } else {
        Ok((hy_functions(source)?.into_iter().map(|f| (None, f)).collect(), vec![None; shapes.len()]))
    }
}

/// Selects the functions that sit in one module scope.
fn in_scope(functions: &[Placed], scope: Option<usize>) -> Vec<&Function> {
    functions.iter().filter(|(module, _)| *module == scope).map(|(_, f)| f).collect()
}

/// Whether LCOM4 `after` the change is worse than `before` (None = the base has no such type): above max(1, before).
pub fn degrades(before: Option<usize>, after: usize) -> bool {
    after > before.unwrap_or(0).max(1)
}

/// The types of `after` whose LCOM4 is above max(1, their LCOM4 in `before`).
pub fn degraded(before: &[Cohesion], after: &[Cohesion]) -> Vec<Lcom4Degraded> {
    after
        .iter()
        .filter_map(|now| {
            let was = before.iter().find(|b| b.type_name == now.type_name).map(|b| b.lcom4);
            degrades(was, now.lcom4).then(|| Lcom4Degraded { type_name: now.type_name.clone(), before: was, after: now.lcom4, groups: now.groups.clone() })
        })
        .collect()
}

fn cohesion(shape: &RecordShape, functions: &[&Function]) -> Cohesion {
    let fields: Vec<(String, String)> = shape.fields.iter().map(|f| (f.name.clone(), normal(&f.name))).collect();
    let field_names: BTreeSet<&str> = fields.iter().map(|(_, n)| n.as_str()).collect();
    let unused_fields = if functions.is_empty() {
        Vec::new()
    } else {
        fields.iter().filter(|(_, n)| !functions.iter().any(|f| f.members.contains(n))).map(|(name, _)| name.clone()).collect()
    };
    let groups = lcom4_groups(&methods_of(shape, &field_names, functions));
    Cohesion { type_name: shape.name.clone(), lcom4: groups.len(), groups, unused_fields }
}

/// The functions of a type as LCOM4 reads them: those that name it, with the fields of it they touch and the names they call. A method of another type's
/// `impl` block (`impl Other { fn new() -> Self { … T { … } … } }`) is that type's, not T's, even when its text builds a T.
fn methods_of<'a>(shape: &RecordShape, field_names: &BTreeSet<&'a str>, functions: &[&'a Function]) -> Vec<MethodRef<'a>> {
    functions
        .iter()
        .copied()
        .filter(|f| f.types.contains(&shape.name) && f.impl_type.as_ref().is_none_or(|own| *own == shape.name))
        .map(|f| MethodRef {
            name: &f.name,
            fields: f.members.iter().map(String::as_str).filter(|m| field_names.contains(m)).collect(),
            calls: &f.calls,
        })
        .collect()
}

/// The records and structs of a .hy or .rs file with the functions of each, as the EntityCohesionIR's type granularity reads them (one reading with DOEFF217).
pub(crate) fn type_shapes(rel: &str, source: &str) -> Result<Vec<TypeShape>, String> {
    let shapes = shapes_of(rel, source)?;
    let (functions, scopes) = read_module(rel, source, &shapes)?;
    let lines = |at: usize| source[..at.min(source.len())].matches('\n').count() + 1;
    let callable = if rel.ends_with(".rs") { callable_fields(source)? } else { Default::default() };
    Ok(shapes
        .iter()
        .zip(&scopes)
        .filter(|(s, _)| s.kind != ShapeKind::Enum)
        .map(|(shape, scope)| {
            let own = in_scope(&functions, *scope);
            let fields: Vec<String> = shape.fields.iter().map(|f| normal(&f.name)).collect();
            let field_names: BTreeSet<&str> = fields.iter().map(String::as_str).collect();
            let methods = methods_of(shape, &field_names, &own)
                .into_iter()
                .map(|m| Method { name: m.name.to_string(), fields: m.fields.iter().map(|f| f.to_string()).collect(), calls: m.calls.clone() })
                .collect();
            let callable = callable.get(&shape.name).into_iter().flatten().map(|f| normal(f)).collect();
            TypeShape { name: shape.name.clone(), line: lines(shape.start), fields: fields.clone(), methods, callable }
        })
        .collect())
}

// ---- Hy ----

fn hy_functions(source: &str) -> Result<Vec<Function>, String> {
    let mut reader = Reader::new(source, 0, source.len());
    let forms = reader.read_all();
    if let Some(issue) = reader.issues.first() {
        return Err(format!("{} places the Hy reader cannot read (first = {:?})", reader.issues.len(), issue));
    }
    let text = |f: &Form| source.get(f.span.start..f.span.end).unwrap_or("");
    let mut out = Vec::new();
    for form in &forms {
        let Some(items) = form.paren_items() else { continue };
        let live: Vec<&Form> = items.iter().filter(|f| !matches!(f.node, Node::Discarded)).collect();
        let Some(head) = live.first() else { continue };
        if !matches!(head.node, Node::Symbol) || !HY_FUNCTION_HEADS.contains(&text(head)) {
            continue;
        }
        // The name follows the decorators `[…]`, and may carry its return type (`#^ T name`).
        let Some(at) = live.iter().skip(1).position(|f| !matches!(f.node, Node::Seq { .. })).map(|p| p + 1) else { continue };
        let name = match &live[at].node {
            Node::Symbol => live[at],
            Node::Annotated { target: Some(target), .. } if matches!(target.node, Node::Symbol) => target,
            _ => continue,
        };
        let mut function = Function { name: normal(text(name)), ..Function::default() };
        if let Node::Annotated { annotation: Some(annotation), .. } = &live[at].node {
            hy_walk(source, annotation, &mut function);
        }
        for item in &live[at + 1..] {
            hy_walk(source, item, &mut function);
        }
        out.push(function);
    }
    Ok(out)
}

fn hy_walk(source: &str, form: &Form, function: &mut Function) {
    let text = |f: &Form| source.get(f.span.start..f.span.end).unwrap_or("");
    match &form.node {
        Node::Symbol => {
            let symbol = text(form);
            let parts: Vec<&str> = symbol.split('.').collect();
            if let Some(last) = parts.last() {
                function.types.insert(last.to_string());
            }
            if parts.len() > 1 {
                function.members.extend(parts[1..].iter().filter(|p| !p.is_empty()).map(|p| normal(p)));
            }
        }
        Node::Keyword => {
            function.members.insert(normal(text(form).trim_start_matches(':')));
        }
        Node::Seq { items, .. } => {
            let live: Vec<&Form> = items.iter().filter(|f| !matches!(f.node, Node::Discarded)).collect();
            if let Some(head) = live.first().filter(|h| matches!(h.node, Node::Symbol)) {
                let head = text(head);
                if head == "." {
                    function.members.extend(live.iter().skip(2).filter(|f| matches!(f.node, Node::Symbol)).map(|f| normal(text(f))));
                } else if HY_ATTRIBUTE_CALLS.contains(&head) {
                    if let Some(Node::Str { body, .. }) = live.get(2).map(|f| &f.node) {
                        function.members.insert(normal(source.get(body.start..body.end).unwrap_or("")));
                    }
                } else if form.paren_items().is_some() {
                    function.calls.insert(normal(head));
                }
            }
            for item in live {
                hy_walk(source, item, function);
            }
        }
        Node::Prefixed { inner, .. } | Node::Tagged { inner } => {
            if let Some(inner) = inner {
                hy_walk(source, inner, function);
            }
        }
        Node::Annotated { annotation, target } => {
            for part in [annotation, target].into_iter().flatten() {
                hy_walk(source, part, function);
            }
        }
        Node::Str { .. } | Node::Number | Node::Discarded => {}
    }
}

// ---- Rust ----

/// The functions of a Rust file: the item boundaries come from `items`, the references from the tokens of the source.
fn rust_functions(source: &str, items: &RustItems) -> Vec<Placed> {
    let tokens = tokenize_rust(source);
    // The index of the first token that starts at or after the byte `at`.
    let token_at = |at: usize| tokens.partition_point(|t| t.start < at);
    items
        .fns
        .iter()
        .map(|f| {
            let mut function = Function { name: f.name.clone(), impl_type: f.impl_type.clone(), ..Function::default() };
            // The `}` closing the body is the last token of the body: the reading stops before it.
            rust_read(&tokens, source, token_at(f.signature.start), token_at(f.body.start), token_at(f.body.end.saturating_sub(1)), f.impl_type.as_deref(), &mut function);
            (f.module, function)
        })
        .collect()
}

fn rust_read(tokens: &[Token], source: &str, from: usize, body: usize, to: usize, own_type: Option<&str>, function: &mut Function) {
    let kind = |i: usize| tokens.get(i).map(|t| &t.kind);
    let punct = |i: usize, c: char| matches!(kind(i), Some(TokenKind::Punct(p)) if *p == c);
    let spelled = |i: usize| tokens.get(i).map(|t| source.get(t.start..t.end).unwrap_or("")).unwrap_or("");
    if let Some(own) = own_type {
        function.types.insert(own.to_string());
    }
    let mut i = from;
    while i < to {
        match kind(i) {
            Some(TokenKind::Ident(name)) => {
                let name = if name == "Self" { own_type.unwrap_or("Self") } else { name.as_str() };
                function.types.insert(name.to_string());
                let after_dot = punct(i.wrapping_sub(1), '.') && !punct(i.wrapping_sub(2), '.');
                if after_dot {
                    function.members.insert(name.to_string());
                }
                if punct(i + 1, '(') {
                    function.calls.insert(name.to_string());
                }
                // A literal or pattern `T { a, b: x, .. }` in the body (a return type before the body`s `{` is not one): its members at depth 1.
                if i > body && name.chars().next().is_some_and(char::is_uppercase) && punct(i + 1, '{') {
                    let mut depth = 0i32;
                    let mut j = i + 1;
                    while j < to {
                        match kind(j) {
                            Some(TokenKind::Punct('{' | '(' | '[')) => depth += 1,
                            Some(TokenKind::Punct('}' | ')' | ']')) => {
                                depth -= 1;
                                if depth == 0 {
                                    break;
                                }
                            }
                            Some(TokenKind::Ident(member))
                                if depth == 1
                                    && (punct(j - 1, '{') || punct(j - 1, ','))
                                    && ((punct(j + 1, ':') && !punct(j + 2, ':')) || punct(j + 1, ',') || punct(j + 1, '}')) =>
                            {
                                function.members.insert(member.clone());
                            }
                            _ => {}
                        }
                        j += 1;
                    }
                }
            }
            // A positional field: `.0`.
            Some(TokenKind::Literal) if punct(i.wrapping_sub(1), '.') && !punct(i.wrapping_sub(2), '.') => {
                if let Some(index) = spelled(i).split('.').next().filter(|s| s.chars().all(|c| c.is_ascii_digit())) {
                    function.members.insert(index.to_string());
                }
            }
            _ => {}
        }
        i += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HY_COHESIVE: &str = r#"
(defrecord LendingState
  (#^ str holder)
  (#^ int count))

(defn lending-move [#^ LendingState state]
  (LendingState :holder state.holder :count (+ state.count 1)))

(defn lending-holder [#^ LendingState state]
  (. state holder))
"#;

    const HY_SPLIT: &str = r#"
(defrecord LendingState
  (#^ str holder)
  (#^ int count)
  (#^ bool paused-credentials))

(defn lending-move [#^ LendingState state]
  (LendingState :holder state.holder :count (+ state.count 1) :paused-credentials False))

(defn lending-holder [#^ LendingState state]
  (. state holder))

(defn pause-note [#^ LendingState state]
  (getattr state "paused-credentials"))
"#;

    const HY_SPLIT_ALONE: &str = r#"
(defrecord LendingState
  (#^ str holder)
  (#^ int count)
  (#^ bool paused-credentials))

(defn lending-move [#^ LendingState state]
  (LendingState :holder state.holder :count (+ state.count 1)))

(defn pause-note [#^ LendingState state]
  state.paused-credentials)
"#;

    const RS_COHESIVE: &str = r#"
pub struct Lending { holder: String, count: u32 }

impl Lending {
    fn bump(&mut self) { self.count += 1; }
    fn holder(&self) -> &str { if self.count > 0 { &self.holder } else { "" } }
}

fn fresh() -> Lending { Lending { holder: String::new(), count: 0 } }
"#;

    const RS_SPLIT: &str = r#"
pub struct Lending { holder: String, count: u32, paused: bool }

impl Lending {
    fn bump(&mut self) { self.count += 1; }
    fn holder(&self) -> &str { if self.count > 0 { &self.holder } else { "" } }
    fn pause(&mut self) { self.paused = true; }
}

#[cfg(test)]
mod tests {
    fn uses(l: &super::Lending) -> bool { l.paused && l.count > 0 }
}
"#;

    fn one(rel: &str, source: &str) -> Cohesion {
        cohesion_of(rel, source).unwrap().into_iter().next().unwrap()
    }

    #[test]
    fn hy_lcom4_goes_from_1_to_2_when_a_field_only_a_new_function_touches_is_added() {
        let before = cohesion_of("a.hy", HY_COHESIVE).unwrap();
        assert_eq!(before[0].lcom4, 1, "{:?}", before);
        let after = cohesion_of("a.hy", HY_SPLIT_ALONE).unwrap();
        assert_eq!(after[0].lcom4, 2, "{:?}", after);
        let hits = degraded(&before, &after);
        assert_eq!(hits.len(), 1);
        assert_eq!((hits[0].before, hits[0].after), (Some(1), 2));
        assert_eq!(hits[0].groups, vec![vec!["lending_move".to_string()], vec!["pause_note".to_string()]]);
    }

    #[test]
    fn hy_a_shared_field_keeps_lcom4_at_1_and_getattr_and_keywords_are_references() {
        let after = one("a.hy", HY_SPLIT);
        assert_eq!(after.lcom4, 1, "{:?}", after);
        assert!(after.unused_fields.is_empty(), "{:?}", after);
        assert!(degraded(&cohesion_of("a.hy", HY_COHESIVE).unwrap(), &[after]).is_empty());
    }

    #[test]
    fn rust_lcom4_goes_from_1_to_2_and_a_test_module_does_not_join_the_groups() {
        let before = cohesion_of("a.rs", RS_COHESIVE).unwrap();
        assert_eq!(before[0].lcom4, 1, "{:?}", before);
        let after = cohesion_of("a.rs", RS_SPLIT).unwrap();
        assert_eq!(after[0].lcom4, 2, "{:?}", after);
        let hits = degraded(&before, &after);
        assert_eq!((hits[0].before, hits[0].after), (Some(1), 2));
        assert_eq!(hits[0].groups[1], vec!["pause".to_string()]);
    }

    #[test]
    fn rust_a_cohesive_change_passes_and_a_literal_names_its_members() {
        let grown = RS_COHESIVE.replace("count: u32 }", "count: u32, since: u64 }").replace("count: 0 }", "count: 0, since: 0 }")
            .replace("self.count += 1;", "self.count += 1; self.since += 1;");
        let after = cohesion_of("a.rs", &grown).unwrap();
        assert_eq!(after[0].lcom4, 1, "{:?}", after);
        assert!(after[0].unused_fields.is_empty(), "{:?}", after);
        assert!(degraded(&cohesion_of("a.rs", RS_COHESIVE).unwrap(), &after).is_empty());
    }

    #[test]
    fn a_field_read_only_after_the_dots_of_a_range_or_as_an_argument_of_a_number_is_used() {
        let ranged = one("a.rs", "struct Read { pages: usize, ships: u8 }\nfn f(read: Read) { for _ in 0..read.pages { step(); } }\n");
        assert_eq!(ranged.unused_fields, vec!["ships".to_string()]);
        let argument = one("a.rs", "struct Read { pages: usize, ships: u8 }\nfn f(read: Read) -> usize { 1.max(read.pages) }\n");
        assert_eq!(argument.unused_fields, vec!["ships".to_string()]);
    }

    #[test]
    fn a_field_no_function_touches_is_unused_and_a_types_only_module_is_not_judged() {
        let unused = one("a.rs", "struct S { a: u8, b: u8 }\nfn f(s: S) -> u8 { s.a }\n");
        assert_eq!(unused.unused_fields, vec!["b".to_string()]);
        let types_only = one("a.hy", "(defrecord S (#^ int a))\n");
        assert_eq!((types_only.lcom4, types_only.unused_fields.len()), (0, 0));
    }

    const RS_OTHER_IMPL_BUILDS: &str = r#"
struct FakeTurns { outlooks: Vec<u8>, paces: Vec<u8>, asked_outlooks: Vec<u8> }

impl FakeTurns {
    fn outlook(&self) -> usize { self.outlooks.len() + self.asked_outlooks.len() }
}

fn pace(t: &FakeTurns) -> usize { t.paces.len() }

struct LiveFakes { turns: FakeTurns }

impl LiveFakes {
    fn new() -> Self { LiveFakes { turns: FakeTurns { outlooks: vec![], paces: vec![], asked_outlooks: vec![] } } }
}
"#;

    #[test]
    fn rust_a_method_of_another_types_impl_is_not_a_method_of_the_type_it_builds() {
        let shapes = type_shapes("a.rs", RS_OTHER_IMPL_BUILDS).unwrap();
        let fake = shapes.iter().find(|s| s.name == "FakeTurns").unwrap();
        let names: Vec<&str> = fake.methods.iter().map(|m| m.name.as_str()).collect();
        assert_eq!(names, vec!["outlook", "pace"], "{:?}", fake);
        let live = shapes.iter().find(|s| s.name == "LiveFakes").unwrap();
        assert_eq!(live.methods.iter().map(|m| m.name.as_str()).collect::<Vec<_>>(), vec!["new"], "{:?}", live);
        let cohesion = cohesion_of("a.rs", RS_OTHER_IMPL_BUILDS).unwrap();
        let fake = cohesion.iter().find(|c| c.type_name == "FakeTurns").unwrap();
        assert_eq!(fake.groups, vec![vec!["outlook".to_string()], vec!["pace".to_string()]], "{:?}", fake);
    }

    #[test]
    fn rust_a_trait_impl_for_the_type_is_its_method() {
        let source = "struct S { a: u8, b: u8 }\nimpl Clone for S { fn clone(&self) -> Self { S { a: self.a, b: self.b } } }\n";
        let shapes = type_shapes("a.rs", source).unwrap();
        assert_eq!(shapes[0].methods.iter().map(|m| m.name.as_str()).collect::<Vec<_>>(), vec!["clone"]);
    }

    /// The shape of `Entry` / `index` of a real change: the return type holds an array `[T; N]` (its `;` is not the end of the declaration), and the type name
    /// appears in the argument type only, not in the body.
    const RS_ARRAY_RETURN: &str = r#"
struct State;
struct Entry<'a> { name: &'a str, state: State }

fn index<'a>(entries: &'a [Entry<'a>]) -> io::Result<[&'a State; 8]> {
    let e = &entries[0];
    let _ = (e.name, &e.state);
    todo!()
}
"#;

    #[test]
    fn rust_a_function_returning_an_array_type_is_read_and_a_type_named_in_its_arguments_only_is_paired_with_it() {
        let cohesion = cohesion_of("a.rs", RS_ARRAY_RETURN).unwrap();
        let entry = cohesion.iter().find(|c| c.type_name == "Entry").unwrap();
        assert_eq!(entry.unused_fields, Vec::<String>::new(), "{:?}", entry);
        assert_eq!((entry.lcom4, entry.groups.clone()), (1, vec![vec!["index".to_string()]]), "{:?}", entry);
    }

    /// The shape of `TestDb` of a real change: a struct and its impls inside an inline `#[cfg(test)] mod tests`, next to a type of the file's top level.
    const RS_INLINE_MOD_TYPE: &str = r#"
pub struct Real { a: u8 }

fn real(r: &Real) -> u8 { r.a }

#[cfg(test)]
mod tests {
    pub struct TestDb { db: u8, _dir: u8 }

    impl TestDb {
        fn open() -> Self { Self { db: 1, _dir: 2 } }
        fn seen(&self) -> u8 { self.db }
    }

    impl Handle for TestDb {
        fn with_db(&self) -> u8 { self.db }
    }
}
"#;

    #[test]
    fn rust_a_type_in_an_inline_mod_is_measured_with_the_functions_of_that_mod() {
        let cohesion = cohesion_of("a.rs", RS_INLINE_MOD_TYPE).unwrap();
        let db = cohesion.iter().find(|c| c.type_name == "TestDb").unwrap();
        assert_eq!(db.unused_fields, Vec::<String>::new(), "{:?}", db);
        assert_eq!(db.lcom4, 1, "{:?}", db);
        assert_eq!(db.groups, vec![vec!["open".to_string(), "seen".to_string(), "with_db".to_string()]], "{:?}", db);
        // The type of the top level is still measured with the functions of the top level only.
        let real = cohesion.iter().find(|c| c.type_name == "Real").unwrap();
        assert_eq!((real.lcom4, real.unused_fields.len()), (1, 0), "{:?}", real);
        let shapes = type_shapes("a.rs", RS_INLINE_MOD_TYPE).unwrap();
        let db = shapes.iter().find(|s| s.name == "TestDb").unwrap();
        assert_eq!(db.methods.iter().map(|m| m.name.as_str()).collect::<Vec<_>>(), vec!["open", "seen", "with_db"], "{:?}", db);
    }

    #[test]
    fn rust_two_types_of_one_name_in_different_mods_are_not_mixed() {
        let source = "struct S { a: u8 }\nfn top(s: &S) -> u8 { s.a }\nmod m {\n    struct S { b: u8 }\n    fn inner(s: &S) -> u8 { s.b }\n}\n";
        let cohesion = cohesion_of("a.rs", source).unwrap();
        assert_eq!(cohesion.len(), 2, "{:?}", cohesion);
        for c in &cohesion {
            assert_eq!((c.lcom4, c.unused_fields.len(), c.groups.len()), (1, 0, 1), "{:?}", c);
        }
        assert_eq!(cohesion[0].groups, vec![vec!["top".to_string()]]);
        assert_eq!(cohesion[1].groups, vec![vec!["inner".to_string()]]);
    }

    #[test]
    fn a_new_type_with_two_groups_is_degraded_from_nothing() {
        let after = cohesion_of("a.rs", RS_SPLIT).unwrap();
        let hits = degraded(&[], &after);
        assert_eq!((hits[0].before, hits[0].after), (None, 2));
    }
}
