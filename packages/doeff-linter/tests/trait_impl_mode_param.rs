//! mode-param does not name a method of an `impl Trait for T` whose trait another crate defines: that trait decides the method's signature, and the
//! implementation cannot change it (Clippy's `fn_params_excessive_bools` and `too_many_arguments` skip trait implementations for the same reason). A trait
//! of the same crate — defined in the file, or reached through `crate::`, `self::`, `super::`, a module of the file, or a glob of those — is the author's to
//! change, so its implementations are still named, as are inherent methods and free functions.

use doeff_linter::project::entity_cohesion::analyze;

/// The mode parameters mode-param names for each function of the module (`Type.method` for methods).
fn named(source: &str) -> Vec<(String, Vec<String>)> {
    let module = analyze("sample.rs", source).expect("a Rust source");
    module.functions.iter().map(|f| (f.name.clone(), f.mode_params.iter().map(|p| p.name.clone()).collect())).collect()
}

fn params_of(source: &str, function: &str) -> Vec<String> {
    named(source).into_iter().find(|(name, _)| name == function).map(|(_, params)| params).unwrap_or_else(|| panic!("no function {function}"))
}

/// The reported shape (agora-controllers 7911ede9, service_decl/src/yaml_json.rs): serde_json's Formatter decides `first: bool`.
const FOREIGN_FORMATTER: &str = r#"//! Writes JSON with Python's separators.

use std::io;

use serde_json::ser::Formatter;

/// Python's `json.dumps` separators.
struct PythonSeparators;

impl Formatter for PythonSeparators {
    fn begin_array_value<W: ?Sized + io::Write>(&mut self, writer: &mut W, first: bool) -> io::Result<()> {
        if first {
            Ok(())
        } else {
            writer.write_all(b", ")
        }
    }
}
"#;

#[test]
fn a_method_of_a_trait_another_crate_defines_is_not_a_mode_param() {
    assert_eq!(params_of(FOREIGN_FORMATTER, "PythonSeparators.begin_array_value"), Vec::<String>::new());
}

#[test]
fn a_trait_named_by_its_foreign_path_or_from_the_prelude_is_not_a_mode_param() {
    let by_path = FOREIGN_FORMATTER.replace("use serde_json::ser::Formatter;\n", "").replace("impl Formatter for", "impl serde_json::ser::Formatter for");
    assert_eq!(params_of(&by_path, "PythonSeparators.begin_array_value"), Vec::<String>::new());
    let prelude = "//! Flags.\n\n/// A flag.\nstruct Flag(u8);\n\nimpl From<bool> for Flag {\n    fn from(on: bool) -> Self {\n        if on {\n            Flag(1)\n        } else {\n            Flag(0)\n        }\n    }\n}\n";
    assert_eq!(params_of(prelude, "Flag.from"), Vec::<String>::new());
}

/// The same method under a trait the crate defines — the author can change the trait, so the bool is still named.
#[test]
fn a_method_of_a_trait_of_the_same_crate_is_still_a_mode_param() {
    let local_trait = "/// Separators.\ntrait Formatter {\n    fn begin_array_value<W: ?Sized + io::Write>(&mut self, writer: &mut W, first: bool) -> io::Result<()>;\n}\n\n";
    let in_file = FOREIGN_FORMATTER.replace("use serde_json::ser::Formatter;\n\n", local_trait);
    let through_crate = FOREIGN_FORMATTER.replace("use serde_json::ser::Formatter;", "use crate::json::Formatter;");
    let through_glob = FOREIGN_FORMATTER.replace("use serde_json::ser::Formatter;", "use super::*;");
    let through_module = FOREIGN_FORMATTER.replace("use serde_json::ser::Formatter;", "mod json;\nuse json::Formatter;");
    let by_crate_path = FOREIGN_FORMATTER.replace("impl Formatter for", "impl crate::json::Formatter for");
    for (what, source) in [("in the file", in_file), ("crate::", through_crate), ("a glob", through_glob), ("a module of the file", through_module), ("a crate path", by_crate_path)] {
        assert_eq!(params_of(&source, "PythonSeparators.begin_array_value"), vec!["first".to_string()], "a trait defined {what}");
    }
}

/// An inherent method and a free function with the same body are named as before.
#[test]
fn an_inherent_method_and_a_free_function_are_still_mode_params() {
    let inherent = FOREIGN_FORMATTER.replace("impl Formatter for PythonSeparators", "impl PythonSeparators");
    assert_eq!(params_of(&inherent, "PythonSeparators.begin_array_value"), vec!["first".to_string()]);
    let free = "//! Writes.\n\nuse std::io;\n\n/// Writes the separator.\npub fn separate(writer: &mut dyn io::Write, first: bool) -> io::Result<()> {\n    if first {\n        Ok(())\n    } else {\n        writer.write_all(b\", \")\n    }\n}\n";
    assert_eq!(params_of(free, "separate"), vec!["first".to_string()]);
}
