//! The runtime environment a task or a job declares — which repos at which commits, which uv project, which directories to import from — its checks, its
//! key, and its JSON both ways. It used to be Hy (doeff_cluster._shared.intent.runtime_env_model and _shared.core.runtime_env_rules); the Hy modules
//! re-export these names now, so a caller keeps constructing the types by keyword and reading their fields as attributes.
//!
//! * The types ([`RepoCheckout`], [`NativeWheel`], [`PythonProject`], [`ToolRequirement`], [`EnvVar`], [`RuntimeEnv`]) are frozen values that take their
//!   fields by keyword only, as the Hy records did. A value that is wrong is refused when it is made, with `RuntimeEnvInvalid` (the class and the enum of
//!   its kinds are Hy's; the Hy module hands them over once with [`set_runtime_env_invalid`]) or, for a field of the wrong shape, `TypeError`. The texts
//!   are the ones the Hy checks wrote.
//! * [`env_key`] and [`dependency_key`] are the keys a root is stored under: the first 24 hex digits of the sha256 of the compact, key-sorted JSON of the
//!   fields that decide what is in the root (and the platform). The env vars, the tools and the version of the preparing steps are not in it.
//! * [`url_location`] reads a repo url once into the identity two spellings of the same repo share.
//! * [`runtime_env_to_json`] and [`runtime_env_of_json`] are the wire form (the JSON both ways).
//!
//! The record codec writes these types inside persisted records by `dataclasses.fields` and the name `module:qualname`, so each class carries a
//! `__dataclass_fields__` table with the same fields in the same order and keeps the module name the records were written under.

use std::sync::Mutex;

use pyo3::exceptions::{PyAttributeError, PyKeyError, PyRuntimeError, PyTypeError};
use pyo3::prelude::*;
use pyo3::types::{PyDict, PyList, PyString, PyTuple};
use sha2::{Digest, Sha256};

use crate::pyjson;

/// The version of the declaration's form (`format`); a declaration of another version is refused.
pub const RUNTIME_ENV_FORMAT: i64 = 1;
/// How many hex digits a key has.
pub const ENV_KEY_LENGTH: usize = 24;
/// What a task with no revision of its own is placed under: this prefix and the key.
pub const ENV_KEY_PREFIX: &str = "env-";

// ----- the error the checks raise -----------------------------------------------------------------------------------------------------------------

/// `(RuntimeEnvInvalid, InvalidKind)`: the Hy exception class and the enum of its kinds, handed over once by the Hy model module.
static INVALID: Mutex<Option<(Py<PyAny>, Py<PyAny>)>> = Mutex::new(None);

/// Hand over `RuntimeEnvInvalid` and `InvalidKind` (the Hy module defines both right after importing this one).
#[pyfunction]
pub fn set_runtime_env_invalid(error: Bound<'_, PyAny>, kind: Bound<'_, PyAny>) {
    *INVALID.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = Some((error.unbind(), kind.unbind()));
}

/// `RuntimeEnvInvalid(InvalidKind(kind), detail)`.
pub(crate) fn invalid(py: Python<'_>, kind: &str, detail: String) -> PyErr {
    let registered = INVALID.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).as_ref().map(|(error, kinds)| (error.clone_ref(py), kinds.clone_ref(py)));
    let Some((error, kinds)) = registered else {
        return PyRuntimeError::new_err("RuntimeEnvInvalid is not set (import doeff_cluster._shared.intent.runtime_env_model before using the runtime env types)");
    };
    match kinds.bind(py).call1((kind,)).and_then(|kind| error.bind(py).call1((kind, detail))) {
        Ok(value) => PyErr::from_value(value),
        Err(error) => error,
    }
}

// ----- the checks a field has to pass -------------------------------------------------------------------------------------------------------------

fn text(value: &Bound<'_, PyAny>) -> Option<String> {
    value.cast::<PyString>().ok().and_then(|s| s.to_str().ok().map(str::to_string))
}

fn repr_of(value: &Bound<'_, PyAny>) -> PyResult<String> {
    Ok(value.repr()?.to_string())
}

/// `[a-z0-9][a-z0-9._-]*`, the whole text.
pub(crate) fn is_name(name: &str) -> bool {
    let mut chars = name.chars();
    matches!(chars.next(), Some('a'..='z' | '0'..='9')) && chars.all(|c| matches!(c, 'a'..='z' | '0'..='9' | '.' | '_' | '-'))
}

/// 40 lowercase hex digits.
fn is_commit(text: &str) -> bool {
    text.len() == 40 && text.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// 64 lowercase hex digits.
fn is_sha256(text: &str) -> bool {
    text.len() == 64 && text.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// What Python's `str.isspace` takes for white space.
pub(crate) fn is_py_space(c: char) -> bool {
    matches!(c, '\t'..='\r' | '\x1c'..='\x1f' | ' ' | '\u{85}' | '\u{a0}' | '\u{1680}' | '\u{2000}'..='\u{200a}' | '\u{2028}' | '\u{2029}' | '\u{202f}' | '\u{205f}' | '\u{3000}')
}

/// `what` must be a name (`[a-z0-9][a-z0-9._-]*`).
fn check_name(py: Python<'_>, what: &str, name: &Bound<'_, PyAny>) -> PyResult<()> {
    match text(name) {
        Some(s) if is_name(&s) => Ok(()),
        _ => Err(invalid(py, "invalid-name", format!("{what} は英小文字・数字・. _ - の名: {}", repr_of(name)?))),
    }
}

/// A directory inside a repo (`.` is allowed): not absolute, no `..`, no empty part, no `:` and no `,`.
fn is_relative_dir(path: &str) -> bool {
    !(path.is_empty() || path.starts_with('/') || path.contains(':') || path.contains(',') || path.split('/').any(|part| part.is_empty() || part == ".."))
}

fn check_relative(py: Python<'_>, what: &str, path: &Bound<'_, PyAny>) -> PyResult<()> {
    match text(path) {
        Some(s) if is_relative_dir(&s) => Ok(()),
        _ => Err(invalid(py, "bad-path", format!("{what} は repo の中の相対の dir: {}", repr_of(path)?))),
    }
}

/// What the items of a tuple field have to be.
#[derive(Clone, Copy)]
enum Item {
    Str,
    Repo,
    Wheel,
    Var,
    Tool,
}

impl Item {
    fn name(self) -> &'static str {
        match self {
            Item::Str => "str",
            Item::Repo => "RepoCheckout",
            Item::Wheel => "NativeWheel",
            Item::Var => "EnvVar",
            Item::Tool => "ToolRequirement",
        }
    }

    fn holds(self, value: &Bound<'_, PyAny>) -> bool {
        match self {
            Item::Str => value.is_instance_of::<PyString>(),
            Item::Repo => value.is_instance_of::<RepoCheckout>(),
            Item::Wheel => value.is_instance_of::<NativeWheel>(),
            Item::Var => value.is_instance_of::<EnvVar>(),
            Item::Tool => value.is_instance_of::<ToolRequirement>(),
        }
    }
}

/// The items of `value`, a tuple of `item`s (`TypeError` otherwise).
fn tuple_of<'py>(what: &str, value: &Bound<'py, PyAny>, item: Item) -> PyResult<Vec<Bound<'py, PyAny>>> {
    if let Ok(tuple) = value.cast::<PyTuple>() {
        let items: Vec<Bound<'py, PyAny>> = tuple.iter().collect();
        if items.iter().all(|v| item.holds(v)) {
            return Ok(items);
        }
    }
    Err(PyTypeError::new_err(format!("{what} は {} の tuple: {}", item.name(), repr_of(value)?)))
}

fn empty_tuple(py: Python<'_>) -> PyResult<Py<PyAny>> {
    Ok(PyTuple::empty(py).into_any().unbind())
}

fn empty_text(py: Python<'_>) -> PyResult<Py<PyAny>> {
    Ok(PyString::new(py, "").into_any().unbind())
}

/// The default of a field that is absent: `None`.
fn no_value(py: Python<'_>) -> PyResult<Py<PyAny>> {
    Ok(py.None())
}

fn format_one(py: Python<'_>) -> PyResult<Py<PyAny>> {
    Ok(RUNTIME_ENV_FORMAT.into_pyobject(py)?.into_any().unbind())
}

// ----- keyword-only construction, the way a Hy record is made --------------------------------------------------------------------------------------

type Default = fn(Python<'_>) -> PyResult<Py<PyAny>>;

/// `{an}`, `{an} and {an}`, `{an}, {an}, and {an}`: how Python spells a list of names in a missing-argument message.
fn spelled(names: &[String]) -> String {
    let quoted: Vec<String> = names.iter().map(|n| format!("'{n}'")).collect();
    match quoted.len() {
        1 => quoted[0].clone(),
        2 => format!("{} and {}", quoted[0], quoted[1]),
        _ => format!("{}, and {}", quoted[..quoted.len() - 1].join(", "), quoted[quoted.len() - 1]),
    }
}

/// Bind the arguments of a constructor to its fields the way a keyword-only dataclass does, with its messages.
fn bind<'py>(
    class: &str,
    py: Python<'py>,
    args: &Bound<'py, PyTuple>,
    kwargs: Option<&Bound<'py, PyDict>>,
    fields: &[(&str, Option<Default>)],
) -> PyResult<Vec<Bound<'py, PyAny>>> {
    if !args.is_empty() {
        return Err(PyTypeError::new_err(format!("{class}.__init__() takes 1 positional argument but {} were given", args.len() + 1)));
    }
    if let Some(kwargs) = kwargs {
        for key in kwargs.keys() {
            let name = key.str()?.to_string();
            if !fields.iter().any(|(field, _)| *field == name) {
                return Err(PyTypeError::new_err(format!("{class}.__init__() got an unexpected keyword argument '{name}'")));
            }
        }
    }
    let mut values = Vec::with_capacity(fields.len());
    let mut missing: Vec<String> = Vec::new();
    for (field, default) in fields {
        match kwargs.map(|k| k.get_item(field)).transpose()?.flatten() {
            Some(value) => values.push(value),
            None => match default {
                Some(make) => values.push(make(py)?.into_bound(py)),
                None => {
                    missing.push((*field).to_string());
                    values.push(py.None().into_bound(py));
                }
            },
        }
    }
    if !missing.is_empty() {
        let plural = if missing.len() == 1 { "" } else { "s" };
        return Err(PyTypeError::new_err(format!("{class}.__init__() missing {} required keyword-only argument{plural}: {}", missing.len(), spelled(&missing))));
    }
    Ok(values)
}

/// The table `dataclasses.fields()` and `dataclasses.is_dataclass()` read, built by `dataclasses.make_dataclass` so the entries are real `Field` objects.
fn dataclass_table<'py>(py: Python<'py>, name: &str, fields: &[(&str, Option<Default>)]) -> PyResult<Bound<'py, PyDict>> {
    let dataclasses = py.import("dataclasses")?;
    let object = py.import("builtins")?.getattr("object")?;
    let list = PyList::empty(py);
    for (field_name, default) in fields {
        let kwargs = PyDict::new(py);
        if let Some(make) = default {
            kwargs.set_item("default", make(py)?)?;
        }
        let field = dataclasses.call_method("field", (), Some(&kwargs))?;
        list.append((*field_name, &object, field))?;
    }
    let kwargs = PyDict::new(py);
    kwargs.set_item("frozen", true)?;
    kwargs.set_item("kw_only", true)?;
    let made = dataclasses.call_method("make_dataclass", (name, list), Some(&kwargs))?;
    made.getattr("__dataclass_fields__")?.cast_into::<PyDict>().map_err(|_| PyRuntimeError::new_err("__dataclass_fields__ is not a dict"))
}

/// One frozen, keyword-only value type: its fields (held as the Python values they were given, after the checks), `__eq__`, `__hash__`, `__repr__`,
/// `__reduce__` (copy and pickle rebuild it by keyword), `__match_args__` and the `__dataclass_fields__` table.
macro_rules! record {
    ($ty:ident, $name:literal, $module:literal, $validate:path, [$(($field:ident, $default:expr)),+ $(,)?]) => {
        #[pyclass(frozen, name = $name, module = $module)]
        pub struct $ty {
            $(#[pyo3(get)] pub(crate) $field: Py<PyAny>,)+
        }

        impl $ty {
            const FIELDS: &'static [(&'static str, Option<Default>)] = &[$((stringify!($field), $default)),+];

            /// Check the values (in the order of the fields) and make the value.
            pub(crate) fn build<'py>(py: Python<'py>, values: Vec<Bound<'py, PyAny>>) -> PyResult<Bound<'py, Self>> {
                $validate(py, &values)?;
                let mut given = values.into_iter();
                Bound::new(py, Self { $($field: given.next().expect("one value per field").unbind()),+ })
            }

            fn values<'py>(&self, py: Python<'py>) -> Vec<Bound<'py, PyAny>> {
                vec![$(self.$field.bind(py).clone()),+]
            }
        }

        #[pymethods]
        impl $ty {
            #[new]
            #[pyo3(signature = (*args, **kwargs))]
            fn new<'py>(py: Python<'py>, args: &Bound<'py, PyTuple>, kwargs: Option<&Bound<'py, PyDict>>) -> PyResult<Self> {
                let values = bind($name, py, args, kwargs, Self::FIELDS)?;
                $validate(py, &values)?;
                let mut given = values.into_iter();
                Ok(Self { $($field: given.next().expect("one value per field").unbind()),+ })
            }

            fn __eq__(&self, py: Python<'_>, other: &Bound<'_, PyAny>) -> PyResult<Py<PyAny>> {
                let Ok(other) = other.cast::<Self>() else {
                    return Ok(py.NotImplemented());
                };
                let (mine, theirs) = (self.values(py), other.get().values(py));
                for (a, b) in mine.iter().zip(theirs.iter()) {
                    if !a.eq(b)? {
                        return Ok(false.into_pyobject(py)?.to_owned().into_any().unbind());
                    }
                }
                Ok(true.into_pyobject(py)?.to_owned().into_any().unbind())
            }

            fn __hash__(&self, py: Python<'_>) -> PyResult<isize> {
                PyTuple::new(py, self.values(py))?.hash()
            }

            fn __repr__(&self, py: Python<'_>) -> PyResult<String> {
                let mut parts = Vec::new();
                for ((name, _), value) in Self::FIELDS.iter().zip(self.values(py)) {
                    parts.push(format!("{name}={}", value.repr()?));
                }
                Ok(format!("{}({})", $name, parts.join(", ")))
            }

            /// Copy and pickle: rebuild by keyword.
            fn __reduce__<'py>(slf: &Bound<'py, Self>) -> PyResult<(Bound<'py, PyAny>, Bound<'py, PyTuple>)> {
                let py = slf.py();
                let kwargs = PyDict::new(py);
                for ((name, _), value) in Self::FIELDS.iter().zip(slf.get().values(py)) {
                    kwargs.set_item(name, value)?;
                }
                let partial = py.import("functools")?.getattr("partial")?.call((slf.get_type(),), Some(&kwargs))?;
                Ok((partial, PyTuple::empty(py)))
            }

            #[classattr]
            fn __match_args__(py: Python<'_>) -> PyResult<Bound<'_, PyTuple>> {
                PyTuple::new(py, Self::FIELDS.iter().map(|(name, _)| *name))
            }

            #[classattr]
            fn __dataclass_fields__(py: Python<'_>) -> PyResult<Bound<'_, PyDict>> {
                dataclass_table(py, $name, Self::FIELDS)
            }
        }
    };
}

fn accept(_py: Python<'_>, _values: &[Bound<'_, PyAny>]) -> PyResult<()> {
    Ok(())
}

// ----- the types ----------------------------------------------------------------------------------------------------------------------------------

fn check_repo_checkout(py: Python<'_>, v: &[Bound<'_, PyAny>]) -> PyResult<()> {
    let (name, url, commit) = (&v[0], &v[1], &v[2]);
    check_name(py, "repo の名", name)?;
    if !text(url).is_some_and(|u| !u.is_empty() && !u.chars().any(is_py_space)) {
        return Err(invalid(py, "bad-url", format!("repo {} の url: {}", name.str()?, repr_of(url)?)));
    }
    if !text(commit).is_some_and(|c| is_commit(&c)) {
        return Err(invalid(py, "bad-commit", format!("repo {} の commit は 40 桁の sha: {}", name.str()?, repr_of(commit)?)));
    }
    Ok(())
}

record!(RepoCheckout, "RepoCheckout", "doeff_cluster._shared.intent.runtime_env_model", check_repo_checkout, [(name, None), (url, None), (commit, None)]);

fn check_native_wheel(py: Python<'_>, v: &[Bound<'_, PyAny>]) -> PyResult<()> {
    let (package, repo, paths, source_key) = (&v[0], &v[1], &v[2], &v[3]);
    check_name(py, "native の package", package)?;
    if !(source_key.is_none() || text(source_key).is_some_and(|k| is_sha256(&k))) {
        return Err(invalid(py, "bad-sha256", format!("native {} の source_key は None か 16 進 64 桁: {}", package.str()?, repr_of(source_key)?)));
    }
    check_name(py, "native の repo", repo)?;
    let items = tuple_of("NativeWheel.paths", paths, Item::Str)?;
    if items.is_empty() {
        return Err(invalid(py, "empty", format!("native {} の paths が空", package.str()?)));
    }
    for path in &items {
        check_relative(py, &format!("native {} の path", package.str()?), path)?;
    }
    Ok(())
}

// `source_key`: the digest of the wheel's sources, given only for a wheel built from the project's own repo; the dependency key reads it in place of
// that repo's commit. `None` (a wheel of another repo) is left out of the key and the JSON, so such a wheel is keyed and spelled as before the field.
record!(
    NativeWheel, "NativeWheel", "doeff_cluster._shared.intent.runtime_env_model", check_native_wheel,
    [(package, None), (repo, None), (paths, None), (source_key, Some(no_value))]
);

fn check_python_project(py: Python<'_>, v: &[Bound<'_, PyAny>]) -> PyResult<()> {
    let (repo, path, lock, python, groups, native) = (&v[0], &v[1], &v[2], &v[3], &v[4], &v[5]);
    check_name(py, "project の repo", repo)?;
    check_relative(py, "project の path", path)?;
    if !text(lock).is_some_and(|l| is_sha256(&l)) {
        return Err(invalid(py, "bad-sha256", format!("lock の sha256 は 16 進 64 桁: {}", repr_of(lock)?)));
    }
    if !text(python).is_some_and(|p| !p.is_empty()) {
        return Err(invalid(py, "empty", "project の python が空".to_string()));
    }
    for group in tuple_of("PythonProject.groups", groups, Item::Str)? {
        check_name(py, "dependency group", &group)?;
    }
    tuple_of("PythonProject.native", native, Item::Wheel)?;
    Ok(())
}

record!(
    PythonProject, "PythonProject", "doeff_cluster._shared.intent.runtime_env_model", check_python_project,
    [(repo, None), (path, None), (lock_sha256, None), (python, None), (groups, Some(empty_tuple)), (native, Some(empty_tuple))]
);

fn check_tool(py: Python<'_>, v: &[Bound<'_, PyAny>]) -> PyResult<()> {
    check_name(py, "道具の名", &v[0])
}

record!(ToolRequirement, "ToolRequirement", "doeff_cluster._shared.intent.runtime_env_model", check_tool, [(name, None), (version, Some(empty_text))]);

fn check_env_var(py: Python<'_>, v: &[Bound<'_, PyAny>]) -> PyResult<()> {
    let (name, value) = (&v[0], &v[1]);
    if let Some((kind, detail)) = crate::declaration::env_var_name_problem(name)? {
        return Err(invalid(py, kind, detail));
    }
    if !value.is_instance_of::<PyString>() {
        return Err(PyTypeError::new_err(format!("環境変数 {} の値は文字列: {}", name.str()?, repr_of(value)?)));
    }
    Ok(())
}

record!(EnvVar, "EnvVar", "doeff_cluster._shared.intent.runtime_env_model", check_env_var, [(name, None), (value, None)]);

fn check_runtime_env(py: Python<'_>, v: &[Bound<'_, PyAny>]) -> PyResult<()> {
    let (repos, project, import_roots, env_vars, tools, format, entries) = (&v[0], &v[1], &v[2], &v[3], &v[4], &v[5], &v[6]);
    let repos = tuple_of("RuntimeEnv.repos", repos, Item::Repo)?;
    for entry in tuple_of("RuntimeEnv.bytecode-entries", entries, Item::Str)? {
        let entry_text = text(&entry).unwrap_or_default();
        let mut whole = true;
        for part in entry_text.split('.') {
            whole &= PyString::new(py, part).call_method0("isidentifier")?.extract::<bool>()?;
        }
        if !whole {
            return Err(invalid(py, "invalid-name", format!("焼く範囲の入口は module の名(点で区切る): {}", repr_of(&entry)?)));
        }
    }
    let roots = tuple_of("RuntimeEnv.import-roots", import_roots, Item::Str)?;
    let env_vars = tuple_of("RuntimeEnv.env-vars", env_vars, Item::Var)?;
    tuple_of("RuntimeEnv.tools", tools, Item::Tool)?;
    if repos.is_empty() {
        return Err(invalid(py, "empty", "repos が空".to_string()));
    }
    if roots.is_empty() {
        return Err(invalid(py, "empty", "import の根が空".to_string()));
    }
    if !format.rich_compare(RUNTIME_ENV_FORMAT, pyo3::basic::CompareOp::Eq)?.is_truthy()? {
        return Err(invalid(py, "bad-json", format!("宣言の形の版 {} は扱えない(扱える版 = {RUNTIME_ENV_FORMAT})", format.str()?)));
    }
    let mut names: Vec<String> = Vec::new();
    for repo in &repos {
        names.push(repo.cast::<RepoCheckout>()?.get().name.bind(py).str()?.to_string());
    }
    let unique: std::collections::HashSet<&String> = names.iter().collect();
    if names.len() != unique.len() {
        return Err(invalid(py, "duplicate-repo", format!("repo の名が重なる: {}", PyList::new(py, &names)?.str()?)));
    }
    let project = project.cast::<PythonProject>().map_err(|_| PyTypeError::new_err(format!("RuntimeEnv.project は PythonProject: {}", repr_of(project).unwrap_or_default())))?;
    let project = project.get();
    let project_repo = project.repo.bind(py).str()?.to_string();
    let mut wanted = vec![("project".to_string(), project_repo.clone())];
    for wheel in tuple_of("PythonProject.native", project.native.bind(py), Item::Wheel)? {
        let wheel = wheel.cast::<NativeWheel>()?;
        wanted.push((format!("native {}", wheel.get().package.bind(py).str()?), wheel.get().repo.bind(py).str()?.to_string()));
    }
    for (what, repo) in wanted {
        if !names.contains(&repo) {
            return Err(invalid(py, "unknown-repo", format!("{what} の repo {repo} が宣言に無い")));
        }
    }
    for root in &roots {
        let root_text = text(root).unwrap_or_default();
        let (repo, relative) = root_text.split_once('/').unwrap_or((root_text.as_str(), ""));
        if !names.iter().any(|n| n == repo) {
            return Err(invalid(py, "unknown-repo", format!("import の根 {} の repo が宣言に無い", repr_of(root)?)));
        }
        check_relative(py, &format!("import の根 {} の dir", repr_of(root)?), &PyString::new(py, relative).into_any())?;
    }
    let mut var_names: Vec<String> = Vec::new();
    for var in &env_vars {
        var_names.push(var.cast::<EnvVar>()?.get().name.bind(py).str()?.to_string());
    }
    let unique: std::collections::HashSet<&String> = var_names.iter().collect();
    if var_names.len() != unique.len() {
        return Err(invalid(py, "invalid-name", format!("環境変数の名が重なる: {}", PyList::new(py, &var_names)?.str()?)));
    }
    Ok(())
}

record!(
    RuntimeEnv, "RuntimeEnv", "doeff_cluster._shared.intent.runtime_env_model", check_runtime_env,
    [(repos, None), (project, None), (import_roots, None), (env_vars, Some(empty_tuple)), (tools, Some(empty_tuple)), (format, Some(format_one)),
     (bytecode_entries, Some(empty_tuple))]
);

// A path on this machine (a url git reads as local).
record!(LocalPath, "LocalPath", "doeff_cluster._shared.intent.runtime_env_model", accept, [(path, None)]);

// A repo on the network: the host in lower case, the owner (the path before the name, no leading or trailing `/`, or empty) and the name (the last part of
// the path, no `.git`).
record!(RemoteRepo, "RemoteRepo", "doeff_cluster._shared.intent.runtime_env_model", accept, [(host, None), (owner, None), (name, None)]);

// Where a job runs from: `revision` (the declared one, or `env-<key>` for a task with none), `runtime_env` (the declaration's JSON text, normalized) and
// `env_key` (the root's key); the last two are `None` for a job with no runtime environment.
record!(EnvPlacement, "EnvPlacement", "doeff_cluster._worker.protocol.declared", accept, [(revision, None), (runtime_env, None), (env_key, None)]);

// ----- the key -------------------------------------------------------------------------------------------------------------------------------------

fn strings_of<'py>(py: Python<'py>, value: &Bound<'py, PyAny>) -> PyResult<Bound<'py, PyList>> {
    let tuple = value.cast::<PyTuple>()?;
    PyList::new(py, tuple.iter())
}

fn record_dict<'py>(py: Python<'py>, items: Vec<(&str, Bound<'py, PyAny>)>) -> PyResult<Bound<'py, PyDict>> {
    let dict = PyDict::new(py);
    for (key, value) in items {
        dict.set_item(key, value)?;
    }
    Ok(dict)
}

/// The material a key is made of: what decides what is in the root, and the platform.
fn key_material<'py>(py: Python<'py>, env: &RuntimeEnv, platform: &str) -> PyResult<Bound<'py, PyDict>> {
    let repos = PyList::empty(py);
    for repo in env.repos.bind(py).cast::<PyTuple>()?.iter() {
        let repo = repo.cast::<RepoCheckout>()?.get();
        repos.append(record_dict(py, vec![("name", repo.name.bind(py).clone()), ("url", repo.url.bind(py).clone()), ("commit", repo.commit.bind(py).clone())])?)?;
    }
    let project = env.project.bind(py).cast::<PythonProject>()?.get();
    let native = PyList::empty(py);
    for wheel in project.native.bind(py).cast::<PyTuple>()?.iter() {
        let wheel = wheel.cast::<NativeWheel>()?.get();
        let mut fields =
            vec![("package", wheel.package.bind(py).clone()), ("repo", wheel.repo.bind(py).clone()), ("paths", strings_of(py, wheel.paths.bind(py))?.into_any())];
        if !wheel.source_key.bind(py).is_none() {
            fields.push(("sourceKey", wheel.source_key.bind(py).clone()));
        }
        native.append(record_dict(py, fields)?)?;
    }
    let project_dict = record_dict(
        py,
        vec![
            ("repo", project.repo.bind(py).clone()),
            ("path", project.path.bind(py).clone()),
            ("lockSha256", project.lock_sha256.bind(py).clone()),
            ("python", project.python.bind(py).clone()),
            ("groups", strings_of(py, project.groups.bind(py))?.into_any()),
            ("native", native.into_any()),
        ],
    )?;
    record_dict(
        py,
        vec![
            ("format", env.format.bind(py).clone()),
            ("platform", PyString::new(py, platform).into_any()),
            ("repos", repos.into_any()),
            ("project", project_dict.into_any()),
            ("importRoots", strings_of(py, env.import_roots.bind(py))?.into_any()),
        ],
    )
}

/// The first [`ENV_KEY_LENGTH`] hex digits of the sha256 of the compact JSON of the material, keys sorted.
fn material_digest(material: &Bound<'_, PyDict>) -> PyResult<String> {
    let text = pyjson::dumps(&pyjson::from_py(material.as_any())?, true, false);
    let digest = Sha256::digest(text.as_bytes());
    Ok(digest.iter().map(|byte| format!("{byte:02x}")).collect::<String>()[..ENV_KEY_LENGTH].to_string())
}

/// The key of a declaration on a platform (the one place it is defined).
#[pyfunction]
pub fn env_key(py: Python<'_>, env: &Bound<'_, RuntimeEnv>, platform: &str) -> PyResult<String> {
    material_digest(&key_material(py, env.get(), platform)?)
}

/// The key of what the venv holds: the key's material without the commit of the project's own repo (that commit changes the source tree and the bytecode
/// only), unless a native wheel is built from that repo with no `source_key` (then the wheel changes with the commit). A wheel of that repo with a
/// `source_key` keeps its key in the material, so the venv changes with the wheel's sources and not with the commit. Two declarations that differ only in
/// that commit share it.
#[pyfunction]
pub fn dependency_key(py: Python<'_>, env: &Bound<'_, RuntimeEnv>, platform: &str) -> PyResult<String> {
    let env = env.get();
    let material = key_material(py, env, platform)?;
    let project = env.project.bind(py).cast::<PythonProject>()?.get();
    let mut own_repo = true;
    for wheel in project.native.bind(py).cast::<PyTuple>()?.iter() {
        let wheel = wheel.cast::<NativeWheel>()?.get();
        if wheel.repo.bind(py).eq(project.repo.bind(py))? && wheel.source_key.bind(py).is_none() {
            own_repo = false;
        }
    }
    let repos = PyList::empty(py);
    for repo in material.as_any().get_item("repos")?.cast::<PyList>()?.iter() {
        if own_repo && repo.get_item("name")?.eq(project.repo.bind(py))? {
            repos.append(record_dict(py, vec![("name", repo.get_item("name")?), ("url", repo.get_item("url")?)])?)?;
        } else {
            repos.append(repo)?;
        }
    }
    material.set_item("repos", repos)?;
    material.set_item("part", "dependencies")?;
    material_digest(&material)
}

// ----- the wire form ------------------------------------------------------------------------------------------------------------------------------

/// The declaration as the JSON value a request body and a child's `DOEFF_RUNTIME_ENV` carry.
#[pyfunction]
pub fn runtime_env_to_json<'py>(py: Python<'py>, env: &Bound<'py, RuntimeEnv>) -> PyResult<Bound<'py, PyDict>> {
    let env = env.get();
    let material = key_material(py, env, "")?;
    material.del_item("platform")?;
    let vars = PyList::empty(py);
    for var in env.env_vars.bind(py).cast::<PyTuple>()?.iter() {
        let var = var.cast::<EnvVar>()?.get();
        vars.append(record_dict(py, vec![("name", var.name.bind(py).clone()), ("value", var.value.bind(py).clone())])?)?;
    }
    let tools = PyList::empty(py);
    for tool in env.tools.bind(py).cast::<PyTuple>()?.iter() {
        let tool = tool.cast::<ToolRequirement>()?.get();
        tools.append(record_dict(py, vec![("name", tool.name.bind(py).clone()), ("version", tool.version.bind(py).clone())])?)?;
    }
    material.set_item("envVars", vars)?;
    material.set_item("tools", tools)?;
    if !env.bytecode_entries.bind(py).cast::<PyTuple>()?.is_empty() {
        material.set_item("bytecodeEntries", strings_of(py, env.bytecode_entries.bind(py))?)?;
    }
    Ok(material)
}

/// `tuple(items)`, with Python's own error for something that is not iterable.
fn tuple_from<'py>(py: Python<'py>, value: &Bound<'py, PyAny>) -> PyResult<Bound<'py, PyTuple>> {
    let mut items = Vec::new();
    for item in value.try_iter()? {
        items.push(item?);
    }
    PyTuple::new(py, items)
}

fn list_default<'py>(py: Python<'py>, value: &Bound<'py, PyAny>, key: &str) -> PyResult<Bound<'py, PyAny>> {
    value.call_method1("get", (key, PyList::empty(py)))
}

/// Read the JSON in the order the Hy code read it (an error is the one Python raises where the Hy code read).
fn read_env<'py>(py: Python<'py>, value: &Bound<'py, PyAny>) -> PyResult<Bound<'py, RuntimeEnv>> {
    let project = value.get_item("project")?;
    let mut repos = Vec::new();
    for repo in value.get_item("repos")?.try_iter()? {
        let repo = repo?;
        let (name, url, commit) = (repo.get_item("name")?, repo.get_item("url")?, repo.get_item("commit")?);
        repos.push(RepoCheckout::build(py, vec![name, url, commit])?.into_any());
    }
    let repos = PyTuple::new(py, repos)?;
    let (repo, path, lock, python) = (project.get_item("repo")?, project.get_item("path")?, project.get_item("lockSha256")?, project.get_item("python")?);
    let groups = tuple_from(py, &list_default(py, &project, "groups")?)?;
    let mut wheels = Vec::new();
    for wheel in list_default(py, &project, "native")?.try_iter()? {
        let wheel = wheel?;
        let (package, repo, paths) = (wheel.get_item("package")?, wheel.get_item("repo")?, tuple_from(py, &wheel.get_item("paths")?)?);
        let source_key = wheel.call_method1("get", ("sourceKey", no_value(py)?))?;
        wheels.push(NativeWheel::build(py, vec![package, repo, paths.into_any(), source_key])?.into_any());
    }
    let project = PythonProject::build(py, vec![repo, path, lock, python, groups.into_any(), PyTuple::new(py, wheels)?.into_any()])?;
    let import_roots = tuple_from(py, &value.get_item("importRoots")?)?;
    let mut vars = Vec::new();
    for var in list_default(py, value, "envVars")?.try_iter()? {
        let var = var?;
        let (name, var_value) = (var.get_item("name")?, var.get_item("value")?);
        vars.push(EnvVar::build(py, vec![name, var_value])?.into_any());
    }
    let mut tools = Vec::new();
    for tool in list_default(py, value, "tools")?.try_iter()? {
        let tool = tool?;
        let (name, version) = (tool.get_item("name")?, tool.call_method1("get", ("version", ""))?);
        tools.push(ToolRequirement::build(py, vec![name, version])?.into_any());
    }
    let format = value.call_method1("get", ("format", RUNTIME_ENV_FORMAT))?;
    let entries = tuple_from(py, &list_default(py, value, "bytecodeEntries")?)?;
    RuntimeEnv::build(
        py,
        vec![repos.into_any(), project.into_any(), import_roots.into_any(), PyTuple::new(py, vars)?.into_any(), PyTuple::new(py, tools)?.into_any(), format, entries.into_any()],
    )
}

/// The declaration a JSON value (the runtimeEnv of a request) describes. A JSON of the wrong shape is `RuntimeEnvInvalid` (bad-json); a declaration that
/// is wrong is refused by the types' checks.
#[pyfunction]
pub fn runtime_env_of_json<'py>(py: Python<'py>, value: &Bound<'py, PyAny>) -> PyResult<Bound<'py, RuntimeEnv>> {
    match read_env(py, value) {
        Err(error) if error.is_instance_of::<PyKeyError>(py) || error.is_instance_of::<PyTypeError>(py) || error.is_instance_of::<PyAttributeError>(py) => {
            let class = error.get_type(py).name()?;
            let message = error.value(py).str()?;
            Err(invalid(py, "bad-json", format!("宣言の JSON の形が違う: {class}: {message}")))
        }
        other => other,
    }
}

// ----- the identity of a repo ----------------------------------------------------------------------------------------------------------------------

/// What a url names, read once: `Local(url)` or `Remote(host, owner, name)` (the host not yet lower-cased).
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Located<'a> {
    Local(&'a str),
    Remote { host: &'a str, owner: &'a str, name: &'a str },
}

/// A url is a local path when git reads it so: it starts with `file://`, or has no `:`, or its first `/` comes before its first `:`. Otherwise it is
/// `scheme://[user@]host[:port]/owner/name` or the scp form `[user@]host:owner/name`.
pub(crate) fn locate(url: &str) -> Located<'_> {
    let colon = url.find(':');
    let slash = url.find('/');
    let local = url.starts_with("file://") || colon.is_none() || matches!((slash, colon), (Some(s), Some(c)) if s < c);
    let Some(colon) = colon.filter(|_| !local) else {
        return Located::Local(url);
    };
    let url_form = url[colon..].starts_with("://");
    let after = if url_form { &url[colon + 3..] } else { &url[colon + 1..] };
    let authority = if url_form { after.split_once('/').map_or(after, |(a, _)| a) } else { &url[..colon] };
    let path = if url_form { after.split_once('/').map_or("", |(_, p)| p) } else { after };
    let host = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
    let host = host.split_once(':').map_or(host, |(h, _)| h);
    let stripped = path.trim_matches('/');
    let stripped = stripped.strip_suffix(".git").unwrap_or(stripped);
    let (owner, name) = stripped.rsplit_once('/').unwrap_or(("", stripped));
    Located::Remote { host, owner: owner.trim_matches('/'), name }
}

/// The identity of the repo a url names: `LocalPath` (the url as written) or `RemoteRepo`, so https, `git@host:` and `ssh://` spellings of one repo are
/// equal.
#[pyfunction]
pub fn url_location<'py>(py: Python<'py>, url: &str) -> PyResult<Bound<'py, PyAny>> {
    match locate(url) {
        Located::Local(path) => Ok(LocalPath::build(py, vec![PyString::new(py, path).into_any()])?.into_any()),
        Located::Remote { host, owner, name } => {
            let host = PyString::new(py, host).call_method0("lower")?;
            Ok(RemoteRepo::build(py, vec![host, PyString::new(py, owner).into_any(), PyString::new(py, name).into_any()])?.into_any())
        }
    }
}

fn location_of<'py>(py: Python<'py>, url: &Bound<'py, PyAny>) -> PyResult<Bound<'py, PyAny>> {
    let Some(url) = text(url) else {
        return Err(PyTypeError::new_err(format!("url must be str, not {}", url.get_type().name()?)));
    };
    url_location(py, &url)
}

/// What decides whether two declared repos are the same tree: the name and the identity of the url (not the commit). A finished root's tree is copied
/// into a new root for the repos that have the same material.
#[pyfunction]
pub fn repo_source_material<'py>(py: Python<'py>, repo: &Bound<'py, RepoCheckout>) -> PyResult<Bound<'py, PyDict>> {
    let repo = repo.get();
    let location = location_of(py, repo.url.bind(py))?;
    let located = if let Ok(local) = location.cast::<LocalPath>() {
        record_dict(py, vec![("local", local.get().path.bind(py).clone())])?
    } else {
        let remote = location.cast::<RemoteRepo>()?.get();
        record_dict(py, vec![("host", remote.host.bind(py).clone()), ("owner", remote.owner.bind(py).clone()), ("name", remote.name.bind(py).clone())])?
    };
    record_dict(py, vec![("name", repo.name.bind(py).clone()), ("location", located.into_any())])
}

/// The name of the project a declaration's JSON names — the identity of the project's repo url and the project's path (`host/owner/name:path`, or
/// `<local path>:path`) — so a root of the same project is found whatever way its url was spelled.
#[pyfunction]
pub fn declared_project(py: Python<'_>, declared: &Bound<'_, PyAny>) -> PyResult<String> {
    let project = declared.get_item("project")?;
    let mut url: Bound<'_, PyAny> = PyString::new(py, "").into_any();
    for repo in declared.get_item("repos")?.try_iter()? {
        let repo = repo?;
        if repo.get_item("name")?.eq(project.get_item("repo")?)? {
            url = repo.get_item("url")?;
            break;
        }
    }
    let location = location_of(py, &url)?;
    let named = if let Ok(local) = location.cast::<LocalPath>() {
        local.get().path.bind(py).str()?.to_string()
    } else {
        let remote = location.cast::<RemoteRepo>()?.get();
        let mut parts = Vec::new();
        for part in [&remote.host, &remote.owner, &remote.name] {
            let part = part.bind(py).str()?.to_string();
            if !part.is_empty() {
                parts.push(part);
            }
        }
        parts.join("/")
    };
    Ok(format!("{named}:{}", project.get_item("path")?.str()?))
}

// ----- the rest ------------------------------------------------------------------------------------------------------------------------------------

/// `"<repo>/<relative dir>"` of an import root → `(repo, relative dir)`.
#[pyfunction]
pub fn root_split(root: &str) -> (String, String) {
    let (repo, relative) = root.split_once('/').unwrap_or((root, ""));
    (repo.to_string(), relative.to_string())
}

/// The name of this machine's platform, a fact of the process that does not change (`linux-x86_64`): the native wheels and the venv of a root differ by it.
#[pyfunction]
pub fn current_platform(py: Python<'_>) -> PyResult<String> {
    let platform = py.import("platform")?;
    let system: String = platform.call_method0("system")?.call_method0("lower")?.extract()?;
    let machine: String = platform.call_method0("machine")?.call_method0("lower")?.extract()?;
    Ok(format!("{system}-{machine}"))
}

/// Where a job runs from: for a job with a `runtimeEnv` in its row, the root's key (on this machine's platform) is the root's place, and a task with no
/// revision is placed under `env-<key>`; the declared revision is kept as it is (the coordinator computes the version and the fingerprint from the same
/// row). A row with none keeps its revision (an empty one when there is none — the job's own check names the missing revision).
#[pyfunction]
pub fn env_placement<'py>(py: Python<'py>, declared: &Bound<'py, PyAny>, revision: &Bound<'py, PyAny>) -> PyResult<Bound<'py, EnvPlacement>> {
    let revision_or = |fallback: Bound<'py, PyAny>| -> PyResult<Bound<'py, PyAny>> { if revision.is_truthy()? { Ok(revision.clone()) } else { Ok(fallback) } };
    if declared.is_none() {
        return EnvPlacement::build(py, vec![revision_or(PyString::new(py, "").into_any())?, py.None().into_bound(py), py.None().into_bound(py)]);
    }
    let env = runtime_env_of_json(py, declared)?;
    let key = env_key(py, &env, &current_platform(py)?)?;
    let normalized = pyjson::dumps(&pyjson::from_py(declared)?, true, true);
    EnvPlacement::build(
        py,
        vec![revision_or(PyString::new(py, &format!("{ENV_KEY_PREFIX}{key}")).into_any())?, PyString::new(py, &normalized).into_any(), PyString::new(py, &key).into_any()],
    )
}

pub(crate) fn add_to(m: &Bound<'_, PyModule>) -> PyResult<()> {
    m.add_function(wrap_pyfunction!(set_runtime_env_invalid, m)?)?;
    m.add_function(wrap_pyfunction!(env_key, m)?)?;
    m.add_function(wrap_pyfunction!(dependency_key, m)?)?;
    m.add_function(wrap_pyfunction!(runtime_env_to_json, m)?)?;
    m.add_function(wrap_pyfunction!(runtime_env_of_json, m)?)?;
    m.add_function(wrap_pyfunction!(url_location, m)?)?;
    m.add_function(wrap_pyfunction!(repo_source_material, m)?)?;
    m.add_function(wrap_pyfunction!(declared_project, m)?)?;
    m.add_function(wrap_pyfunction!(root_split, m)?)?;
    m.add_function(wrap_pyfunction!(current_platform, m)?)?;
    m.add_function(wrap_pyfunction!(env_placement, m)?)?;
    m.add_class::<RepoCheckout>()?;
    m.add_class::<NativeWheel>()?;
    m.add_class::<PythonProject>()?;
    m.add_class::<ToolRequirement>()?;
    m.add_class::<EnvVar>()?;
    m.add_class::<RuntimeEnv>()?;
    m.add_class::<LocalPath>()?;
    m.add_class::<RemoteRepo>()?;
    m.add_class::<EnvPlacement>()?;
    m.add("RUNTIME_ENV_FORMAT", RUNTIME_ENV_FORMAT)?;
    m.add("ENV_KEY_LENGTH", ENV_KEY_LENGTH)?;
    m.add("ENV_KEY_PREFIX", ENV_KEY_PREFIX)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_is_lower_case_letters_digits_dot_underscore_and_dash() {
        assert!(is_name("app"));
        assert!(is_name("a.b_c-d"));
        assert!(is_name("0x"));
        assert!(!is_name(""));
        assert!(!is_name("A"));
        assert!(!is_name("-a"));
        assert!(!is_name(".a"));
        assert!(!is_name("a b"));
    }

    #[test]
    fn a_relative_dir_has_no_empty_part_dotdot_colon_or_comma() {
        assert!(is_relative_dir("."));
        assert!(is_relative_dir("native/core"));
        assert!(!is_relative_dir(""));
        assert!(!is_relative_dir("/abs"));
        assert!(!is_relative_dir("a/../b"));
        assert!(!is_relative_dir("a//b"));
        assert!(!is_relative_dir("a/"));
        assert!(!is_relative_dir("a:b"));
        assert!(!is_relative_dir("a,b"));
    }

    #[test]
    fn a_commit_is_forty_lower_case_hex_digits_and_a_lock_sha_is_sixty_four() {
        assert!(is_commit(&"a".repeat(40)));
        assert!(!is_commit(&"A".repeat(40)));
        assert!(!is_commit(&"a".repeat(39)));
        assert!(is_sha256(&"0".repeat(64)));
        assert!(!is_sha256(&"0".repeat(63)));
    }

    #[test]
    fn urls_that_name_the_same_repo_are_read_to_the_same_identity() {
        let remote = Located::Remote { host: "github.com", owner: "Owner", name: "Name" };
        assert_eq!(locate("https://github.com/Owner/Name.git"), remote);
        assert_eq!(locate("git@github.com:Owner/Name.git"), remote);
        assert_eq!(locate("ssh://git@github.com/Owner/Name"), remote);
        assert_eq!(locate("ssh://git@github.com:2222/Owner/Name/"), remote);
    }

    #[test]
    fn a_url_with_no_colon_or_a_slash_before_it_or_a_file_scheme_is_a_local_path() {
        assert_eq!(locate("/local/path/repo"), Located::Local("/local/path/repo"));
        assert_eq!(locate("./rel:path"), Located::Local("./rel:path"));
        assert_eq!(locate("file:///a/b"), Located::Local("file:///a/b"));
        assert_eq!(locate("plain"), Located::Local("plain"));
    }

    #[test]
    fn the_scp_form_with_no_owner_has_an_empty_owner() {
        assert_eq!(locate("git@host:name.git"), Located::Remote { host: "host", owner: "", name: "name" });
    }

    #[test]
    fn a_root_splits_at_its_first_slash() {
        assert_eq!(root_split("app/sub/dir"), ("app".to_string(), "sub/dir".to_string()));
        assert_eq!(root_split("app"), ("app".to_string(), String::new()));
    }
}
