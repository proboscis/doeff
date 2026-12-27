//! A trait and the types that implement it are one island of entity_cohesion when the module defines them all. A trait the module does not define joins
//! nothing: two unrelated types that both implement `Drop` are still two islands.

use doeff_linter::project::entity_cohesion::analyze;

/// The islands of a Rust module with the text `source`, each the sorted names of its definitions.
fn islands(source: &str) -> Vec<Vec<String>> {
    analyze("sample.rs", source).expect("a Rust source").module.islands
}

/// The reported shape of false islands: a trait and two types that meet only in their `impl` headers.
const TRAIT_AND_ITS_TYPES: &str = r#"//! How long a wait goes on.

/// Whether a wait goes on.
pub trait Patience {
    /// Says whether the caller still waits.
    fn look(&self) -> bool;
}

/// A wait that never gives up.
pub struct Always;

impl Patience for Always {
    fn look(&self) -> bool {
        true
    }
}

/// A wait given up once its function says no.
pub struct While(pub fn() -> bool);

impl Patience for While {
    fn look(&self) -> bool {
        (self.0)()
    }
}
"#;

/// Two unrelated types, each of which implements the trait `named` in its `impl` header, with `head` above them.
fn two_types_that_implement(named: &str, head: &str) -> String {
    format!(
        "//! Two guards.\n\n{head}\n/// Holds a lamp lit.\npub struct Lamp(pub u8);\n\nimpl {named} for Lamp {{\n    fn drop(&mut self) {{\n        self.0 = 0;\n    }}\n}}\n\n\
         /// Holds a door open.\npub struct Door(pub bool);\n\nimpl {named} for Door {{\n    fn drop(&mut self) {{\n        self.0 = false;\n    }}\n}}\n"
    )
}

#[test]
fn a_trait_and_the_types_of_the_module_that_implement_it_are_one_island() {
    assert_eq!(islands(TRAIT_AND_ITS_TYPES), [["Always", "Patience", "While"]]);
}

#[test]
fn types_that_share_only_a_trait_the_module_does_not_define_stay_apart() {
    let cases = [("the prelude's", "Drop", ""), ("another crate's", "guards::Release", ""), ("another module's", "Release", "use super::guards::Release;\n")];
    for (what, named, head) in cases {
        assert_eq!(islands(&two_types_that_implement(named, head)), [["Door"], ["Lamp"]], "{what}");
    }
}

#[test]
fn a_foreign_trait_named_like_one_of_the_module_joins_nothing() {
    let head = "/// Lets go.\npub trait Release {\n    /// Lets it go.\n    fn release(&self);\n}\n";
    assert_eq!(islands(&two_types_that_implement("guards::Release", head)), [["Door"], ["Lamp"], ["Release"]]);
}
