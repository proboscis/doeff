"""The service-building rules of doeff_job: how a job written in a system is checked and turned into the row the coordinator is sent.

The Hy code this replaced is held to the same answers by a recording made before the move: `fixtures/service_build_rules_golden.json` (what each rule
answered for a list of inputs, the refusal texts whole). doeff-agent-tools holds the other recording (the rows `system-declaration` built for every system
agora-controllers declares) and replays it against `declaration_rows`. The tests below replay the first, build rows of their own, and check the binary row,
which the Hy code never built.
"""
import json
import math
from pathlib import Path

import doeff_job
import pytest
from _stand_ins import BodyInvalid  # noqa: F401  (importing it registers the stand-ins once)
from doeff_job import binary_declaration_row, declaration_rows, job_check, spec_of_declaration

FIXTURES = Path(__file__).parent / "fixtures"




def decode(value):
    if isinstance(value, dict) and set(value) == {"type", "items"}:
        items = [decode(v) for v in value["items"]]
        return {"set": set, "frozenset": frozenset, "tuple": tuple}[value["type"]](items)
    if isinstance(value, dict) and set(value) == {"float"}:
        return float(value["float"])
    if isinstance(value, dict):
        return {k: decode(v) for k, v in value.items()}
    if isinstance(value, list):
        return [decode(v) for v in value]
    return value


def encode(value):
    if isinstance(value, (set, frozenset)):
        return {"type": type(value).__name__, "items": sorted(value, key=repr)}
    if isinstance(value, tuple):
        return {"type": "tuple", "items": [encode(v) for v in value]}
    if isinstance(value, dict):
        return {k: encode(v) for k, v in value.items()}
    if isinstance(value, list):
        return [encode(v) for v in value]
    if isinstance(value, float) and not math.isfinite(value):
        return {"float": repr(value)}
    return value


RULES = [case for case in json.loads((FIXTURES / "service_build_rules_golden.json").read_text(encoding="utf-8"))]


@pytest.mark.parametrize("case", [pytest.param(c, id=f"{i}:{c['fn']}") for i, c in enumerate(RULES)])
def test_a_rule_answers_what_the_hy_rule_answered(case: dict) -> None:
    function = getattr(doeff_job, case["fn"].replace("-", "_"))
    try:
        value = function(*[decode(a) for a in case["args"]])
    except BaseException as error:  # noqa: BLE001
        got = {"raised": [type(error).__name__, str(error)]}
    else:
        got = {"ok": encode(value), "type": type(value).__name__}
    assert got == case["result"]


# ----- job_check ---------------------------------------------------------------------------------------------------------------------------------------

JOB = dict(
    name="j", replicas=1, update="recreate", peak_mib=200, settle_mib=100, single_host=None, idle_budget=None, cpu_share=None, cold_start=False, warm_floor=(),
    schedule_problem=None, needs=["net"], environ={"A": "1"}, filled=frozenset(), readiness=None,
)


def checked(**changes):
    return job_check(**{**JOB, **changes})


def test_a_job_that_is_whole_gives_back_its_capabilities_environ_and_filled_names() -> None:
    caps, environ, filled = checked(needs=["b", "a", "a"], filled=frozenset({"A"}), environ={"A": ""})
    assert caps == ("a", "b")
    assert environ == {"A": ""}
    assert filled == frozenset({"A"})


def test_a_job_with_no_environ_gets_an_empty_one_and_no_needs_is_refused() -> None:
    assert checked(environ=None)[1] == {}
    with pytest.raises(ValueError, match="needs"):
        checked(needs=None)


@pytest.mark.parametrize(
    "changes, field",
    [
        ({"replicas": 2}, ":replicas"),
        ({"update": "rolling"}, ":update"),
        ({"peak_mib": -1}, ":peak-mib"),
        ({"single_host": " "}, ":single-host"),
        ({"idle_budget": {"cpuCores": 1}}, ":idle-budget"),
        ({"schedule_problem": "cron is wrong"}, ":schedule"),
        ({"cpu_share": "Bad Name"}, ":cpu-share"),
        ({"warm_floor": ("m",), "cold_start": True}, ":warm-floor"),
        ({"environ": {"A": "1"}, "filled": frozenset({"Z"})}, "'Z'"),
        ({"readiness": {"windowSeconds": "W"}}, ":readiness"),
    ],
)
def test_a_job_field_that_cannot_be_accepted_is_refused_with_the_job_and_the_field(changes: dict, field: str) -> None:
    with pytest.raises(ValueError) as refused:
        checked(**changes)
    assert "job j" in refused.value.args[0]
    assert field in refused.value.args[0]


def test_the_first_field_that_cannot_be_accepted_is_the_one_named() -> None:
    with pytest.raises(ValueError, match=":replicas"):
        checked(replicas=5, update="rolling", peak_mib=-1)


# ----- the rows of a system ----------------------------------------------------------------------------------------------------------------------------

SHA = "a" * 64
BIN_SHA = "b" * 64
REF = "registry.example/jobs"


def written(**changes):
    return {
        "name": "svc", "needs": ["net", "cluster-net"], "replicas": 1, "readiness": None, "update": "recreate", "environ": {"A": "1"}, "peakMiB": 200,
        "settleMiB": 100, "singleHost": None, "idleBudget": None, "cpuShare": None, "coldStart": False, "warmFloor": (), "schedule": None, "program": SHA,
        "identity": {"function": "m:f"}, "describe": "m:f()", **changes,
    }


def rows_of(jobs, contents=None, overlay=None, runtime_env=None, declared_vars=()):
    return declaration_rows("sys", jobs, "rev1", {"doeff": "x"}, overlay or {}, contents or {}, runtime_env, list(declared_vars))


def test_a_row_carries_the_fields_in_the_order_the_coordinator_reads_them() -> None:
    row = rows_of([written(singleHost="one disk", cpuShare="slow", coldStart=True, warmFloor=("m",), update="handoff", readiness={"windowSeconds": "W", "retiredSeconds": 60})],
                  contents={"svc": "sha256:abc"}, overlay={"svc": {"A": "2", "W": "30"}}, runtime_env='{"envVars": []}')[0]
    assert list(row) == ["name", "revision", "needs", "replicas", "run", "environ", "peakMiB", "settleMiB", "singleHost", "cpuShare", "coldStart", "warmFloor", "readiness", "update", "content", "runtimeEnv"]
    assert row["needs"] == ["cluster-net", "net"]
    assert row["environ"] == {"A": "2", "W": "30"}
    assert row["readiness"] == {"windowSeconds": 30, "retiredSeconds": 60}
    assert row["run"] == {"kind": "service", "program": SHA, "identity": {"function": "m:f"}, "versions": {"doeff": "x"}, "describe": "m:f()"}


def test_a_row_leaves_out_what_the_job_does_not_write() -> None:
    row = rows_of([written()])[0]
    assert set(row) == {"name", "revision", "needs", "replicas", "run", "environ", "peakMiB", "settleMiB"}


def test_a_content_key_for_a_job_the_system_does_not_have_is_refused() -> None:
    with pytest.raises(ValueError, match="sys"):
        rows_of([written()], contents={"other": "sha256:abc"})


def test_a_content_key_that_is_not_spelled_as_one_is_refused_with_the_job() -> None:
    with pytest.raises(ValueError, match="job svc"):
        rows_of([written()], contents={"svc": "no spaces allowed"})


def test_a_name_set_by_both_the_job_and_the_runtime_environment_is_refused() -> None:
    with pytest.raises(ValueError, match="job svc"):
        rows_of([written()], runtime_env="{}", declared_vars=["A"])


def test_a_readiness_that_names_a_missing_environment_variable_is_refused() -> None:
    with pytest.raises(ValueError, match="job svc"):
        rows_of([written(readiness={"windowSeconds": "W"})])


# ----- the row of a binary job -------------------------------------------------------------------------------------------------------------------------

BINARY = dict(name="tool", revision="rev1", needs=["binary-job", "net"], replicas=1, reference=REF, sha256=BIN_SHA, args=["--once"], environ={"A": "1"}, peak_mib=100, settle_mib=50)


def binary(**changes):
    return binary_declaration_row(*[{**BINARY, **changes}[k] for k in BINARY])


def test_a_binary_row_is_one_the_declaration_reading_accepts() -> None:
    row = binary()
    spec = spec_of_declaration(row)
    assert spec.binary.ref == REF
    assert spec.binary.sha256 == BIN_SHA
    assert spec.args == ("--once",)
    assert row["content"] == f"sha256:{BIN_SHA}"
    assert row["run"] == {"kind": "binary", "binary": {"source": "oci", "ref": REF, "sha256": BIN_SHA}, "args": ["--once"]}


def test_a_binary_job_with_no_arguments_writes_an_empty_list_and_nothing_is_filled_in_for_it() -> None:
    assert binary(args=[])["run"]["args"] == []
    with pytest.raises(ValueError, match="args"):
        binary(args=None)


@pytest.mark.parametrize("field", ["reference", "sha256", "args"])
def test_a_missing_executable_value_is_refused_and_named_not_filled_in(field: str) -> None:
    with pytest.raises(ValueError) as refused:
        binary(**{field: None})
    assert "job tool" in refused.value.args[0]
    assert {"reference": "ref", "sha256": "sha256", "args": "args"}[field] in refused.value.args[0]


@pytest.mark.parametrize(
    "changes, fragment",
    [
        ({"sha256": "xyz"}, "run.binary.sha256"),
        ({"sha256": "B" * 64}, "run.binary.sha256"),
        ({"reference": ""}, "run.binary.ref"),
        ({"args": "--once"}, "run.args"),
        ({"args": ["--once", 3]}, "run.args"),
        ({"needs": ["net"]}, "binary-job"),
        ({"environ": {"PATH": "/x"}}, "PATH"),
    ],
)
def test_an_ill_formed_executable_value_is_refused_by_the_same_rule_the_reading_uses(changes: dict, fragment: str) -> None:
    with pytest.raises(ValueError) as refused:
        binary(**changes)
    assert fragment in str(refused.value)


def test_a_binary_job_takes_the_fields_a_service_job_takes() -> None:
    row = binary(replicas=0)
    assert row["replicas"] == 0
    with pytest.raises(ValueError, match=":replicas"):
        binary(replicas=2)
