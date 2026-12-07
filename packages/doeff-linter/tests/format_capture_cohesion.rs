//! A local or a constant read only through the inline capture of a format macro (`format!("{name}")`) is a read for entity_cohesion: it neither splits the
//! function (`split_functions`) nor leaves the constant an island (`module_islands`). A string that is not the format string of a format macro captures
//! nothing, so the same shapes written with `"/users/{p}"`, `{{p}}`, `{0}` still measure as before.

use doeff_linter::project::entity_cohesion::{analyze, ModuleCohesion};

fn measured(source: &str) -> ModuleCohesion {
    analyze("sample.rs", source).expect("a Rust source")
}

/// The reported shape of a false island: a module constant that the function reads through `format!` alone.
const CONSTANT_CAPTURED_ONLY: &str = r#"//! Greets a person.

const GREETING: &str = "hello";

/// Builds the greeting line of the person.
pub fn greet(name: &str) -> String {
    format!("{GREETING} {name}")
}
"#;

#[test]
fn a_constant_read_only_through_a_format_capture_is_not_an_island() {
    assert_eq!(measured(CONSTANT_CAPTURED_ONLY).counts.module_islands, 0);
}

#[test]
fn a_constant_that_is_only_in_a_plain_string_is_still_an_island() {
    let plain = CONSTANT_CAPTURED_ONLY.replace(r#"format!("{GREETING} {name}")"#, r#"format!("{{GREETING}} {name}")"#);
    assert_eq!(measured(&plain).counts.module_islands, 1);
}

/// The two outputs of the function — the effect on `out` and the returned call — share `p` only when the capture in `argument` counts as a read of it.
fn split_functions_with(argument: &str) -> usize {
    let source = format!(
        "//! Runs.\n\n/// Pushes the name and asks the helper about the rest.\npub fn run(p: &str, r: &str, out: &mut Vec<String>) -> usize {{\n    out.push(p.to_string());\n    helper(r, {argument})\n}}\n"
    );
    measured(&source).counts.split_functions
}

/// The reported shape of a false split: the returned call reads `p` only through the capture, so without it the two outputs look unrelated.
#[test]
fn a_local_read_only_through_a_format_capture_joins_the_outputs_that_share_it() {
    assert_eq!(split_functions_with(r#"format!("{p}")"#), 0);
}

/// Every known format macro reads its captures.
#[test]
fn every_known_format_macro_reads_its_captures() {
    let macros = [
        r#"format_args!("{p:?}")"#,
        r#"println!("{p:>4}")"#,
        r#"eprintln!("{p}")"#,
        r#"panic!("{p}")"#,
        r#"write!(buf, "{p}")"#,
        r##"writeln!(buf, r#"{p}"#)"##,
        r#"assert_eq!(1, 1, "{p}")"#,
        r#"tracing::info!(target: "t", "{p}")"#,
        r#"format!("{:>width$}", 1, width = 3) + &format!("{p:.prec$}")"#,
    ];
    let split: Vec<(&str, usize)> = macros.iter().map(|call| (*call, split_functions_with(call))).collect();
    assert!(split.iter().all(|(_, n)| *n == 0), "split functions per macro: {split:?}");
}

/// Strings that capture nothing leave `p` unread, so the two outputs stay apart.
#[test]
fn a_string_that_is_not_a_capture_reads_nothing() {
    let not_captures = [
        ("a plain string", r#""/users/{p}""#),
        ("an escaped brace", r#"format!("{{p}}")"#),
        ("a position", r#"format!("{0}", 1)"#),
        ("a string that is not the format string", r#"assert_eq!("{p}", "x")"#),
    ];
    let split: Vec<(&str, usize)> = not_captures.iter().map(|(what, argument)| (*what, split_functions_with(argument))).collect();
    assert!(split.iter().all(|(_, n)| *n == 1), "split functions per case: {split:?}");
}
