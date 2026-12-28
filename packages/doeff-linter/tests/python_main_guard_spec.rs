//! missing-spec does not name a Python main guard: an `if __name__ == "__main__":` block cannot hold a docstring, and the function it calls carries the
//! responsibility. A function without a doc is still named.

use doeff_linter::project::entity_cohesion::{analyze, SpecProblem};

const SCRIPT: &str = r#""""Writes a calibration bundle."""


def main():
    """Writes the bundle to the current directory."""
    helper()


def helper():
    print("x")


if __name__ == "__main__":
    main()
"#;

fn missing(source: &str) -> Vec<String> {
    let module = analyze("sample.py", source).expect("a Python source");
    module.responsibility.iter().filter(|r| r.problem == Some(SpecProblem::Missing)).map(|r| r.name.clone()).collect()
}

#[test]
fn main_guard_has_no_missing_spec() {
    let names = missing(SCRIPT);
    assert!(!names.iter().any(|n| n.contains("__main__")), "main guard named: {names:?}");
}

#[test]
fn undocumented_function_keeps_missing_spec() {
    let names = missing(SCRIPT);
    assert!(names.iter().any(|n| n.ends_with("helper")), "helper not named: {names:?}");
    assert!(!names.iter().any(|n| n.ends_with("main") && !n.contains("__")), "documented main named: {names:?}");
}

#[test]
fn read_by_other_excludes_main_guard_and_counts_other_defs() {
    let source = r#""""A tool with a helper named test_env and an entry called only by main guard."""


def run():
    """Calls test_env."""
    return test_env()


def test_env():
    """A helper named test_env."""
    return {}


def test_only_in_main():
    """A test invoked from __main__."""
    assert True


class TestSuite:
    """A pytest class."""

    def test_case(self):
        """Runs a check using a helper."""
        self.test_helper()

    def test_helper(self):
        """A method helper."""
        return 1


if __name__ == "__main__":
    test_only_in_main()
"#;
    let module = analyze("sample.py", source).expect("a Python source");
    let flag = |name: &str| module.functions.iter().find(|f| f.name == name).map(|f| f.read_by_other);
    assert_eq!(flag("test_env"), Some(true));
    assert_eq!(flag("test_only_in_main"), Some(false));
    assert_eq!(flag("TestSuite.test_case"), Some(false));
    assert_eq!(flag("TestSuite.test_helper"), Some(true));
    assert_eq!(flag("run"), Some(false));
}
