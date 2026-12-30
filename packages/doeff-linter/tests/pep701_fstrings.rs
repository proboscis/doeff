//! The f-strings of Python 3.12 and later (PEP 701) are read by every reader of Python in the linter: inside a replacement field the quotes of the string can be reused, and backslashes,
//! line breaks and comments can be written. Source that is not Python, or not UTF-8, is an error that is told, never an empty answer.

use std::path::Path;
use std::process::Command;
use std::time::Instant;

use doeff_linter::project::entity_cohesion;
use doeff_linter::rules::get_all_rules;
use doeff_linter::{lint_file, lint_source};

/// Each form PEP 701 allows. The first is line 1352 of agent-commons `build_page.py` (d005d64), at which the design review stopped.
const FORMS: [(&str, &str); 6] = [
    ("the line of build_page.py", r#"f'{" font-weight=\"700\"" if k == 0 else ""} fill="var(--kit-fig-text)">{html.escape(chip.text)}</text>'"#),
    ("the same quote reused", r#"f"{table["key"]}""#),
    ("a backslash in the expression", r#"f"{'\n'.join(rows)}""#),
    ("an expression over lines with a comment", "f\"{\n    first  # the first\n    + second\n}\""),
    ("an f-string of the same quote nested", r#"f"{f"{f"{1 + 1}"}"}""#),
    ("a nested format spec", r#"f"{value:{width}.{table["precision"]}}""#),
];

fn function_with(form: &str) -> String {
    format!("import os\n\n\ndef line(chip, k, table, rows, first, second, value, width):\n    text = {}\n    return text, os.environ[\"HOME\"]\n", form)
}

#[test]
fn the_linter_reads_every_form_and_judges_the_code_after_it() {
    for (what, form) in FORMS {
        let result = lint_source("line.py", &function_with(form), &get_all_rules());
        assert_eq!(result.error, None, "{}", what);
        assert!(result.violations.iter().any(|v| v.rule_id == "DOEFF004"), "{}: the read of os.environ after the f-string is found", what);
    }
}

#[test]
fn a_reused_quote_does_not_hide_the_read_inside_the_field() {
    let result = lint_source("home.py", "import os\nHOME = f\"{os.environ[\"HOME\"]}\"\n", &get_all_rules());
    assert_eq!(result.error, None);
    assert_eq!(result.violations.iter().filter(|v| v.rule_id == "DOEFF004").count(), 1);
}

#[test]
fn the_cohesion_measure_reads_every_form() {
    for (what, form) in FORMS {
        let read = entity_cohesion::read("line.py", &function_with(form));
        let module = read.unwrap_or_else(|reason| panic!("{}: {}", what, reason));
        assert!(module.defs.iter().any(|def| def.name == "line"), "{}", what);
    }
}

#[test]
fn what_is_not_python_is_an_error_in_every_reader() {
    for source in ["def broken(:\n    pass\n", "x = f\"{\n", "print 'python 2'\n"] {
        let result = lint_source("broken.py", source, &get_all_rules());
        assert!(result.error.is_some_and(|reason| reason.starts_with("Parse error")), "{:?}", source);
        assert!(entity_cohesion::read("broken.py", source).is_err_and(|reason| reason.contains("does not form a syntax tree")), "{:?}", source);
    }
}

#[test]
fn a_file_that_cannot_be_read_is_an_error() {
    let dir = tempfile::tempdir().unwrap();
    let not_utf8 = dir.path().join("latin.py");
    std::fs::write(&not_utf8, b"x = '\xe9'\n").unwrap();
    for path in [not_utf8.as_path(), Path::new("/no/such/file.py")] {
        assert!(lint_file(path, &get_all_rules()).error.is_some_and(|reason| reason.starts_with("Failed to read file")), "{:?}", path);
    }
}

#[test]
fn every_output_format_names_the_file_it_could_not_read() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("broken.py"), "x = (\n").unwrap();
    std::fs::write(dir.path().join("latin.py"), b"x = '\xe9'\n").unwrap();
    for format in ["text", "json"] {
        let output = Command::new(env!("CARGO_BIN_EXE_doeff-linter"))
            .args(["--no-config", "--no-log", "--output-format", format, "--root"])
            .args([dir.path(), &dir.path().join("broken.py"), &dir.path().join("latin.py"), &dir.path().join("gone.py")])
            .current_dir(dir.path())
            .output()
            .unwrap();
        let told = String::from_utf8_lossy(&output.stderr);
        assert!(told.contains("broken.py") && told.contains("Parse error"), "{}: {}", format, told);
        assert!(told.contains("latin.py") && told.contains("Failed to read file"), "{}: {}", format, told);
        assert!(told.contains("gone.py: does not exist"), "{}: {}", format, told);
    }
}

/// A bound far above the usual time: it catches a parser whose time is not linear in nested fields, not a slow machine.
#[test]
fn a_long_file_of_such_strings_is_read_in_time() {
    let source: String = (0..4000).map(|i| format!("v{} = {}\n", i, FORMS[0].1)).collect();
    let started = Instant::now();
    assert!(entity_cohesion::read("long.py", &source).is_ok());
    assert!(started.elapsed().as_secs() < 30, "{:?}", started.elapsed());
}
