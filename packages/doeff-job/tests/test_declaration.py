"""The declaration reading of doeff_job: a row of the declaration (JSON) into a JobSpec, and the reasons a row is refused.

The Hy reading this replaced is held to the same answers by doeff-agent-tools (its tests replay what the Hy reading answered). Here the parts that do not
depend on the refusal wording are checked against Python itself: the JSON spelling against `json.dumps`, the hashes against hashlib, the pairs against `sorted`.
"""
import copy
import hashlib
import json

import doeff_job
import pytest
from doeff_job import (
    BinarySpec,
    JobSpec,
    declared_runtime_env,
    environ_pairs,
    environ_refusal,
    identity_hash,
    spec_of_declaration,
    task_environ_refusal,
)


class BodyInvalid(ValueError):
    """Stands in for doeff_cluster's BodyInvalid."""


class Handover:
    """Stands in for doeff_cluster's JobHandover."""


doeff_job.set_default_handover(Handover())
doeff_job.set_body_invalid(BodyInvalid)

SHA = "a" * 64
BIN_SHA = "b" * 64
REF = "registry.example/jobs"
PROGRAM_ROW = {
    "name": "svc",
    "revision": "rev1",
    "run": {"kind": "service", "program": SHA, "identity": {"function": "m:f", "args": [1]}, "versions": {"doeff": "1.0"}},
    "environ": {"B": "2", "A": "1"},
}
BINARY_ROW = {
    "name": "tool",
    "revision": "rev1",
    "needs": ["binary-job"],
    "content": "sha256:" + BIN_SHA,
    "run": {"kind": "binary", "binary": {"source": "oci", "ref": REF, "sha256": BIN_SHA}, "args": ["--port", "80"]},
    "environ": {"A": "1"},
}


def row(base: dict, **changes: object) -> dict:
    made = copy.deepcopy(base)
    for key, value in changes.items():
        if value is ...:
            made.pop(key, None)
        else:
            made[key] = value
    return made


def run_of(base: dict, **changes: object) -> dict:
    made = copy.deepcopy(base)
    for key, value in changes.items():
        if value is ...:
            made["run"].pop(key, None)
        else:
            made["run"][key] = value
    return made


def refusal(made: dict) -> str:
    with pytest.raises(BodyInvalid) as caught:
        spec_of_declaration(made)
    return str(caught.value)


# ----- a Program job ---------------------------------------------------------------------------------------------------------------------------------


def test_a_program_row_becomes_the_spec_a_worker_starts() -> None:
    spec = spec_of_declaration(PROGRAM_ROW)
    assert isinstance(spec, JobSpec)
    assert spec.name == "svc" and spec.revision == "rev1" and spec.program == SHA
    assert spec.entry == "doeff_cluster.worker.entry.job_entry"
    assert spec.args[:2] == ("service", "--identity") and spec.args[2] == identity_hash(PROGRAM_ROW["run"])
    assert spec.environ == (("A", "1"), ("B", "2")) and spec.versions == (("doeff", "1.0"),)
    assert spec.binary is None and spec.runtime_env is None and spec.handoff is False and spec.cold_start is False and spec.warm_floor == ()


def test_the_optional_fields_of_a_program_row_reach_the_spec() -> None:
    made = row(
        PROGRAM_ROW,
        runtimeEnv={"b": 1, "a": [True, None]},
        content="sha256:k",
        update="handoff",
        readiness={"retiredSeconds": 60, "retiredLimit": 3},
        cpuShare="share",
        coldStart=True,
        warmFloor=["x.y"],
    )
    spec = spec_of_declaration(made)
    assert spec.runtime_env == '{"a": [true, null], "b": 1}' and spec.content == "sha256:k"
    assert spec.handoff is True and spec.retired_ms == 60000 and spec.retired_limit == 3
    assert spec.cpu_share == "share" and spec.cold_start is True and spec.warm_floor == ("x.y",)
    assert spec_of_declaration(row(PROGRAM_ROW, coldStart=1)).cold_start is False


def test_the_retired_limits_are_read_only_for_a_handoff_job() -> None:
    spec = spec_of_declaration(row(PROGRAM_ROW, readiness={"retiredSeconds": 60, "retiredLimit": 3}))
    assert spec.retired_ms is None and spec.retired_limit is None


@pytest.mark.parametrize(
    "made",
    [
        row(PROGRAM_ROW, name=...),
        row(PROGRAM_ROW, name=""),
        row(PROGRAM_ROW, revision=...),
        row(PROGRAM_ROW, revision=""),
        row(PROGRAM_ROW, run=None),
        row(PROGRAM_ROW, run="service"),
        run_of(PROGRAM_ROW, kind="job"),
        run_of(PROGRAM_ROW, kind=...),
        run_of(PROGRAM_ROW, factory="x"),
        row(PROGRAM_ROW, requires={"a": "b"}),
        row(PROGRAM_ROW, baseFrom="x"),
        run_of(PROGRAM_ROW, program="abc"),
        run_of(PROGRAM_ROW, identity=...),
        run_of(PROGRAM_ROW, versions=["a"]),
        row(PROGRAM_ROW, environ=["A"]),
        row(PROGRAM_ROW, environ={"PATH": "x"}),
        row(PROGRAM_ROW, content="a b"),
    ],
)
def test_a_row_that_cannot_be_accepted_is_a_body_invalid(made: dict) -> None:
    assert refusal(made)


def test_the_environ_may_not_repeat_a_name_the_runtime_env_sets() -> None:
    made = row(PROGRAM_ROW, runtimeEnv={"envVars": [{"name": "A", "value": "1"}]}, environ={"A": "2", "Z": "1"})
    assert "['A']" in refusal(made)
    assert environ_refusal({"A": "1", "B": "2"}, ["B", "C"]) is not None
    assert environ_refusal({"A": "1"}, ["B"]) is None


def test_a_row_the_type_checker_never_sees_fails_like_python() -> None:
    with pytest.raises(KeyError):
        spec_of_declaration(row(PROGRAM_ROW, runtimeEnv={"envVars": [{"value": "1"}]}))


# ----- a binary job ----------------------------------------------------------------------------------------------------------------------------------


def test_a_binary_row_becomes_a_spec_with_the_executable_and_its_argv() -> None:
    spec = spec_of_declaration(BINARY_ROW)
    assert spec.binary == BinarySpec("oci", REF, BIN_SHA)
    assert spec.entry == "binary" and spec.args == ("--port", "80") and spec.program is None and spec.versions is None
    assert spec.content == "sha256:" + BIN_SHA and spec.runtime_env is None and spec.environ == (("A", "1"),)


def test_a_binary_row_without_args_has_an_empty_argv() -> None:
    assert spec_of_declaration(run_of(BINARY_ROW, args=...)).args == ()


def test_the_executable_changes_the_fingerprint_and_a_repeat_does_not() -> None:
    one = spec_of_declaration(BINARY_ROW)
    other = spec_of_declaration(run_of(row(BINARY_ROW, content="sha256:" + "c" * 64), binary={"source": "oci", "ref": REF, "sha256": "c" * 64}))
    assert one.fingerprint != other.fingerprint
    assert spec_of_declaration(BINARY_ROW).fingerprint == one.fingerprint
    assert spec_of_declaration(row(BINARY_ROW, revision="rev2")).fingerprint == one.fingerprint


BINARY_REFUSALS = {
    "runtime env": row(BINARY_ROW, runtimeEnv={"repos": []}),
    "program": run_of(BINARY_ROW, program=SHA),
    "binary missing": run_of(BINARY_ROW, binary=...),
    "binary not an object": run_of(BINARY_ROW, binary="oci"),
    "source missing": run_of(BINARY_ROW, binary={"ref": "r", "sha256": BIN_SHA}),
    "source other": run_of(BINARY_ROW, binary={"source": "http", "ref": "r", "sha256": BIN_SHA}),
    "ref missing": run_of(BINARY_ROW, binary={"source": "oci", "sha256": BIN_SHA}),
    "ref empty": run_of(BINARY_ROW, binary={"source": "oci", "ref": "", "sha256": BIN_SHA}),
    "sha256 missing": run_of(BINARY_ROW, binary={"source": "oci", "ref": "r"}),
    "sha256 short": run_of(BINARY_ROW, binary={"source": "oci", "ref": "r", "sha256": "abc"}),
    "sha256 upper": run_of(BINARY_ROW, binary={"source": "oci", "ref": "r", "sha256": "B" * 64}),
    "args not a list": run_of(BINARY_ROW, args="--port"),
    "args not strings": run_of(BINARY_ROW, args=["--port", 80]),
    "content missing": row(BINARY_ROW, content=...),
    "content other": row(BINARY_ROW, content="sha256:" + "c" * 64),
    "needs missing": row(BINARY_ROW, needs=...),
    "needs without the capability": row(BINARY_ROW, needs=["pool-x"]),
    "environ not an object": row(BINARY_ROW, environ=["A"]),
    "environ reserved": row(BINARY_ROW, environ={"PATH": "x"}),
    "old form": run_of(BINARY_ROW, factory="x"),
    "requires": row(BINARY_ROW, requires={"a": "b"}),
}


@pytest.mark.parametrize("label", sorted(BINARY_REFUSALS))
def test_a_binary_row_is_refused_when_the_executable_is_not_written_whole(label: str) -> None:
    assert refusal(BINARY_REFUSALS[label])


def test_the_refusals_name_the_field_that_is_wrong() -> None:
    assert "run.binary.ref" in refusal(BINARY_REFUSALS["ref missing"])
    assert "run.binary.sha256" in refusal(BINARY_REFUSALS["sha256 missing"])
    assert "run.binary.source" in refusal(BINARY_REFUSALS["source other"])
    assert "binary-job" in refusal(BINARY_REFUSALS["needs missing"])
    assert "run.args" in refusal(BINARY_REFUSALS["args not strings"])
    assert "runtimeEnv" in refusal(BINARY_REFUSALS["runtime env"])


def test_a_program_row_keeps_the_fingerprint_a_spec_without_a_binary_has() -> None:
    expected = JobSpec(
        "svc", "doeff_cluster.worker.entry.job_entry", ("service", "--identity", identity_hash(PROGRAM_ROW["run"])), "rev1",
        runtime_env=None, environ=(("A", "1"), ("B", "2")), program=SHA, versions=(("doeff", "1.0"),),
    )
    assert spec_of_declaration(PROGRAM_ROW).fingerprint == expected.fingerprint


# ----- the helpers the reading shares ----------------------------------------------------------------------------------------------------------------

VALUES = [
    None,
    True,
    0,
    -7,
    12345678901234567890,
    1.5,
    1e22,
    1e-7,
    100.0,
    float("inf"),
    float("-inf"),
    "é\n\t\"\\\u0001\u007f",
    "",
    [],
    {},
    [1, [2, [3, None]], {"b": 1, "a": {"y": 2, "x": [True]}}],
    {"é": 1, "B": 2, "z": 3, "": 4},
    ("a", "b"),
]


@pytest.mark.parametrize("value", VALUES, ids=repr)
def test_the_runtime_env_text_is_what_json_dumps_wrote(value: object) -> None:
    assert declared_runtime_env({"runtimeEnv": value}) == (None if value is None else json.dumps(value, sort_keys=True, ensure_ascii=False))


def test_the_runtime_env_text_of_a_value_json_cannot_hold_is_a_type_error() -> None:
    with pytest.raises(TypeError):
        declared_runtime_env({"runtimeEnv": {"a": object()}})
    with pytest.raises(TypeError):
        declared_runtime_env({"runtimeEnv": {1: "a"}})
    assert declared_runtime_env({}) is None


@pytest.mark.parametrize("value", VALUES, ids=repr)
def test_the_identity_hash_is_the_sha256_of_the_compact_json(value: object) -> None:
    run = {"identity": {"function": "m", "args": value}, "versions": {"d": "1"}}
    text = json.dumps({"identity": run["identity"], "versions": run["versions"]}, sort_keys=True, ensure_ascii=False, separators=(",", ":"))
    assert identity_hash(run) == hashlib.sha256(text.encode("utf-8")).hexdigest()[:16]


def test_the_identity_hash_reads_missing_versions_as_empty_and_null_as_null() -> None:
    run = {"identity": {"function": "m"}}
    empty = json.dumps({"identity": run["identity"], "versions": {}}, sort_keys=True, ensure_ascii=False, separators=(",", ":"))
    null = json.dumps({"identity": run["identity"], "versions": None}, sort_keys=True, ensure_ascii=False, separators=(",", ":"))
    assert identity_hash(run) == hashlib.sha256(empty.encode()).hexdigest()[:16]
    assert identity_hash({**run, "versions": None}) == hashlib.sha256(null.encode()).hexdigest()[:16]
    with pytest.raises(KeyError):
        identity_hash({"versions": {}})


def test_environ_pairs_is_the_sorted_tuple_of_pairs() -> None:
    assert environ_pairs({"B": "2", "A": "1", "é": "3"}) == (("A", "1"), ("B", "2"), ("é", "3"))
    assert environ_pairs({}) == ()


def test_a_task_environ_follows_the_same_rule_as_a_row() -> None:
    assert task_environ_refusal(None, None) is None
    assert task_environ_refusal({"A": "1"}, {"envVars": [{"name": "A"}]}) is not None
    assert task_environ_refusal({"A": "1"}, {"envVars": [{"name": "B"}, "x"]}) is None
    assert task_environ_refusal(["A"], None) is not None
    assert task_environ_refusal({"PATH": "x"}, {}) is not None
    with pytest.raises(TypeError):
        task_environ_refusal({"A": "1"}, {"envVars": None})


@pytest.mark.parametrize(
    ("name", "kind"),
    [
        ("OK_NAME", None),
        ("a", "invalid-name"),
        ("", "invalid-name"),
        ("1A", "invalid-name"),
        ("A\n", "invalid-name"),
        (5, "invalid-name"),
        ("PATH", "reserved-env-var"),
        ("PYTHON_X", "reserved-env-var"),
        ("DOEFF_X", "reserved-env-var"),
        ("X_TOKEN", "secret-env-var"),
        ("X_PASSWORD", "secret-env-var"),
        ("X_TOKEN_FILE", None),
        ("X_KEY_DIR", None),
        ("X_SECRET_PATH", None),
    ],
)
def test_the_name_of_a_child_environment_variable(name: object, kind: str | None) -> None:
    problem = doeff_job.env_var_name_problem(name)
    assert (problem[0] if problem else None) == kind


def test_the_content_key_rule() -> None:
    for good in (None, "a", "a.b:c_d-e", "x" * 128):
        assert doeff_job.content_refusal(good) is None
    for bad in ("", "a b", "é", 5, "x" * 129, ["a"], True):
        assert doeff_job.content_refusal(bad) is not None


def test_the_retired_limits_of_a_readiness() -> None:
    assert doeff_job.retired_lifetime_ms(None) is None and doeff_job.retired_lifetime_ms({"windowSeconds": 10}) is None
    assert doeff_job.retired_lifetime_ms({"retiredSeconds": 60}) == 60000 and doeff_job.retired_lifetime_ms({"retiredSeconds": 1.5}) == 1500
    assert doeff_job.retired_limit_of(None) is None and doeff_job.retired_limit_of({"retiredLimit": 6}) == 6


def test_the_text_map_rule() -> None:
    assert doeff_job.is_text_map({}) and doeff_job.is_text_map({"a": "b"})
    assert not doeff_job.is_text_map({"a": 1}) and not doeff_job.is_text_map(["a"]) and not doeff_job.is_text_map(None)


def test_the_optional_text_field_refuses_another_type_as_a_body_invalid() -> None:
    assert doeff_job.optional_text_field(None, "pin") is None and doeff_job.optional_text_field("x", "pin") == "x"
    with pytest.raises(BodyInvalid):
        doeff_job.optional_text_field(5, "pin")
