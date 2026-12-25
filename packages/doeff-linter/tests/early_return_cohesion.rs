//! `if c { return a; } b` answers one question, as `if c { a } else { b }` does: what follows an `if` that leaves runs under its condition, so the function
//! is not split. Leaving by `?`, inside a closure, a nested function, or an inner block says nothing about the statements outside it.

use doeff_linter::project::entity_cohesion::analyze;

/// The k_fn of the function `turn` with `body`.
fn parts(body: &str) -> usize {
    let source = format!("//! Turns.\n\n/// Turns.\npub fn turn(first: u32, second: u32, late: bool, gate: &Gate) -> u32 {{\n{body}\n}}\n");
    let module = analyze("sample.rs", &source).expect("a Rust source");
    module.functions.iter().find(|f| f.name == "turn").expect("the function turn").k_fn
}

#[test]
fn what_follows_an_if_that_leaves_runs_under_its_condition() {
    for body in [
        "    if late {\n        return first;\n    }\n    second",
        "    if let Some(held) = gate.held() {\n        return held + first;\n    }\n    second",
        "    if late {\n        note(first);\n    } else {\n        return first;\n    }\n    second",
        "    if first > 3 {\n        note(first);\n    } else if late {\n        return first;\n    }\n    second",
        // A character of several bytes in the condition, as a literal of a character and of a string.
        "    if gate.mark() == '\u{ff1a}' {\n        return first;\n    }\n    second",
        "    if gate.text() == \"\u{ff1a}\" {\n        return first;\n    }\n    second",
    ] {
        assert_eq!(parts(body), 1, "{body}");
    }
    for leaving in ["break", "continue"] {
        let in_a_loop = format!("    loop {{\n        if late {{\n            {leaving};\n        }}\n        left(first);\n        right(second);\n    }}\n    0");
        assert_eq!(parts(&in_a_loop), 1, "{leaving}");
    }
}

#[test]
fn two_effects_no_condition_joins_stay_apart() {
    for (what, before) in [
        ("a question mark", "    gate.check()?;"),
        ("a closure", "    gate.each(|on| {\n        if on {\n            return;\n        }\n    });"),
        ("a nested function", "    fn inner(on: bool) {\n        if on {\n            return;\n        }\n    }"),
        ("a static", "    static HELD: Cell = Cell::new();"),
        ("an if that does not leave", "    if late {\n        note(late);\n    }"),
    ] {
        assert!(parts(&format!("{before}\n    left(first);\n    right(second);\n    0")) > 1, "{what}");
    }
    let inner_block = "    {\n        if late {\n            return 0;\n        }\n        left(first);\n    }\n    right(second);\n    0";
    assert!(parts(inner_block) > 1);
}

/// An item declared after an `if` that leaves is no effect under its condition, so a function that only returns stays the parser of the environment it reads.
#[test]
fn an_item_declared_among_the_statements_is_no_effect() {
    for item in ["static HELD: Cell = Cell::new();", "const MOST: u32 = 3;"] {
        let source = format!("//! Turns.\n\n/// The address.\npub fn address(port: u16) -> String {{\n    if let Ok(given) = env::var(\"ADDRESS\") {{\n        return given;\n    }}\n    {item}\n    format!(\"{{port}}\")\n}}\n");
        let module = analyze("sample.rs", &source).expect("a Rust source");
        let address = module.functions.iter().find(|f| f.name == "address").expect("the function address");
        assert_eq!((address.k_fn, address.boundary), (1, true), "{item}");
    }
}
