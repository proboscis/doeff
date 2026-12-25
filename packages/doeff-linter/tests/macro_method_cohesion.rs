//! A function that takes `self` inside a macro call is a method of the one type the call declares (a macro that writes the `impl` for it), so it is not an
//! island of the module; so is one that writes `Self` in its signature. Which type a method belongs to cannot be read when the call declares none, several, or
//! a trait beside it, and a function that names neither `self` nor `Self` in its signature belongs to none.

use doeff_linter::project::entity_cohesion::analyze;

/// The islands of a module that holds `call` beside a type and the function reading it.
fn islands(call: &str) -> usize {
    let source = format!("//! Jobs.\n\n{call}\n\n/// The jobs waiting.\npub struct Queue {{\n    kind: Kind,\n}}\n\nimpl Queue {{\n    /// The kind of the next job.\n    pub fn next(&self) -> Kind {{\n        self.kind\n    }}\n}}\n");
    analyze("sample.rs", &source).expect("a Rust source").module.k_mod_star
}

/// The reported shape (mnemosyne, `named_enum!`): the enum and the declaration of the method the macro writes for it.
#[test]
fn a_method_in_a_macro_call_joins_the_one_type_the_call_declares() {
    for receiver in ["self", "&self", "&mut self"] {
        let call = format!("crate::named_enum! {{\n    /// The kind of a job.\n    pub enum Kind {{\n        Copy => \"copy\",\n        Drop => \"drop\",\n    }}\n\n    /// The name of the kind.\n    pub fn name({receiver}) -> &'static str;\n}}");
        assert_eq!(islands(&call), 1, "{receiver}");
    }
    let with_body = "named! {\n    pub struct Kind(u8);\n\n    pub fn code(self) -> u32 {\n        7\n    }\n}";
    assert_eq!(islands(with_body), 1);
}

/// `named_enum!` also writes the reading of a name back: no `self`, and `Self` in the answer (mnemosyne, crates/ledger/src/ledger/names/begun.rs).
#[test]
fn a_function_of_a_macro_call_naming_self_in_its_signature_joins_the_one_type() {
    for signature in ["pub fn parse(text: &str) -> Option<Self>;", "pub fn rank(kinds: &[Self]) -> u32;"] {
        let call = format!("named! {{\n    pub enum Kind {{ Copy, Drop }}\n\n    pub fn name(self) -> &'static str;\n    {signature}\n}}");
        assert_eq!(islands(&call), 1, "{signature}");
    }
}

#[test]
fn a_function_naming_self_where_no_one_type_is_meant_is_an_island() {
    let in_the_body = "named! {\n    pub enum Kind { Copy, Drop }\n\n    pub fn code(of: u8) -> u32 {\n        Self::MOST\n    }\n}";
    assert_eq!(islands(in_the_body), 2);
    let two_types = "named! {\n    pub enum Kind { Copy, Drop }\n\n    pub enum Other { Left, Right }\n\n    pub fn parse(text: &str) -> Option<Self>;\n}";
    assert_eq!(islands(two_types), 3);
    // `Kind` is one island with `Queue`, `Read` another, and the function a third.
    let beside_a_trait = "named! {\n    pub enum Kind { Copy, Drop }\n\n    pub trait Read { fn size(&self) -> u32; }\n\n    pub fn parse(text: &str) -> Option<Self>;\n}";
    assert_eq!(islands(beside_a_trait), 3);
}

#[test]
fn a_function_of_a_macro_call_that_belongs_to_no_one_type_is_an_island() {
    let without_self = "named! {\n    pub enum Kind { Copy, Drop }\n\n    pub fn code(of: u8) -> u32 {\n        7\n    }\n}";
    assert_eq!(islands(without_self), 2);
    // `Kind` is one island with `Queue`, `Other` another, and the method a third.
    let two_types = "named! {\n    pub enum Kind { Copy, Drop }\n\n    pub enum Other { Left, Right }\n\n    pub fn code(self) -> u32 {\n        7\n    }\n}";
    assert_eq!(islands(two_types), 3);
}

#[test]
fn a_function_outside_the_macro_call_no_one_reads_is_an_island() {
    let beside = "named! {\n    pub enum Kind { Copy, Drop }\n}\n\n/// The seconds of a day.\npub fn day() -> u32 {\n    86400\n}";
    assert_eq!(islands(beside), 2);
}
