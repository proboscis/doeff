//! A Python file that a rule had to read to know where a name comes from, and that is not Python, is told by name with the reason. Runs the binary and looks at `errors` of the editor JSON and at
//! stderr of the text output.
//!
//! Five readers used to drop the reason and go on as if the file held nothing, so a run that could not look read the same as a run that found nothing: the walk of re-exports (`origins`), the classes
//! that decide whether a handler argument is a value (DOEFF142), the classes that cannot carry a Program (DOEFF126), the effects a Python handler answers (DOEFF143), and the bases of a class (DOEFF002).
//! The file is no finding and does not change the exit code: it may belong to someone else, who alone can repair it.

use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

use serde_json::Value;

const BROKEN: &str = "class Base(:\n    pass\n";
const REASON: &str = "cannot read the Python syntax tree: ";

fn write(root: &Path, files: &[(&str, &str)]) {
    for (rel, text) in files {
        let path = root.join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
}

fn tree(files: &[(&str, &str)]) -> tempfile::TempDir {
    // A name that does not start with a dot: some walks leave out hidden dirs, and with them the whole tree of the test.
    let dir = tempfile::Builder::new().prefix("unread-").tempdir().unwrap();
    write(dir.path(), files);
    dir
}

/// Exit code, stdout, stderr of the linter run in `root` with `stdin` as its input. The cache is beside the tree, so a second run of one test reads what its first run kept.
fn run(root: &Path, args: &[&str], stdin: &str) -> (i32, String, String) {
    let mut child = Command::new(env!("CARGO_BIN_EXE_doeff-linter"))
        .arg("--no-log")
        .args(args)
        .current_dir(root)
        .env("DOEFF_LINTER_CACHE_DIR", root.join(".cache"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(stdin.as_bytes()).unwrap();
    let output = child.wait_with_output().unwrap();
    let text = |bytes: &[u8]| String::from_utf8_lossy(bytes).to_string();
    (output.status.code().unwrap_or(-1), text(&output.stdout), text(&output.stderr))
}

fn errors_of(json: &str) -> Vec<String> {
    let report: Value = serde_json::from_str(json).unwrap_or_else(|error| panic!("not JSON ({error}): {json}"));
    report["errors"].as_array().unwrap().iter().map(|error| error.as_str().unwrap().to_string()).collect()
}

/// The errors of a whole run.
fn whole(root: &Path) -> Vec<String> {
    errors_of(&run(root, &["--output-format", "editor-json"], "").1)
}

/// The errors of the run on `rel` alone, as an editor asks for it.
fn single(root: &Path, rel: &str) -> Vec<String> {
    let source = std::fs::read_to_string(root.join(rel)).unwrap();
    errors_of(&run(root, &["--output-format", "editor-json", "--stdin", "--path", rel], &source).1)
}

/// Checks that `errors` tells `file` once, with the reason.
fn told_once(errors: &[String], file: &str) {
    let about: Vec<&String> = errors.iter().filter(|error| error.contains(file)).collect();
    assert_eq!(about.len(), 1, "{file} is told once: {errors:?}");
    assert!(about[0].contains(REASON), "{file} is told with the reason: {errors:?}");
}

const BARE_CALLS: &str = "[tool.doeff-linter]\nenable = [\"DOEFF126\"]\n\n[tool.doeff-linter.definitions]\npaths = [\"app\"]\n";
const LOAD: &str = "(defk load [x]\n  {:pre [(: x int)] :post [(: % int)]}\n  x)\n";

/// The classes that cannot carry a Program (`bare_calls::py_value_classes_in`): no name leads to the file, the classes of the whole repo are read. The second run takes the answer from the cache.
#[test]
fn a_file_of_value_classes_is_told_in_every_run() {
    let dir = tree(&[("pyproject.toml", BARE_CALLS), ("app/load.hy", LOAD), ("app/types.py", BROKEN)]);
    for _ in 0..2 {
        told_once(&whole(dir.path()), "app/types.py");
    }
}

/// The run on one file reads the classes of the modules it names only.
#[test]
fn a_file_of_value_classes_is_told_in_the_run_on_the_file_that_names_it() {
    let user = format!("(import app.types [Base])\n{LOAD}");
    let dir = tree(&[("pyproject.toml", BARE_CALLS), ("app/load.hy", &user), ("app/other.hy", LOAD), ("app/types.py", BROKEN)]);
    for _ in 0..2 {
        told_once(&single(dir.path(), "app/load.hy"), "app/types.py");
        assert_eq!(single(dir.path(), "app/other.hy"), Vec::<String>::new(), "a file that names no unread module has nothing to tell");
    }
}

/// The walk of re-exports (`origins`): the entry of a path dependency beside the project, which no other reader opens.
#[test]
fn a_reexporting_entry_is_told_when_a_call_leads_through_it() {
    let config = format!("[project]\nname = \"app\"\ndependencies = [\"lib\"]\n\n[tool.uv.sources]\nlib = {{ path = \"../lib\", editable = true }}\n\n{BARE_CALLS}");
    let user = "(import lib [helper])\n(defk use [x]\n  {:pre [(: x int)] :post [(: % int)]}\n  (+ 1 (helper x)))\n";
    let dir = tree(&[("project/pyproject.toml", &config), ("project/app/use.hy", user), ("project/app/load.hy", LOAD), ("lib/src/lib/__init__.py", BROKEN), ("lib/pyproject.toml", "[project]\nname = \"lib\"\n")]);
    let root = dir.path().join("project");
    told_once(&whole(&root), "lib/src/lib/__init__.py");
    told_once(&single(&root, "app/use.hy"), "lib/src/lib/__init__.py");
}

const LAYERS: &str = "(defarchitecture sample\n  :root \"app\"\n  :layers [(layer core :roles [judgment] :imports [core])\n           (layer foundation :roles [foundation] :imports [foundation])]\n  :foundation foundation\n  DECLARATION)\n";

/// A tree whose layers cover `app` only: a file outside it is read by the rule under test alone (the files of the layers are told by the reading of their facts).
fn declared(rule: &str, declaration: &str, files: &[(&str, &str)]) -> tempfile::TempDir {
    let dir = tree(files);
    let config = format!("[tool.doeff-linter]\narchitecture = \"architecture.hy\"\nenable = [\"{rule}\"]\n");
    write(dir.path(), &[("pyproject.toml", &config), ("architecture.hy", &LAYERS.replace("DECLARATION", declaration))]);
    dir
}

/// The classes that decide whether a handler argument is a value (`handler_arguments::py_classes`), in the whole run and in the run on one file of a git repo, where the answer is kept by blob id.
#[test]
fn a_file_of_argument_classes_is_told_in_every_run() {
    let handler = "(defhandler h [#^ Base base] {:tags {}} None)\n";
    let dir = declared("DOEFF142", ":handler-arguments {:files [\"app/**/*.hy\"]}", &[("app/core/h.hy", handler), ("tools/types.py", BROKEN), (".gitignore", ".cache\n")]);
    for args in [&["init", "-q"][..], &["add", "-A"][..]] {
        assert!(Command::new("git").args(args).current_dir(dir.path()).status().unwrap().success());
    }
    for _ in 0..2 {
        told_once(&whole(dir.path()), "tools/types.py");
        told_once(&single(dir.path(), "app/core/h.hy"), "tools/types.py");
    }
}

/// The effects a Python handler of production answers (`business_fakes::python_isinstance_effects`).
#[test]
fn a_python_handler_of_production_is_told() {
    let fakes = ":verification-environment \"sim\"\n  :business-fakes {:simulation [\"app/sim/**\"] :assembly [\"app/entry/**\"] :tests [\"**/tests/**\"] :production [\"app/**\" \"jobs/**\"] :business-modules [\"app.core\"] :entry-string-modules [\"jobs\"]}";
    let dir = declared("DOEFF143", fakes, &[("app/core/effects.hy", "(defeffect Charge {:fields [] :answer int})\n"), ("jobs/handler.py", BROKEN)]);
    told_once(&whole(dir.path()), "jobs/handler.py");
}

const PYTHON_ONLY: &str = "[tool.doeff-linter]\nenable = [\"DOEFF002\"]\n";
const CHILD: &str = "from app.base import Base\n\n\nclass Child(Base):\n    def change(self):\n        self.count = 1\n";

/// The bases of a class (`rules::class_inheritance`), in a run with no project rule. The exit code stays that of the findings.
#[test]
fn a_module_of_a_base_class_is_told_and_the_exit_code_is_kept() {
    let dir = tree(&[("pyproject.toml", PYTHON_ONLY), ("app/__init__.py", ""), ("app/child.py", CHILD), ("app/other.py", CHILD), ("app/base.py", BROKEN)]);
    told_once(&single(dir.path(), "app/child.py"), "app/base.py");
    let child = dir.path().join("app/child.py");
    let (code, _, told) = run(dir.path(), &[child.to_str().unwrap()], "");
    let lines: Vec<String> = told.lines().map(str::to_string).collect();
    told_once(&lines, "app/base.py");
    write(dir.path(), &[("app/base.py", "Base = object()\n")]);
    assert_eq!(code, run(dir.path(), &[child.to_str().unwrap()], "").0, "{told}");
}

/// A file given to the linter is told by its own error: the readers that met it on the way add no second line.
#[test]
fn a_file_given_to_the_linter_is_told_once() {
    let dir = tree(&[("pyproject.toml", &BARE_CALLS.replace("\"DOEFF126\"", "\"DOEFF002\", \"DOEFF126\"")), ("app/__init__.py", ""), ("app/child.py", CHILD), ("app/load.hy", LOAD), ("app/base.py", BROKEN)]);
    let errors = whole(dir.path());
    assert_eq!(errors.iter().filter(|error| error.contains("app/base.py")).count(), 1, "{errors:?}");
    let (_, _, told) = run(dir.path(), &["app"], "");
    assert_eq!(told.lines().filter(|line| line.contains("app/base.py")).count(), 1, "{told}");
}

/// Rules that each say what they could not read in their own words used to add a line each: a file that several rules met is told once.
#[test]
fn a_file_that_several_rules_met_is_told_once() {
    let lists = ":handler-arguments {:files [\"app/**/*.hy\"]}\n  :field-holders [(field-holders \"state\" :type \"State\" :files [\"tools/*.py\"] :classes [] :holders [] :why \"one holder\")]";
    let handler = "(defhandler h [#^ Base base] {:tags {}} None)\n";
    let dir = declared("DOEFF142\", \"DOEFF149", lists, &[("app/core/h.hy", handler), ("tools/types.py", BROKEN)]);
    told_once(&whole(dir.path()), "tools/types.py");
}

/// With no Python rule to tell it, the run on the broken file of a layer tells it, as the whole run does (the layer rules are the only ones that read it).
#[test]
fn a_broken_file_of_a_layer_is_told_in_the_run_on_it_alone() {
    let dir = declared("DOEFF101", "", &[("app/core/broken.py", BROKEN)]);
    told_once(&whole(dir.path()), "app/core/broken.py");
    told_once(&single(dir.path(), "app/core/broken.py"), "app/core/broken.py");
}
