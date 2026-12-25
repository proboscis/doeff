//! An `except` that logs the exception it caught is no second job of the function: the name of the exception holds no input. Work the handler does with an
//! input of its own, and two effects of one `try` on different inputs, are still counted.

use doeff_linter::project::entity_cohesion::analyze;

/// The k_fn of the one function of a Python source.
fn parts(source: &str) -> usize {
    analyze("sample.py", source).expect("a Python source").functions[0].k_fn
}

/// The reported shape (mnemosyne, .agents/cargo_stage.py): the answer of the `try`, and a log line when it fails.
#[test]
fn a_log_of_the_caught_exception_is_no_part_of_its_own() {
    let stats = "def stats():\n    try:\n        data = run([\"sccache\"], timeout=10)\n        s = json.loads(data)[\"stats\"]\n        return total(s)\n    except (OSError, ValueError) as err:\n        log(f\"sccache unavailable: {err}\")\n        return None\n";
    assert_eq!(parts(stats), 1);
    // Characters of several bytes in the text of the log change nothing.
    assert_eq!(parts(&stats.replace("unavailable: ", "unavailable\u{ff1a}")), 1);
}

#[test]
fn effects_on_different_inputs_around_a_handler_stay_apart() {
    let one_try = "def turn(a, b):\n    try:\n        left(a)\n        right(b)\n    except OSError as err:\n        log(err)\n";
    let own_input = "def turn(a, b):\n    try:\n        left(a)\n    except OSError as err:\n        log(b, err)\n";
    let outside = "def turn(a, b):\n    left(a)\n    try:\n        right(b)\n    except OSError as err:\n        log(err)\n";
    for source in [one_try, own_input, outside] {
        assert!(parts(source) > 1, "{source}");
    }
}
