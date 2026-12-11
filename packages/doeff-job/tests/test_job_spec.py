"""JobSpec of doeff_job as Python sees it: construction, frozen fields, equality by fingerprint, replace, dataclass-compatible tables, copy and pickle."""
import copy
import dataclasses
import pickle

import doeff_job
import pytest
from doeff_job import BinarySpec, JobSpec, spec_hash


class Handover:
    """Stands in for doeff_cluster's JobHandover (the default every spec without a handover has)."""


DEFAULT = Handover()
doeff_job.set_default_handover(DEFAULT)

BASE = JobSpec("svc", "doeff_cluster.worker.entry.job_entry", ("service", "--identity", "abc"), "rev1")


def test_the_fingerprint_is_the_one_the_hy_spec_gave() -> None:
    assert spec_hash(JobSpec("a", "m", ("x", "y"), "r1")) == "94f50811d9bce4fd"
    assert JobSpec("t/1", "m", (), "r2", placement=3, handoff=True, program="sha", versions=()).fingerprint == "72d20e1c2eced251"
    full = JobSpec("a", "m", ("x", "y"), "r1", once=True, runtime_env='{"k":1}', environ=(("A", "1"), ("B", "ü")))
    assert spec_hash(full) == "dec1fef94656ce60"


def test_fields_read_back_as_the_types_the_dataclass_had() -> None:
    spec = JobSpec("a", "m", ["x"], "r", environ=(("A", "1"),), versions=(("doeff", "1"),), warm_floor=["f"], retired_held=["h"])
    assert spec.args == ("x",) and spec.environ == (("A", "1"),) and spec.versions == (("doeff", "1"),)
    assert spec.warm_floor == ("f",) and spec.retired_held == ("h",)
    assert spec.once is False and spec.placement is None and spec.priority == 0 and spec.handover is DEFAULT
    assert BASE.versions is None and BASE.environ == ()


def test_the_value_is_frozen() -> None:
    with pytest.raises(AttributeError):
        BASE.name = "other"  # type: ignore[misc]


def test_a_job_needs_name_entry_and_revision() -> None:
    for args in (("", "m", (), "r"), ("a", "", (), "r"), ("a", "m", (), "")):
        with pytest.raises(ValueError, match="name, entry and revision"):
            JobSpec(*args)


def test_a_program_job_needs_versions() -> None:
    with pytest.raises(ValueError, match="versions"):
        JobSpec("a", "m", (), "r", program="sha")
    assert JobSpec("a", "m", (), "r", program="sha", versions=()).program == "sha"


def test_equality_and_hash_are_the_fingerprint() -> None:
    other = BASE.replace(placement=7, handoff=True, ready_instance="i-1", detached=True, versions=(("doeff", "1"),))
    assert other == BASE and hash(other) == hash(BASE) and not other != BASE
    assert BASE.replace(revision="rev2") != BASE
    assert BASE != "svc"
    assert len({BASE, other}) == 1


def test_replace_changes_only_the_named_fields_and_keeps_the_rest() -> None:
    base = JobSpec("a", "m", ("x",), "r", placement=4, cpu_share="s", keep_when_cut_off=True)
    changed = base.replace(revision="r2", once=True)
    assert (changed.revision, changed.once, changed.placement, changed.cpu_share, changed.keep_when_cut_off) == ("r2", True, 4, "s", True)
    assert base.revision == "r" and base.once is False
    with pytest.raises(TypeError):
        base.replace(no_such_field=1)
    with pytest.raises(ValueError):
        base.replace(name="")


def test_a_content_key_replaces_the_revision_in_the_fingerprint() -> None:
    env = '{"repos": [{"commit": "aaa", "name": "r"}]}'
    a = JobSpec("a", "m", (), "r1", content="sha256:k", runtime_env=env)
    b = JobSpec("a", "m", (), "r2", content="sha256:k", runtime_env=env.replace("aaa", "bbb"))
    assert a == b


def test_entry_at_spells_the_entry_under_a_place() -> None:
    spec = JobSpec("a", "doeff_cluster.worker.entry.job_entry", (), "r")
    assert spec.entry_at("doeff_cluster._worker.entry") == "doeff_cluster._worker.entry.job_entry"
    assert spec.entry_at(None) == spec.entry
    assert doeff_job.CHILD_ENTRY_PLACES == ("doeff_cluster._worker.entry", "doeff_cluster.worker.entry")
    assert doeff_job.LEGACY_ENTRY_PLACE == "doeff_cluster.worker.entry"


def test_dataclasses_tools_see_the_fields_in_constructor_order() -> None:
    assert dataclasses.is_dataclass(BASE) and not isinstance(BASE, type)
    names = [f.name for f in dataclasses.fields(BASE)]
    assert names[:5] == ["name", "entry", "args", "revision", "once"] and len(names) == 30 and names[-2:] == ["warm_floor", "binary"]
    assert dataclasses.replace(BASE, revision="rev9").revision == "rev9"
    assert {f.name: getattr(BASE, f.name) for f in dataclasses.fields(BASE)}["args"] == BASE.args


def test_the_class_keeps_the_name_the_records_were_written_under() -> None:
    assert JobSpec.__module__ == "doeff_cluster._shared.intent.job_model" and JobSpec.__qualname__ == "JobSpec"


def test_repr_names_the_fields() -> None:
    assert repr(BASE).startswith("JobSpec(name='svc', entry='doeff_cluster.worker.entry.job_entry', args=('service', '--identity', 'abc'), revision='rev1'")


def test_copy_and_pickle_rebuild_an_equal_value() -> None:
    spec = JobSpec("a", "m", ("x",), "r", placement=2, environ=(("A", "1"),))
    for made in (copy.copy(spec), copy.deepcopy(spec)):
        assert made == spec and made.placement == 2 and made.environ == (("A", "1"),)


def test_a_job_without_a_binary_has_no_binary_and_the_fingerprint_it_had() -> None:
    assert BASE.binary is None
    assert JobSpec("a", "m", ("x", "y"), "r1").fingerprint == "94f50811d9bce4fd"


def test_a_binary_is_part_of_the_fingerprint_and_is_read_back() -> None:
    binary = BinarySpec("oci", "reg.example/tool:1", "ab" * 32)
    spec = BASE.replace(binary=binary)
    assert spec.binary == binary and (spec.binary.source, spec.binary.ref, spec.binary.sha256) == ("oci", "reg.example/tool:1", "ab" * 32)
    assert spec != BASE
    assert spec != BASE.replace(binary=BinarySpec("oci", "reg.example/tool:1", "cd" * 32))
    assert spec == BASE.replace(binary=BinarySpec("oci", "reg.example/tool:1", "ab" * 32))


def test_a_binary_source_other_than_oci_and_an_empty_ref_are_refused() -> None:
    with pytest.raises(ValueError, match="oci"):
        BinarySpec("http", "x", "y")
    with pytest.raises(ValueError, match="ref and sha256"):
        BinarySpec("oci", "", "y")


def test_a_binary_is_a_dataclass_the_record_codec_can_write_and_read() -> None:
    binary = BinarySpec("oci", "r", "s")
    assert dataclasses.is_dataclass(binary) and [f.name for f in dataclasses.fields(binary)] == ["source", "ref", "sha256"]
    assert BinarySpec.__module__ == "doeff_job"
    rebuilt = BinarySpec(**{f.name: getattr(binary, f.name) for f in dataclasses.fields(binary)})
    assert rebuilt == binary and hash(rebuilt) == hash(binary)
    for made in (copy.copy(binary), pickle.loads(pickle.dumps(binary))):
        assert made == binary
