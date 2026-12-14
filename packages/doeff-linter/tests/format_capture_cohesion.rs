//! A local or a constant read only through the inline capture of a format macro (`format!("{name}")`) is a read for entity_cohesion: it neither splits the
//! function (`split_functions`) nor leaves the constant an island (`module_islands`). A string that is not the format string of a format macro captures
//! nothing, so the same shapes written with `"/users/{p}"`, `{{p}}`, `{0}` still measure as before.

use doeff_linter::project::entity_cohesion::{analyze, ModuleCohesion};

fn measured(source: &str) -> ModuleCohesion {
    analyze("sample.rs", source).expect("a Rust source")
}

/// The reported shape of a false island: two functions that meet only in a module constant they read through `format!`.
const SEPARATOR_SHARED_BY_CAPTURE: &str = r#"//! Joins two names.

const SEPARATOR: &str = ", ";

/// Builds the left cell of the row.
pub fn left(name: &str) -> String {
    format!("{name}{SEPARATOR}")
}

/// Builds the right cell of the row.
pub fn right(title: &str) -> String {
    format!("{title}{SEPARATOR}")
}
"#;

#[test]
fn a_constant_shared_only_through_format_captures_joins_the_functions_that_read_it() {
    assert_eq!(measured(SEPARATOR_SHARED_BY_CAPTURE).counts.module_islands, 0);
}

#[test]
fn an_escaped_brace_does_not_join_the_functions_through_a_constant() {
    let escaped = SEPARATOR_SHARED_BY_CAPTURE.replace("{title}{SEPARATOR}", "{title}{{SEPARATOR}}");
    assert_eq!(measured(&escaped).counts.module_islands, 1);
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

// The Hy counterpart: the replacement fields of an f-string (`f"{(helper x)}"`, `f"{p}"`, `f"{p:.2f}"`) are forms the Hy reading reads, so a function called
// only inside one and a local read only inside one are reads like any other; a plain string and an escaped `{{…}}` read nothing.

fn measured_hy(source: &str) -> ModuleCohesion {
    analyze("sample.hy", source).expect("a Hy source")
}

/// The reported shape of a false island (moneta's receipt_photo.hy): a helper called only inside an f-string's replacement field.
const HELPER_CALLED_IN_FSTRING: &str = r#";;; Describes a photo.

(defn photo-size [photo]
  "Returns the size of the photo."
  (len photo))

(defn describe [photo]
  "Returns the line that describes the photo."
  f"size {(photo-size photo)}")
"#;

#[test]
fn a_hy_function_called_only_inside_an_fstring_joins_its_caller() {
    let measured = measured_hy(HELPER_CALLED_IN_FSTRING);
    assert_eq!((measured.module.k_mod_star, measured.counts.module_islands), (1, 0), "{:?}", measured.module);
}

#[test]
fn a_hy_name_inside_an_escaped_brace_or_a_plain_string_does_not_join_the_functions() {
    for (what, body) in [("an escaped brace", r#"f"size {{(photo-size photo)}}""#), ("a plain string", r#""size {(photo-size photo)}""#)] {
        let source = HELPER_CALLED_IN_FSTRING.replace(r#"f"size {(photo-size photo)}""#, body);
        assert_eq!(measured_hy(&source).module.k_mod_star, 2, "{what}");
    }
}

/// The two outputs of the Hy function — the effect on `out` and the returned call — share `p` only when the replacement field in `argument` reads it.
fn hy_split_functions_with(argument: &str) -> usize {
    let source = format!(
        ";;; Runs.\n\n(defn run [p r out]\n  \"Pushes the name and asks the helper about the rest.\"\n  (.append out p)\n  (helper r {argument}))\n"
    );
    measured_hy(&source).counts.split_functions
}

#[test]
fn a_hy_local_read_only_inside_an_fstring_joins_the_outputs_that_share_it() {
    let fields = [r#"f"{p}""#, r#"f"{p:.2f}""#, r#"f"{p :>4}""#, r#"f"{p !r}""#, r#"f"<{(str p)}>""#, r#"f"{(.upper p)}""#, r#"#[f[{p}]f]"#];
    let split: Vec<(&str, usize)> = fields.iter().map(|argument| (*argument, hy_split_functions_with(argument))).collect();
    assert!(split.iter().all(|(_, n)| *n == 0), "split functions per field: {split:?}");
}

#[test]
fn a_hy_string_that_is_not_a_replacement_field_reads_nothing() {
    let not_fields = [("a plain string", r#""{p}""#), ("an escaped brace", r#"f"{{p}}""#), ("a bracket string that is not formatted", r#"#[[{p}]]"#)];
    let split: Vec<(&str, usize)> = not_fields.iter().map(|(what, argument)| (*what, hy_split_functions_with(argument))).collect();
    assert!(split.iter().all(|(_, n)| *n == 1), "split functions per case: {split:?}");
}
