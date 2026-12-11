"""The wire form of a job declaration: JobSpec -> the heartbeat reply's job row (spec_json) and back (declared_job_spec), and the two refusals."""
import json
from types import SimpleNamespace

import pytest
from _stand_ins import HandoverState, JobHandover
from doeff_job import (
    BinarySpec,
    DeclaredReplyMalformed,
    JobSpec,
    cpu_share_refusal,
    declared_job_spec,
    spec_json,
    warm_floor_refusal,
)


def spec(**fields: object) -> JobSpec:
    return JobSpec("svc", "doeff_cluster._worker.entry.job_entry", ("service", "--x"), "rev1", **({"peak_mib": 200} | fields))  # type: ignore[arg-type]


def dumped(row: dict) -> str:
    return json.dumps(row, ensure_ascii=False, separators=(",", ":"))


# ---- spec_json: the row's bytes ------------------------------------------------------------------------------------------------------------------


def test_a_plain_job_row_has_the_five_fields_and_the_peak_and_nothing_else() -> None:
    assert dumped(spec_json(spec())) == '{"name":"svc","entry":"doeff_cluster._worker.entry.job_entry","args":["service","--x"],"revision":"rev1","once":false,"peakMiB":200}'


def test_every_optional_field_is_written_in_a_fixed_order_when_the_job_has_it() -> None:
    full = spec(
        program="sha-p", versions=(("doeff", "1"),), environ=(("A", "1"),), content="sha256:k", placement=3,
        runtime_env='{"k":1}', handoff=True, ready_instance="w-1", retired_ms=5, retired_limit=2, retired_held=("g1",),
        elder_runs=True, keep_when_cut_off=True, cpu_share="small", cold_start=True, warm_floor=("doeff",), hold_version=True,
    )
    assert dumped(spec_json(full, True)) == (
        '{"name":"svc","entry":"doeff_cluster._worker.entry.job_entry","args":["service","--x"],"revision":"rev1","once":false,'
        '"program":"sha-p","versions":{"doeff":"1"},"environ":{"A":"1"},"content":"sha256:k","placement":3,"runtimeEnv":{"k":1},'
        '"handoff":true,"readyInstance":"w-1","holdVersion":true,"elderRuns":true,"retiredMs":5,"retiredLimit":2,"retiredHeld":["g1"],'
        '"keepWhenCutOff":true,"peakMiB":200,"cpuShare":"small","coldStart":true,"warmFloor":["doeff"]}'
    )


def test_a_binary_is_written_last_as_source_ref_and_sha256_and_a_job_without_one_has_no_such_field() -> None:
    assert "binary" not in spec_json(spec())
    row = spec_json(spec(binary=BinarySpec("oci", "reg.example/t:1", "ab" * 32)))
    assert dumped(row).endswith('"peakMiB":200,"binary":{"source":"oci","ref":"reg.example/t:1","sha256":"' + "ab" * 32 + '"}}')


def test_handover_is_one_field_for_a_worker_that_declared_it_and_the_older_pair_for_one_that_did_not() -> None:
    def with_handover(state: HandoverState, by: str | None) -> JobSpec:
        return spec(handoff=True, handover=JobHandover(state, by))

    owned = with_handover(HandoverState.OWNED, None)
    assert "handover" not in spec_json(owned, True) and "supersededBy" not in spec_json(owned, False)
    handed = with_handover(HandoverState.HANDED, "new")
    assert spec_json(handed, True)["handover"] == {"state": "handed", "by": "new"}
    assert spec_json(handed, False)["supersededBy"] == "generation:new" and "handover" not in spec_json(handed, False)
    assert spec_json(with_handover(HandoverState.HANDED, None), False)["supersededBy"] == "generation:"
    succeeded = with_handover(HandoverState.SUCCEEDED, "w-2")
    assert spec_json(succeeded, True)["handover"] == {"state": "succeeded", "by": "w-2"}
    assert spec_json(succeeded, False)["supersededBy"] == "w-2"
    assert "supersededBy" not in spec_json(with_handover(HandoverState.SUCCEEDED, None), False)
    abandoned = with_handover(HandoverState.ABANDONED, None)
    assert spec_json(abandoned, True)["handover"] == {"state": "abandoned"}
    assert spec_json(abandoned, False)["handoffAbandoned"] is True
    # a job that does not hand over carries none of them, whatever its handover says
    assert "handover" not in spec_json(spec(handover=JobHandover(HandoverState.HANDED, "x")), True)


def test_a_runtime_env_is_written_as_the_object_its_text_holds() -> None:
    assert spec_json(spec(runtime_env='{"b":1,"a":[2]}'))["runtimeEnv"] == {"b": 1, "a": [2]}
    assert list(spec_json(spec(runtime_env='{"b":1,"a":[2]}'))["runtimeEnv"]) == ["b", "a"]


def test_the_retired_marks_belong_to_a_job_that_hands_over() -> None:
    plain = spec_json(spec(retired_ms=5, retired_limit=2, retired_held=("g",), hold_version=True))
    assert not {"retiredMs", "retiredLimit", "retiredHeld", "holdVersion"} & set(plain)
    handing = spec_json(spec(handoff=True, retired_ms=5, retired_limit=2, retired_held=("g",), hold_version=True))
    assert {"retiredMs", "retiredLimit", "retiredHeld", "holdVersion"} <= set(handing)


# ---- declared_job_spec: row -> JobSpec ---------------------------------------------------------------------------------------------------------


def row(**changes: object) -> dict:
    return {"name": "svc", "entry": "m.e", "args": ["a"], "revision": "r", "peakMiB": 100} | changes


def test_a_row_reads_back_into_the_spec_it_was_written_from() -> None:
    full = spec(
        program="sha-p", versions=(("doeff", "1"),), environ=(("A", "1"),), content="sha256:k", placement=3, handoff=True,
        ready_instance="w-1", retired_ms=5, retired_limit=2, retired_held=("g1",), elder_runs=True, keep_when_cut_off=True,
        cpu_share="small", warm_floor=("doeff",), handover=JobHandover(HandoverState.HANDED, "new"),
        binary=BinarySpec("oci", "reg/t:1", "cd" * 32),
    )
    wire = spec_json(full, True)
    placed = SimpleNamespace(revision="rev1", runtime_env=None, env_key=None)
    read = declared_job_spec(wire, False, placed)
    for field in ("name", "entry", "args", "revision", "once", "placement", "handoff", "ready_instance", "handover", "retired_ms", "retired_limit",
                  "retired_held", "elder_runs", "program", "versions", "environ", "keep_when_cut_off", "content", "peak_mib", "cpu_share",
                  "cold_start", "warm_floor", "binary"):
        assert getattr(read, field) == getattr(full, field), field
    assert dumped(spec_json(read, True)) == dumped(wire)


def test_a_row_without_a_binary_has_none() -> None:
    assert declared_job_spec(row(), False).binary is None


def test_a_row_with_a_binary_reads_it_and_a_broken_one_is_malformed() -> None:
    read = declared_job_spec(row(binary={"source": "oci", "ref": "r", "sha256": "s"}), False)
    assert read.binary == BinarySpec("oci", "r", "s")
    for broken in ("x", {"source": "oci", "ref": "r"}, {"source": "http", "ref": "r", "sha256": "s"}, {"source": "oci", "ref": "", "sha256": "s"}):
        with pytest.raises(DeclaredReplyMalformed):
            declared_job_spec(row(binary=broken), False)


def test_the_older_coordinators_fields_read_into_the_same_typestate() -> None:
    assert declared_job_spec(row(handoffAbandoned=True), False).handover == JobHandover(HandoverState.ABANDONED)
    assert declared_job_spec(row(supersededBy="generation:g"), False).handover == JobHandover(HandoverState.HANDED, "g")
    assert declared_job_spec(row(supersededBy="w-2"), False).handover == JobHandover(HandoverState.SUCCEEDED, "w-2")
    assert declared_job_spec(row(), False).handover == JobHandover()
    assert declared_job_spec(row(handover={"state": "succeeded", "by": "w-9"}), False).handover == JobHandover(HandoverState.SUCCEEDED, "w-9")


def test_a_handover_that_cannot_be_read_is_malformed() -> None:
    with pytest.raises(DeclaredReplyMalformed, match="handover.state"):
        declared_job_spec(row(handover={"state": "bogus"}), False)
    with pytest.raises(DeclaredReplyMalformed, match="not an object"):
        declared_job_spec(row(handover="x"), False)


def test_a_program_row_needs_versions_and_every_row_needs_a_peak() -> None:
    with pytest.raises(DeclaredReplyMalformed, match="versions"):
        declared_job_spec(row(program="sha"), False)
    assert declared_job_spec(row(program="sha", versions={"doeff": "1", "a": "0"}), False).versions == (("a", "0"), ("doeff", "1"))
    for peak in (None, -1, 1.5, "7", True):
        with pytest.raises(DeclaredReplyMalformed, match="peakMiB"):
            declared_job_spec(row(peakMiB=peak), False)
    without = {key: value for key, value in row().items() if key != "peakMiB"}
    with pytest.raises(DeclaredReplyMalformed, match="peakMiB"):
        declared_job_spec(without, False)
    assert declared_job_spec(row(peakMiB=0), False).peak_mib == 0


def test_draining_holds_the_version_and_the_marks_are_strictly_true() -> None:
    assert declared_job_spec(row(), True).hold_version is True
    assert declared_job_spec(row(), False).hold_version is False
    assert declared_job_spec(row(holdVersion=True), False).hold_version is True
    assert declared_job_spec(row(holdVersion=1, keepWhenCutOff="yes", coldStart=1), False).hold_version is False
    assert declared_job_spec(row(keepWhenCutOff=1), False).keep_when_cut_off is False
    assert declared_job_spec(row(keepWhenCutOff=True), False).keep_when_cut_off is True


def test_a_cpu_share_that_breaks_the_rule_is_dropped_not_refused() -> None:
    assert declared_job_spec(row(cpuShare="small"), False).cpu_share == "small"
    assert declared_job_spec(row(cpuShare="Small"), False).cpu_share is None
    assert declared_job_spec(row(cpuShare=3), False).cpu_share is None


def test_a_warm_floor_that_breaks_the_rule_is_dropped_not_refused() -> None:
    assert declared_job_spec(row(warmFloor=["doeff", "a.b"]), False).warm_floor == ("doeff", "a.b")
    assert declared_job_spec(row(warmFloor=["doeff", "doeff"]), False).warm_floor == ()
    assert declared_job_spec(row(warmFloor=["doeff"], coldStart=True), False).warm_floor == ()
    assert declared_job_spec(row(), False).warm_floor == ()


def test_the_environ_and_the_versions_read_in_name_order() -> None:
    read = declared_job_spec(row(environ={"B": "2", "A": "1"}, program="p", versions={"z": "1", "a": "2"}), False)
    assert read.environ == (("A", "1"), ("B", "2")) and read.versions == (("a", "2"), ("z", "1"))


def test_a_row_with_a_runtime_env_needs_its_placement_and_takes_the_revision_from_it() -> None:
    with pytest.raises(ValueError, match="placement"):
        declared_job_spec(row(runtimeEnv={"k": 1}), False)
    placed = SimpleNamespace(revision="env-abc", runtime_env='{"k":1}', env_key="abc")
    read = declared_job_spec(row(runtimeEnv={"k": 1}), False, placed)
    assert (read.revision, read.runtime_env, read.env_key) == ("env-abc", '{"k":1}', "abc")


def test_a_row_without_a_revision_or_an_entry_is_not_a_job() -> None:
    bad = {key: value for key, value in row().items() if key != "revision"}
    with pytest.raises(KeyError):
        declared_job_spec(bad, False)
    with pytest.raises(ValueError, match="name, entry and revision"):
        declared_job_spec(row(revision=""), False)


# ---- the refusals ------------------------------------------------------------------------------------------------------------------------------


def test_cpu_share_names_are_one_to_thirty_two_lowercase_letters_digits_and_dashes() -> None:
    for fine in (None, "a", "0", "small", "a-b", "a" * 32, "9-"):
        assert cpu_share_refusal(fine) is None, fine
    for bad in ("", "A", "-a", "_a", "a" * 33, "a b", "é", 3, ["a"], "a\n"):
        assert cpu_share_refusal(bad) is not None, bad


def test_warm_floor_is_a_list_of_dotted_identifiers_without_repeats_and_not_beside_a_cold_start() -> None:
    assert warm_floor_refusal(None) is None and warm_floor_refusal([]) is None and warm_floor_refusal(("a", "b.c_d")) is None
    for bad in ("a", ["a b"], [""], ["a."], [".a"], ["1a"], [3], ["a", "a"], ["m"] * 2, ["m%d" % i for i in range(65)]):
        assert warm_floor_refusal(bad) is not None, bad
    assert warm_floor_refusal(["m%d" % i for i in range(64)]) is None
    assert warm_floor_refusal(["doeff"], True) is not None
    assert warm_floor_refusal(["doeff"], False) is None and warm_floor_refusal(["doeff"], None) is None
    assert warm_floor_refusal([], True) is None and warm_floor_refusal(None, True) is None
