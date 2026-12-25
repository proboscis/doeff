//! mode-param names a bool or optional parameter a branch reads itself. A parameter only handed to a function whose answer the branch tests says nothing
//! about two behaviours of the caller: the callee decides, so the caller is not named.

use doeff_linter::project::entity_cohesion::analyze;

/// The mode parameters of the one function `turn` of a source.
fn modes(path: &str, source: &str) -> Vec<String> {
    let module = analyze(path, source).expect("a source the linter reads");
    let turn = module.functions.iter().find(|f| f.name.ends_with("turn")).expect("the function turn");
    turn.mode_params.iter().map(|p| p.name.clone()).collect()
}

fn rust(condition: &str) -> Vec<String> {
    modes("sample.rs", &format!("fn turn(flag: bool, valid: Option<u32>, token: u32) -> u32 {{\n    if {condition} {{\n        return 1;\n    }}\n    token\n}}\n"))
}

fn python(condition: &str) -> Vec<String> {
    modes("sample.py", &format!("def turn(token: int, flag: bool = False, valid: int | None = None) -> int:\n    if {condition}:\n        return 1\n    return token\n"))
}

fn hy(condition: &str) -> Vec<String> {
    modes("sample.hy", &format!("(defn turn [token [flag False] [valid None]]\n  (if {condition} 1 token))\n"))
}

/// The reported shape (mnemosyne, walship/checkpoint/fit.rs): the branch tests the answer of a function the optional is handed to.
#[test]
fn a_parameter_handed_to_the_function_whose_answer_is_tested_is_not_a_mode() {
    let none = Vec::<String>::new();
    let method = "struct Fit;\n\nimpl Fit {\n    fn turn(&self, token: u32, valid: Option<u32>) -> Result<u32, String> {\n        if let Some(anew) = self.anew(token, valid)? {\n            return Ok(anew);\n        }\n        Ok(token)\n    }\n}\n";
    assert_eq!(modes("sample.rs", method), none);
    for condition in ["held(token, valid)", "let Some(v) = held(token, valid)", "!held(token, flag)"] {
        assert_eq!(rust(condition), none, "{condition}");
    }
    for condition in ["held(token, valid)", "not held(token, on=flag)"] {
        assert_eq!(python(condition), none, "{condition}");
    }
    assert_eq!(hy("(held token valid)"), none);
}

#[test]
fn a_parameter_the_branch_reads_itself_is_a_mode() {
    for condition in ["valid.is_some()", "let Some(v) = valid", "valid == Some(3)"] {
        assert_eq!(rust(condition), ["valid"], "{condition}");
    }
    for condition in ["flag", "!flag", "matches!(flag, true)", "flag && token > 0", "held(token) && flag"] {
        assert_eq!(rust(condition), ["flag"], "{condition}");
    }
    for condition in ["valid is None", "valid == 3", "valid.bit_length()"] {
        assert_eq!(python(condition), ["valid"], "{condition}");
    }
    for condition in ["flag", "not flag", "flag and token", "held(token) and flag"] {
        assert_eq!(python(condition), ["flag"], "{condition}");
    }
    for condition in ["(is valid None)", "(= valid 3)", "(.bit-length valid)"] {
        assert_eq!(hy(condition), ["valid"], "{condition}");
    }
    for condition in ["flag", "(not flag)", "(and flag token)"] {
        assert_eq!(hy(condition), ["flag"], "{condition}");
    }
}

/// A parameter that is both read and handed over is a mode: the read alone decides.
#[test]
fn a_parameter_read_and_handed_over_in_one_condition_is_a_mode() {
    assert_eq!(rust("valid.is_some() && held(token, valid)"), ["valid"]);
}

/// A branch on an untransformed carrier is named whether the condition reads the field itself or hands it to a function.
#[test]
fn a_branch_on_a_field_of_a_carrier_is_named_when_the_field_is_handed_over() {
    let source = "import argparse\n\ndef turn(args: argparse.Namespace) -> None:\n    if args.force:\n        print(1)\n    if held(args.target):\n        print(2)\n";
    let module = analyze("sample.py", source).expect("a source the linter reads");
    assert_eq!(module.functions[0].carrier_branches.iter().map(|b| b.read.clone()).collect::<Vec<_>>(), ["args.force", "args.target"]);
}
