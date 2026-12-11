//! The meso measures of entity_cohesion over small crates: a type cut over a parent and a child (`use super::*;` and many `pub(super)` methods), the same
//! code reorganised into a deep module with children, and trait impls in other files.

use doeff_linter::project::entity_cohesion::{self, measure_meso, MesoCohesion, ModuleBoundaryDepth, ModuleIr, Visibility};

fn crate_of(files: &[(&str, &str)]) -> Vec<ModuleIr> {
    files.iter().map(|(rel, source)| entity_cohesion::read(rel, source).expect("a Rust source")).collect()
}

fn boundary<'a>(meso: &'a MesoCohesion, path: &str) -> &'a ModuleBoundaryDepth {
    meso.boundaries.iter().find(|b| b.path == path).expect("a boundary of the module")
}

const SHALLOW_XML: &str = r#"//! Reads the elements of an XML text.
mod scan;

pub struct Doc<'a> {
    text: &'a str,
    at: usize,
}

impl<'a> Doc<'a> {
    pub fn new(text: &'a str) -> Doc<'a> {
        Doc { text, at: 0 }
    }

    pub fn elements(&mut self) -> Vec<String> {
        let mut out = Vec::new();
        while let Some(name) = self.next_element() {
            out.push(name);
        }
        out
    }
}
"#;

const SHALLOW_SCAN: &str = r#"//! The scanning half of Doc.
use super::*;

impl<'a> Doc<'a> {
    pub(super) fn next_element(&mut self) -> Option<String> {
        self.skip_until('<');
        self.bump()?;
        Some(self.read_name())
    }

    pub(super) fn skip_space(&mut self) {
        while self.peek().is_some_and(char::is_whitespace) {
            self.bump();
        }
    }

    pub(super) fn peek(&self) -> Option<char> {
        self.text[self.at..].chars().next()
    }

    pub(super) fn bump(&mut self) -> Option<char> {
        let c = self.peek()?;
        self.at += c.len_utf8();
        Some(c)
    }

    pub(super) fn read_name(&mut self) -> String {
        self.skip_space();
        let mut name = String::new();
        while let Some(c) = self.peek().filter(|c| c.is_alphanumeric()) {
            name.push(c);
            self.bump();
        }
        name
    }

    pub(super) fn skip_until(&mut self, stop: char) {
        while self.peek().is_some_and(|c| c != stop) {
            self.bump();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_a_name() {
        assert_eq!(Doc::new("<a>").elements(), vec!["a".to_string()]);
    }
}
"#;

const DEEP_XML: &str = r#"//! Reads the elements of an XML text.
mod scan;

pub struct Doc<'a> {
    text: &'a str,
}

impl<'a> Doc<'a> {
    pub fn new(text: &'a str) -> Doc<'a> {
        Doc { text }
    }

    pub fn elements(&self) -> Vec<String> {
        let mut scanner = scan::Scanner::new(self.text);
        let mut out = Vec::new();
        while let Some(name) = scanner.next_element() {
            out.push(name);
        }
        out
    }
}
"#;

const DEEP_SCAN: &str = r#"//! Walks an XML text element by element.
mod chars;
mod markup;

use chars::Chars;

pub(super) struct Scanner<'a> {
    chars: Chars<'a>,
}

impl<'a> Scanner<'a> {
    pub(super) fn new(text: &'a str) -> Scanner<'a> {
        Scanner { chars: Chars::new(text) }
    }

    pub(super) fn next_element(&mut self) -> Option<String> {
        self.chars.skip_until('<');
        self.chars.bump()?;
        Some(markup::read_name(&mut self.chars))
    }
}
"#;

const DEEP_CHARS: &str = r#"//! The characters of a text with a cursor.
pub(super) struct Chars<'a> {
    text: &'a str,
    at: usize,
}

impl<'a> Chars<'a> {
    pub(super) fn new(text: &'a str) -> Chars<'a> {
        Chars { text, at: 0 }
    }

    pub(super) fn peek(&self) -> Option<char> {
        self.text[self.at..].chars().next()
    }

    pub(super) fn bump(&mut self) -> Option<char> {
        let c = self.peek()?;
        self.at += c.len_utf8();
        Some(c)
    }

    pub(super) fn skip_space(&mut self) {
        while self.peek().is_some_and(char::is_whitespace) {
            self.bump();
        }
    }

    pub(super) fn skip_until(&mut self, stop: char) {
        while self.peek().is_some_and(|c| c != stop) {
            self.bump();
        }
    }
}
"#;

const DEEP_MARKUP: &str = r#"//! The names of the markup.
use super::chars::Chars;

pub(super) fn read_name(chars: &mut Chars<'_>) -> String {
    chars.skip_space();
    let mut name = String::new();
    while let Some(c) = chars.peek().filter(|c| c.is_alphanumeric()) {
        name.push(c);
        chars.bump();
    }
    name
}
"#;

#[test]
fn a_type_cut_over_a_parent_and_a_child_is_a_split_impl_with_a_shallow_child() {
    let meso = measure_meso(&crate_of(&[("src/xml.rs", SHALLOW_XML), ("src/xml/scan.rs", SHALLOW_SCAN)]));

    assert_eq!(meso.split_impl_types.len(), 1, "{:?}", meso.split_impl_types);
    let split = &meso.split_impl_types[0];
    assert_eq!(split.type_name, "Doc");
    assert_eq!(split.defined_in.as_deref(), Some("src/xml.rs"));
    assert_eq!(split.files, vec!["src/xml.rs".to_string(), "src/xml/scan.rs".to_string()]);
    assert_eq!(meso.use_super_glob_files, vec!["src/xml/scan.rs".to_string()], "the `use super::*;` of mod tests is not counted");

    let scan = boundary(&meso, "src/xml/scan.rs");
    assert_eq!(scan.exposed_items, 6);
    let xml = boundary(&meso, "src/xml.rs");
    assert!(scan.effective_depth * 2.0 < xml.effective_depth, "the child is shallower than its parent: {:?} under {:?}", scan, xml);
}

#[test]
fn a_deep_module_with_children_is_not_split_and_its_boundary_deepens() {
    let shallow = measure_meso(&crate_of(&[("src/xml.rs", SHALLOW_XML), ("src/xml/scan.rs", SHALLOW_SCAN)]));
    let deep = measure_meso(&crate_of(&[
        ("src/xml.rs", DEEP_XML),
        ("src/xml/scan.rs", DEEP_SCAN),
        ("src/xml/scan/chars.rs", DEEP_CHARS),
        ("src/xml/scan/markup.rs", DEEP_MARKUP),
    ]));

    assert!(deep.split_impl_types.is_empty(), "{:?}", deep.split_impl_types);
    assert!(deep.use_super_glob_files.is_empty(), "{:?}", deep.use_super_glob_files);

    let (before, after) = (boundary(&shallow, "src/xml/scan.rs"), boundary(&deep, "src/xml/scan.rs"));
    assert_eq!(after.exposed_items * 2, before.exposed_items, "{:?} → {:?}", before, after);
    let children: usize = ["src/xml/scan/chars.rs", "src/xml/scan/markup.rs"].iter().map(|p| boundary(&deep, p).subtree_impl_lines).sum();
    assert!(after.subtree_impl_lines > children, "the children's lines are behind scan's boundary: {:?}", after);
    assert!(after.effective_depth > before.effective_depth * 2.0, "{:?} → {:?}", before, after);
    eprintln!("scan boundary: {:?} → {:?}", before, after);

    // The naive count of pub(super) over the crate rises — the boundary depth does not punish the inner layering.
    let pub_super = |modules: &[ModuleIr]| modules.iter().flat_map(|m| &m.defs).filter(|d| d.visibility == Visibility::PubSuper).count();
    let deep_modules = crate_of(&[("src/xml/scan.rs", DEEP_SCAN), ("src/xml/scan/chars.rs", DEEP_CHARS), ("src/xml/scan/markup.rs", DEEP_MARKUP)]);
    assert!(pub_super(&deep_modules) > pub_super(&crate_of(&[("src/xml/scan.rs", SHALLOW_SCAN)])));
}

#[test]
fn trait_impls_in_other_files_and_same_named_types_of_other_modules_are_not_split() {
    let display = r#"use std::fmt;
use super::Doc;

impl fmt::Display for Doc<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.text)
    }
}

impl<'a> From<&'a str> for Doc<'a> {
    fn from(text: &'a str) -> Doc<'a> {
        Doc::new(text)
    }
}

impl<F> Visit for F where F: for<'a> Fn(&'a str) {}
"#;
    let config = |name: &str| format!("pub struct Config {{ n: usize }}\n\nimpl Config {{\n    pub fn {}(&self) -> usize {{\n        self.n\n    }}\n}}\n", name);
    let (a, b) = (config("a"), config("b"));
    let meso = measure_meso(&crate_of(&[("src/xml.rs", DEEP_XML), ("src/xml/display.rs", display), ("src/a.rs", &a), ("src/b.rs", &b)]));

    assert!(meso.split_impl_types.is_empty(), "{:?}", meso.split_impl_types);
    let read = crate_of(&[("src/xml/display.rs", display)]);
    assert!(read[0].meso.inherent_impls.is_empty(), "{:?}", read[0].meso.inherent_impls);
}

/// The type an `impl` is for, read through the methods' `owner` and the inherent impls: the owner of each method of `source`, by method name.
fn impl_owners(source: &str) -> (Vec<(String, Option<String>)>, Vec<String>) {
    let ir = entity_cohesion::read("src/i.rs", source).expect("a Rust source");
    let owners = ir.defs.iter().filter(|d| d.owner.is_some()).map(|d| (d.name.clone(), d.owner.clone())).collect();
    (owners, ir.meso.inherent_impls.iter().cloned().collect())
}

#[test]
fn an_impl_for_a_type_with_a_path_in_its_where_clause_is_for_the_type_not_the_path() {
    let source = r#"impl<S, B> Service<Request<B>> for Spanned<S> where S::Future: Send {
    fn call(&self) {}
}

impl<S> Spanned<S> where S::Output: Clone, for<'a> S: Fn(&'a str) {
    fn run(&self) {}
}

impl<S> Service for Spanned<S>
where
    S: Inner,
    S::Error: Into<BoxError>,
{
    fn poll(&self) {}
}
"#;
    let (owners, inherent) = impl_owners(source);
    let owner = |name: &str| owners.iter().find(|(n, _)| n == name).and_then(|(_, o)| o.clone());
    assert_eq!(owner("call").as_deref(), Some("Spanned"), "{:?}", owners);
    assert_eq!(owner("run").as_deref(), Some("Spanned"), "{:?}", owners);
    assert_eq!(owner("poll").as_deref(), Some("Spanned"), "{:?}", owners);
    assert_eq!(inherent, vec!["Spanned".to_string()]);
}

#[test]
fn an_impl_target_is_the_last_name_of_a_path_the_name_after_for_and_the_trait_of_a_dyn() {
    let source = "impl a::b::T {\n    fn m(&self) {}\n}\n\nimpl Trait for U {\n    fn n(&self) {}\n}\n\nimpl<T> Trait for dyn Other {\n    fn o(&self) {}\n}\n";
    let (owners, inherent) = impl_owners(source);
    let spelled: Vec<(&str, Option<&str>)> = owners.iter().map(|(n, o)| (n.as_str(), o.as_deref())).collect();
    assert_eq!(spelled, vec![("m", Some("T")), ("n", Some("U")), ("o", Some("Other"))]);
    assert_eq!(inherent, vec!["T".to_string()]);
}

/// The k_fn of the function (or method) `name` of a Rust source.
fn k_fn_of(source: &str, name: &str) -> usize {
    let measured = entity_cohesion::analyze("src/f.rs", source).expect("a Rust source");
    // A method is named `Type.method`.
    measured.functions.iter().find(|f| f.name == name || f.name.ends_with(&format!(".{name}"))).map(|f| f.k_fn).expect("the function is measured")
}

/// The shape of a one-line delegation: the helper is a method of another type, called through a field of `self`.
const DELEGATION_THROUGH_A_FIELD: &str = r#"//! Counts the carried bytes.

struct Tally {
    count: u64,
}

impl Tally {
    fn note(&mut self, carried: u64) {
        self.count += carried;
    }
}

pub struct Inner {
    large_carry: Tally,
}

impl Inner {
    pub fn note_large_discard(&mut self, carried: u64) {
        self.large_carry.note(carried);
    }
}
"#;

/// The shape of a hook: the helper is a method of another type, called through a local of a closure.
const CALL_THROUGH_A_CLOSURE_LOCAL: &str = r#"//! Builds the pool.

struct Conn {
    carry: u64,
}

impl Conn {
    fn reset_carry(&mut self) {
        self.carry = 0;
    }
}

pub fn build_pool(url: &str) -> Pool {
    let pool = Pool::new(url);
    pool.on_connect(|conn: &mut Conn| {
        conn.reset_carry();
    });
    pool
}
"#;

#[test]
fn a_helper_of_another_type_called_through_a_field_or_a_closure_local_does_not_split_the_caller() {
    assert_eq!(k_fn_of(DELEGATION_THROUGH_A_FIELD, "note_large_discard"), 1);
    assert_eq!(k_fn_of(CALL_THROUGH_A_CLOSURE_LOCAL, "build_pool"), 1);
}

#[test]
fn a_helper_of_the_same_type_called_on_self_and_a_free_helper_are_still_folded() {
    let on_self = r#"//! Reads the text.

pub struct Reader {
    pos: usize,
    text: String,
}

impl Reader {
    fn bump(&mut self) {
        self.pos += 1;
    }

    pub fn next_len(&mut self) -> usize {
        self.bump();
        self.text.len()
    }
}
"#;
    let free = r#"//! Pushes the name.

fn trimmed(raw: &str) -> String {
    raw.trim().to_string()
}

pub fn run(raw: &str, out: &mut Vec<String>, n: usize) -> usize {
    out.push(trimmed(raw));
    n
}
"#;
    // The counts of both folds as measured on main before the receiver was read: the folded effect of `bump` reads `self.pos` (the caller's own field), and
    // the folded `trimmed(raw)` of a free function reads its argument (a call with no receiver).
    assert_eq!(k_fn_of(on_self, "next_len"), 3);
    assert_eq!(k_fn_of(free, "run"), 2);
}

#[test]
fn the_rust_reader_spells_each_visibility() {
    let source = "pub fn a() {}\npub(crate) fn b() {}\npub(super) fn c() {}\npub(in crate::x) fn d() {}\npub(self) fn e() {}\nfn f() {}\n";
    let ir = entity_cohesion::read("src/v.rs", source).expect("a Rust source");
    let spelled: Vec<(&str, Visibility, bool)> = ir.defs.iter().map(|d| (d.name.as_str(), d.visibility, d.private)).collect();
    assert_eq!(
        spelled,
        vec![
            ("a", Visibility::Pub, false),
            ("b", Visibility::PubCrate, false),
            ("c", Visibility::PubSuper, false),
            ("d", Visibility::PubIn, false),
            ("e", Visibility::Private, false),
            ("f", Visibility::Private, true),
        ]
    );
    let python = entity_cohesion::read("pkg/m.py", "def a():\n    pass\n\ndef _b():\n    pass\n").expect("a Python source");
    assert_eq!(python.defs.iter().map(|d| d.visibility).collect::<Vec<_>>(), vec![Visibility::Pub, Visibility::Private]);
    assert_eq!(python.meso, entity_cohesion::MesoFacts::default());
}
