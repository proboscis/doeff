"""The runtime environment types and rules of doeff_job: what a task or a job declares to run in, its checks, its key and its JSON.

The Hy code this replaced is held to the same answers by a recording made before the move: `fixtures/runtime_env_golden.json` (what each type's constructor,
`env_key`, `dependency_key`, the JSON both ways, `url_location`, `declared_project`, `repo_source_material`, `root_split` and `env_placement` answered for a
list of inputs; a refusal's text is compared whole). The tests below replay it, and check what the recording cannot say: the values are frozen,
equal by their fields, copy and pickle, and carry the table `dataclasses.fields` reads.
"""
import copy
import dataclasses
import json
import pickle
from pathlib import Path

import doeff_job
import pytest
from _stand_ins import InvalidKind, RuntimeEnvInvalid

GOLDEN = json.loads((Path(__file__).parent / "fixtures" / "runtime_env_golden.json").read_text(encoding="utf-8"))
RECORDED_PLATFORM = GOLDEN["platform"]
CASES = GOLDEN["cases"]

TYPE_NAMES = ["RepoCheckout", "NativeWheel", "PythonProject", "ToolRequirement", "EnvVar", "RuntimeEnv", "LocalPath", "RemoteRepo"]


def build(spec):
    if isinstance(spec, dict) and "$make" in spec:
        cls = getattr(doeff_job, spec["$make"])
        return cls(*[build(a) for a in spec.get("args", [])], **{k: build(v) for k, v in spec.get("kwargs", {}).items()})
    if isinstance(spec, dict) and "$t" in spec:
        return tuple(build(v) for v in spec["$t"])
    if isinstance(spec, dict) and "$fs" in spec:
        return frozenset(build(v) for v in spec["$fs"])
    if isinstance(spec, dict):
        return {k: build(v) for k, v in spec.items()}
    if isinstance(spec, list):
        return [build(v) for v in spec]
    return spec


def encode(value):
    if dataclasses.is_dataclass(value) and not isinstance(value, type):
        return {"$c": type(value).__name__, "f": {f.name: encode(getattr(value, f.name)) for f in dataclasses.fields(value)}}
    if isinstance(value, tuple):
        return {"$t": [encode(v) for v in value]}
    if isinstance(value, frozenset):
        return {"$fs": sorted((encode(v) for v in value), key=json.dumps)}
    if isinstance(value, list):
        return [encode(v) for v in value]
    if isinstance(value, dict):
        return {k: encode(v) for k, v in value.items()}
    return value


FUNCTIONS = {
    "construct": lambda value: value,
    "runtime_env_to_json": doeff_job.runtime_env_to_json,
    "runtime_env_of_json": doeff_job.runtime_env_of_json,
    "env_key": doeff_job.env_key,
    "dependency_key": doeff_job.dependency_key,
    "url_location": doeff_job.url_location,
    "repo_source_material": doeff_job.repo_source_material,
    "declared_project": doeff_job.declared_project,
    "root_split": doeff_job.root_split,
    "env_placement": doeff_job.env_placement,
}

# Where the Hy code stumbled on a value of the wrong type with an error of Python's own (an attribute a str does not have — in the JSON reading, that error
# wrapped as bad-json), the Rust types name the wrong type with a TypeError or the refusal the check meant; the recording says which cases those are.
ACCIDENTAL = {"AttributeError", "AssertionError"}


def outcome(case):
    function = FUNCTIONS[case["fn"]]
    try:
        value = function(*[build(a) for a in case["args"]])
    except BaseException as error:  # noqa: BLE001
        kind = getattr(error, "kind", None)
        return {"raised": [type(error).__name__, str(error), kind.value if isinstance(kind, InvalidKind) else None]}
    return {"ok": encode(value)}


def runs_on_the_recorded_platform(case) -> bool:
    return case["fn"] != "env_placement" or doeff_job.current_platform() == RECORDED_PLATFORM


@pytest.mark.parametrize("case", [pytest.param(c, id=f"{i}:{c['fn']}") for i, c in enumerate(c for c in CASES if c["fn"] != "current_platform")])
def test_a_value_is_made_or_refused_as_the_hy_code_did(case: dict) -> None:
    if not runs_on_the_recorded_platform(case):
        pytest.skip("the key of a placement is spelled with this machine's platform")
    got = outcome(case)
    expected = case["result"]
    if "raised" in expected and (expected["raised"][0] in ACCIDENTAL or "AttributeError:" in expected["raised"][1]):
        assert "raised" in got and got["raised"][0] in {"TypeError", "RuntimeEnvInvalid"}, got
        return
    assert got == expected, json.dumps({"case": case["fn"], "got": got, "expected": expected}, ensure_ascii=False)[:600]
    if "ok" in got:
        assert json.dumps(got["ok"]) == json.dumps(expected["ok"]), "the keys come out in the order the Hy code wrote them"


def test_the_recording_covers_every_type_and_every_function_and_the_kinds_of_refusal() -> None:
    functions = {c["fn"] for c in CASES}
    assert functions >= set(FUNCTIONS) | {"current_platform"}
    assert len(CASES) >= 500
    raised = {c["result"]["raised"][2] for c in CASES if "raised" in c["result"] and c["result"]["raised"][0] == "RuntimeEnvInvalid"}
    assert len(raised) >= 8
    made = {c["args"][0]["$make"] for c in CASES if c["fn"] == "construct" and isinstance(c["args"][0], dict) and "$make" in c["args"][0]}
    assert made >= set(TYPE_NAMES)


def test_the_name_of_this_platform_is_the_system_and_the_machine_in_lower_case() -> None:
    import platform

    assert doeff_job.current_platform() == f"{platform.system().lower()}-{platform.machine().lower()}"
    recorded = next(c for c in CASES if c["fn"] == "current_platform")["result"]["ok"]
    assert recorded == RECORDED_PLATFORM


def test_the_constants_are_the_ones_the_keys_were_made_with() -> None:
    assert doeff_job.RUNTIME_ENV_FORMAT == 1
    assert doeff_job.ENV_KEY_LENGTH == 24
    assert doeff_job.ENV_KEY_PREFIX == "env-"


# ----- what a value is -------------------------------------------------------------------------------------------------------------------------------

SHA = "a" * 40
LOCK = "b" * 64


def an_env(**changes):
    values = {
        "repos": (doeff_job.RepoCheckout(name="app", url="ssh://git@host/app.git", commit=SHA), doeff_job.RepoCheckout(name="lib", url="https://h/o/lib.git", commit="c" * 40)),
        "project": doeff_job.PythonProject(
            repo="app", path=".", lock_sha256=LOCK, python="3.14", native=(doeff_job.NativeWheel(package="lib-native", repo="lib", paths=("native/core",)),)
        ),
        "import_roots": ("app/.",),
        **changes,
    }
    return doeff_job.RuntimeEnv(**values)


def test_a_value_is_frozen_and_equal_to_another_with_the_same_fields() -> None:
    a, b = an_env(), an_env()
    assert a == b
    assert hash(a) == hash(b)
    assert a != an_env(import_roots=("lib/native",))
    assert a.repos[0] == doeff_job.RepoCheckout(name="app", url="ssh://git@host/app.git", commit=SHA)
    assert a.repos[0] != "app"
    with pytest.raises(AttributeError):
        a.format = 2  # type: ignore[misc]


def test_a_value_copies_and_pickles_by_its_fields() -> None:
    env = an_env(env_vars=(doeff_job.EnvVar(name="A", value="1"),), tools=(doeff_job.ToolRequirement(name="git", version=">=2"),), bytecode_entries=("pkg.mod",))
    assert copy.copy(env) == env
    assert copy.deepcopy(env) == env
    assert pickle.loads(pickle.dumps(env)) == env


def test_a_value_has_the_table_dataclasses_reads_in_the_order_of_the_fields() -> None:
    assert [f.name for f in dataclasses.fields(an_env())] == ["repos", "project", "import_roots", "env_vars", "tools", "format", "bytecode_entries"]
    assert [f.name for f in dataclasses.fields(doeff_job.PythonProject)] == ["repo", "path", "lock_sha256", "python", "groups", "native"]
    assert dataclasses.is_dataclass(doeff_job.RepoCheckout)
    assert dataclasses.replace(an_env(), import_roots=("lib/native",)).import_roots == ("lib/native",)
    assert doeff_job.RepoCheckout.__match_args__ == ("name", "url", "commit")


def test_a_value_is_spelled_with_its_fields_by_name() -> None:
    assert repr(doeff_job.EnvVar(name="A", value="1")) == "EnvVar(name='A', value='1')"


def test_the_fields_are_taken_by_keyword_only_and_a_missing_or_unknown_one_is_named() -> None:
    with pytest.raises(TypeError, match=r"takes 1 positional argument but 3 were given"):
        doeff_job.EnvVar("A", "1")
    with pytest.raises(TypeError, match=r"missing 2 required keyword-only arguments: 'url' and 'commit'"):
        doeff_job.RepoCheckout(name="app")
    with pytest.raises(TypeError, match=r"unexpected keyword argument 'extra'"):
        doeff_job.EnvVar(name="A", value="1", extra=1)


def test_a_refusal_carries_its_kind() -> None:
    with pytest.raises(RuntimeEnvInvalid) as refused:
        doeff_job.RepoCheckout(name="App", url="u", commit=SHA)
    assert refused.value.kind is InvalidKind.INVALID_NAME


def test_the_key_does_not_read_what_does_not_decide_the_root() -> None:
    plain = an_env()
    with_vars = an_env(env_vars=(doeff_job.EnvVar(name="A", value="1"),), tools=(doeff_job.ToolRequirement(name="git"),), bytecode_entries=("pkg",))
    assert doeff_job.env_key(plain, "linux-x86_64") == doeff_job.env_key(with_vars, "linux-x86_64")
    assert doeff_job.env_key(plain, "linux-x86_64") != doeff_job.env_key(plain, "darwin-arm64")
    assert len(doeff_job.env_key(plain, "linux-x86_64")) == doeff_job.ENV_KEY_LENGTH


def test_the_dependency_key_ignores_the_commit_of_the_projects_own_repo_unless_a_wheel_is_built_from_it() -> None:
    def with_app_commit(commit: str, native_repo: str):
        project = doeff_job.PythonProject(
            repo="app", path=".", lock_sha256=LOCK, python="3.14", native=(doeff_job.NativeWheel(package="w", repo=native_repo, paths=("n",)),)
        )
        repos = (doeff_job.RepoCheckout(name="app", url="u", commit=commit), doeff_job.RepoCheckout(name="lib", url="v", commit="c" * 40))
        return doeff_job.RuntimeEnv(repos=repos, project=project, import_roots=("app/.",))

    assert doeff_job.dependency_key(with_app_commit(SHA, "lib"), "p") == doeff_job.dependency_key(with_app_commit("d" * 40, "lib"), "p")
    assert doeff_job.dependency_key(with_app_commit(SHA, "app"), "p") != doeff_job.dependency_key(with_app_commit("d" * 40, "app"), "p")
    assert doeff_job.dependency_key(with_app_commit(SHA, "lib"), "p") != doeff_job.env_key(with_app_commit(SHA, "lib"), "p")


def test_the_json_goes_out_and_comes_back_as_the_same_declaration() -> None:
    env = an_env(env_vars=(doeff_job.EnvVar(name="A", value="é"),), tools=(doeff_job.ToolRequirement(name="git", version=">=2"),), bytecode_entries=("pkg.mod",))
    assert doeff_job.runtime_env_of_json(doeff_job.runtime_env_to_json(env)) == env
    assert list(doeff_job.runtime_env_to_json(an_env())) == ["format", "repos", "project", "importRoots", "envVars", "tools"]


def test_two_spellings_of_one_repo_are_one_identity() -> None:
    assert doeff_job.url_location("https://GitHub.com/o/n.git") == doeff_job.url_location("git@github.com:o/n")
    assert doeff_job.url_location("/a/b") == doeff_job.LocalPath(path="/a/b")


def test_the_dependency_key_reads_the_source_key_of_a_wheel_built_from_the_projects_own_repo_instead_of_its_commit() -> None:
    def declared(commit: str, source_key: str | None):
        wheel = doeff_job.NativeWheel(package="w", repo="app", paths=("n",), source_key=source_key)
        project = doeff_job.PythonProject(repo="app", path=".", lock_sha256=LOCK, python="3.14", native=(wheel,))
        repos = (doeff_job.RepoCheckout(name="app", url="u", commit=commit), doeff_job.RepoCheckout(name="lib", url="v", commit="c" * 40))
        return doeff_job.RuntimeEnv(repos=repos, project=project, import_roots=("app/.",))

    one, other = "1" * 64, "2" * 64
    assert doeff_job.dependency_key(declared(SHA, one), "p") == doeff_job.dependency_key(declared("d" * 40, one), "p")
    assert doeff_job.dependency_key(declared(SHA, one), "p") != doeff_job.dependency_key(declared(SHA, other), "p")
    assert doeff_job.env_key(declared(SHA, one), "p") != doeff_job.env_key(declared("d" * 40, one), "p")
    assert doeff_job.dependency_key(declared(SHA, None), "p") != doeff_job.dependency_key(declared("d" * 40, None), "p")
    assert doeff_job.runtime_env_of_json(doeff_job.runtime_env_to_json(declared(SHA, one))) == declared(SHA, one)
    assert doeff_job.runtime_env_to_json(declared(SHA, one))["project"]["native"][0]["sourceKey"] == one


def test_a_wheel_with_no_source_key_is_spelled_and_keyed_as_before() -> None:
    plain = doeff_job.NativeWheel(package="lib-native", repo="lib", paths=("native/core",))
    assert plain.source_key is None
    assert doeff_job.runtime_env_to_json(an_env())["project"]["native"] == [{"package": "lib-native", "repo": "lib", "paths": ["native/core"]}]
    assert doeff_job.env_key(an_env(), "linux-x86_64") == "f394d97f13171295c9314fef"  # the key before source_key was added
    assert doeff_job.dependency_key(an_env(), "linux-x86_64") == "06e5820b170175e0b99e33dd"
