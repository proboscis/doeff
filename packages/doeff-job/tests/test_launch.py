"""How a job's child process is started: the argv, the working directory and the child's environment, decided from the values handed over.

The byte-for-byte match with the Hy module this replaced is held by doeff-agent-tools (tests/test_job_launch_golden.py); these tests state the rules
by value, and the new case: a job that declares a binary is run by the native watcher, which fetches the executable by its digest.
"""
import enum
import hashlib
import json
import sys
import types
from dataclasses import dataclass
from pathlib import Path

import pytest
import _stand_ins  # noqa: F401  (registers the default handover)
import doeff_job
from doeff_job import BinarySpec, JobSpec

try:
    from doeff_core_effects import EnvEntry, EnvMode
except ImportError:  # the worker's environment has the real ones; this package's own tests do not need it

    class EnvMode(enum.Enum):
        REPLACE = 0
        EXTEND = 1

    @dataclass(frozen=True)
    class EnvEntry:
        name: str
        value: str

    stand_in = types.ModuleType("doeff_core_effects")
    stand_in.EnvEntry = EnvEntry  # type: ignore[attr-defined]
    stand_in.EnvMode = EnvMode  # type: ignore[attr-defined]
    sys.modules["doeff_core_effects"] = stand_in


class Layout:
    """A code layout: the tree first, then the base paths."""

    def __init__(self, base: tuple[str, ...] = ()) -> None:
        self.base = base

    def pythonpath(self, tree: str) -> str:
        return ":".join((tree, *self.base))


DIGEST = "cd" * 32
BINARY = BinarySpec("oci", "registry.example:5000/jobs/runner", DIGEST)


def spec(**fields: object) -> JobSpec:
    base = {"name": "svc", "entry": "app.main", "args": ("service",), "revision": "rev1"}
    return JobSpec(**(base | fields))  # type: ignore[arg-type]


def launch(job: JobSpec, **changes: object) -> doeff_job.JobLaunch:
    arguments: dict[str, object] = {
        "entry": job.entry, "venv": None, "python": "/py", "hy_command": "/bin/hy", "extra_env": {"DOEFF_WORKER_NAME": "w1"},
        "layout": Layout(("/b",)), "allowed_env": {}, "worker_pid": 42, "program_path": None, "program_env": "DOEFF_PROGRAM_FILE",
        "work_dir": "/jobs/x", "shim_grace_ms": 2000, "notice_env": "DOEFF_NOTICE_FD", "native_watch": None, "binaries_dir": None,
    }
    return doeff_job.job_launch(job, "/cache/rev1", "1-abc", 1, **(arguments | changes))  # type: ignore[arg-type]


def env_of(plan: doeff_job.JobLaunch) -> dict[str, str]:
    return {entry.name: entry.value for entry in plan.env}


# ---- the shim's head -----------------------------------------------------------------------------------------------------------------------------


def test_the_python_shim_head_and_the_native_head() -> None:
    python = doeff_job.shim_argv("/py", 2000, stamp_lines=True, notice_env="N")
    assert python == ("/py", "-B", "-m", "doeff_cluster._worker.entry.shim", "2.0", "--stamp-lines", "--notice-env", "N", "--")
    native = doeff_job.shim_argv("/py", 250, stamp_lines=False, notice_env=None, orphan_seconds=90.0, owner_socket="/o", exit_path="/e", native="/nw")
    assert native == ("/nw", "0.25", "--orphan-seconds", "90.0", "--owner-socket", "/o", "--exit-path", "/e", "--")


def test_a_float_is_spelled_the_way_python_spells_it() -> None:
    assert doeff_job.shim_argv("/py", 1, stamp_lines=False, notice_env=None, orphan_seconds=1e22)[-3:] == ("--orphan-seconds", "1e+22", "--")


# ---- the child's environment ---------------------------------------------------------------------------------------------------------------------


def test_the_layers_override_in_order_and_a_withheld_name_leaves_every_layer() -> None:
    base = {"PATH": "/bin", "PYTHONPATH": "x", "LC_ALL": "C", "CLAUDE_PROJECT_DIR": "p", "SECRET_TOKEN": "s"}
    merged = doeff_job.child_environment(base, {"A": "extra", "PATH": "/extra"}, {"A": "declared", "CLAUDE_PROJECT_DIR": "q"}, {"B": "worker"})
    assert merged == {"A": "declared", "B": "worker", "LC_ALL": "C", "PATH": "/extra"}


def test_the_names_announced_are_sorted_and_hold_no_withheld_name() -> None:
    names = doeff_job.child_environ_names({"PATH": "/bin", "LC_ALL": "C", "SECRET": "s"}, {"Z": "1", "CLAUDE_PROJECT_DIR": "p"})
    assert names == ("LC_ALL", "PATH", "Z")


def test_the_tables_the_worker_reads() -> None:
    assert "DOEFF_JOB_LOG_OTLP" in doeff_job.CHILD_ENV_ALLOWED and "PATH" in doeff_job.CHILD_ENV_ALLOWED
    assert doeff_job.CHILD_ENV_PREFIXES == ("LC_",)
    assert doeff_job.WITHHELD_ENV_NAMES == frozenset({"CLAUDE_PROJECT_DIR"})
    assert doeff_job.TASK_MEMORY_MIB_VAR == "DOEFF_WORKER_TASK_MEMORY_MIB"
    assert doeff_job.WORKER_ENTRY_PLACE == "doeff_cluster._worker.entry"


def test_uv_run_environ_puts_the_venv_first_on_the_path() -> None:
    assert doeff_job.uv_run_environ("/v/.venv", {"PATH": "/usr/bin", "A": "1"}) == {"PATH": "/v/.venv/bin:/usr/bin", "VIRTUAL_ENV": "/v/.venv", "A": "1"}
    assert doeff_job.uv_run_environ("/v/.venv", {})["PATH"] == "/v/.venv/bin"


# ---- reading a root's completion marker ----------------------------------------------------------------------------------------------------------


def test_the_entry_place_of_a_marker() -> None:
    assert doeff_job.entry_place_of_marker(None) is None
    assert doeff_job.entry_place_of_marker("not json") is None
    assert doeff_job.entry_place_of_marker('{"entryPlace": "p.q"}') == "p.q"
    assert doeff_job.entry_place_of_marker("{}") == "doeff_cluster.worker.entry"
    assert doeff_job.child_entry_place("{}", "root.place") == "root.place"
    assert doeff_job.child_entry_place(None, "root.place") == "doeff_cluster._worker.entry"


def test_the_venv_of_a_marker() -> None:
    assert doeff_job.venv_of_marker("/roots//k/", '{"venv": ".venv"}') == "/roots/k/.venv"
    inside = '{"env": {"project": {"repo": "app", "path": "sub"}}}'
    assert doeff_job.venv_of_marker("/roots/k", inside) == "/roots/k/app/sub/.venv"
    assert doeff_job.venv_of_marker("/roots/k", None) == "/roots/k/.venv"
    assert doeff_job.venv_of_marker("/roots/k", '{"env": {"project": 3}}') == "/roots/k/.venv"


# ---- decisions about a spec ----------------------------------------------------------------------------------------------------------------------


def test_a_handoff_service_with_a_lifetime_outlives_the_worker() -> None:
    keeper = spec(handoff=True, retired_ms=90000)
    assert (doeff_job.outlives_worker(keeper), doeff_job.orphan_seconds_of(keeper)) == (True, 90.0)
    for other in (spec(), spec(handoff=True), spec(handoff=True, retired_ms=5, once=True)):
        assert (doeff_job.outlives_worker(other), doeff_job.orphan_seconds_of(other)) == (False, None)


def test_the_context_variables_of_a_child() -> None:
    env = doeff_job.process_context_environ(spec(placement=2, memory_mib=64), "7-xyz", 3)
    assert env["DOEFF_WORKER_ATTEMPT"] == "3" and env["DOEFF_WORKER_PLACEMENT"] == "2"
    assert env[doeff_job.TASK_MEMORY_MIB_VAR] == "64"
    assert env["DOEFF_WORKER_SPEC_HASH"] == doeff_job.spec_hash(spec(placement=2, memory_mib=64))
    assert "DOEFF_RUNTIME_ENV" not in env
    with_env = doeff_job.process_context_environ(spec(runtime_env='{"k":1}', env_key=None), "i", 1)
    assert (with_env["DOEFF_RUNTIME_ENV"], with_env["DOEFF_RUNTIME_ENV_KEY"]) == ('{"k":1}', "")


def test_the_cache_file_of_a_program_is_under_the_digest_of_its_versions() -> None:
    job = spec(program="a" * 64, versions=(("doeff", "1.0"), ("app", "é2")))
    canonical = json.dumps([["doeff", "1.0"], ["app", "é2"]], ensure_ascii=False, separators=(",", ":"))
    digest = hashlib.sha256(canonical.encode("utf-8")).hexdigest()[:16]
    assert doeff_job.spec_program_name(job) == f"{digest}/{'a' * 64}.json"
    assert doeff_job.spec_program_file(Path("/programs"), job) == Path("/programs") / digest / f"{'a' * 64}.json"
    assert doeff_job.program_file_text("B", {"x": "1"}) == '{"blob": "B", "versions": {"x": "1"}}'


# ---- job_launch ----------------------------------------------------------------------------------------------------------------------------------


def test_a_tree_job_extends_the_worker_environment_with_the_tree_on_the_path() -> None:
    plan = launch(spec(environ=(("MODE", "fast"),)))
    assert plan.argv == ("/py", "-B", "-m", "doeff_cluster._worker.entry.shim", "2.0", "--stamp-lines", "--notice-env", "DOEFF_NOTICE_FD", "--",
                         "/bin/hy", "-m", "app.main", "service")
    assert (plan.cwd, plan.env_mode, plan.work_dir, plan.last_used) == ("/cache/rev1", EnvMode.EXTEND, None, None)
    env = env_of(plan)
    assert (env["PYTHONPATH"], env["MODE"], env["DOEFF_WORKER_PID"], env["DOEFF_WORKER_NAME"]) == ("/cache/rev1:/b", "fast", "42", "w1")
    assert [entry.name for entry in plan.env] == sorted(env)


def test_an_environment_root_job_replaces_the_environment_and_runs_the_roots_hy() -> None:
    declared = json.dumps({"project": {"repo": "app", "path": "."}, "envVars": [{"name": "DECLARED", "value": "1"}]})
    job = spec(entry="doeff_cluster._worker.entry.job_entry", args=("task",), once=True, runtime_env=declared, env_key="k1")
    plan = launch(job, venv="/roots/k1/.venv", allowed_env={"PATH": "/usr/bin", "SECRET": "s"}, program_path="/p/s.json")
    assert plan.argv[-6:] == ("/roots/k1/.venv/bin/hy", "-m", "doeff_cluster._worker.entry.job_entry", "task", "--program", "/p/s.json")
    assert (plan.cwd, plan.env_mode, plan.work_dir, plan.last_used) == ("/jobs/x", EnvMode.REPLACE, "/jobs/x", "/cache/rev1/.last-used")
    env = env_of(plan)
    assert env["PATH"] == "/roots/k1/.venv/bin:/usr/bin" and env["VIRTUAL_ENV"] == "/roots/k1/.venv" and env["DECLARED"] == "1"
    assert "SECRET" not in env and "PYTHONPATH" not in env
    assert plan.entry_env == plan.env and plan.entry_args == ("task", "--program", "/p/s.json")


def test_an_environment_root_job_without_a_venv_is_refused() -> None:
    job = spec(runtime_env='{"project": {"repo": "a", "path": "."}}', env_key="k")
    with pytest.raises(ValueError, match="venv"):
        launch(job)


# ---- a job that declares a binary ----------------------------------------------------------------------------------------------------------------


def test_a_binary_job_is_run_by_the_native_watcher_which_fetches_it_by_its_digest() -> None:
    plan = launch(spec(binary=BINARY, args=("--serve", "1")), native_watch="/venv/bin/doeff-watch", binaries_dir="/state/binaries")
    assert plan.argv == (
        "/venv/bin/doeff-watch", "2.0", "--stamp-lines", "--notice-env", "DOEFF_NOTICE_FD",
        "--fetch", f"registry.example:5000/jobs/runner@sha256:{DIGEST}", "--binaries-dir", "/state/binaries",
        "--", "--serve", "1",
    )
    assert (plan.cwd, plan.env_mode, plan.work_dir, plan.last_used, plan.entry_env) == ("/cache/rev1", EnvMode.EXTEND, None, None, ())
    assert "PYTHONPATH" not in env_of(plan)


def test_a_binary_job_that_cannot_be_fetched_is_refused_and_never_falls_back_to_python() -> None:
    with pytest.raises(ValueError, match="native watcher"):
        launch(spec(binary=BINARY), binaries_dir="/state/binaries")
    with pytest.raises(ValueError, match="binaries are placed"):
        launch(spec(binary=BINARY), native_watch="/nw")
    both = spec(binary=BINARY, runtime_env='{"project": {"repo": "a", "path": "."}}', env_key="k")
    with pytest.raises(ValueError, match="both a binary and an environment root"):
        launch(both, venv="/r/.venv", native_watch="/nw", binaries_dir="/b")


def test_the_host_asks_the_refusal_of_a_binary_job_before_starting_anything_and_gets_the_same_text() -> None:
    both = spec(binary=BINARY, runtime_env='{"project": {"repo": "a", "path": "."}}', env_key="k")
    cases = [
        (spec(binary=BINARY), {"binaries_dir": "/b"}, "native watcher"),
        (spec(binary=BINARY), {"native_watch": "/nw"}, "binaries are placed"),
        (both, {"native_watch": "/nw", "binaries_dir": "/b"}, "both a binary and an environment root"),
    ]
    for job, given, words in cases:
        text = doeff_job.launch_refusal(job, **given)
        assert text is not None and job.name in text and words in text, text
        with pytest.raises(ValueError) as raised:
            launch(job, venv="/r/.venv", **given)
        assert str(raised.value) == text
    assert doeff_job.launch_refusal(spec(binary=BINARY), native_watch="/nw", binaries_dir="/b") is None
    assert doeff_job.launch_refusal(spec()) is None


def test_a_job_without_a_binary_has_no_fetch_flag_even_with_the_native_watcher() -> None:
    plan = launch(spec(), native_watch="/nw", binaries_dir="/state/binaries")
    assert "--fetch" not in plan.argv and plan.argv[0] == "/nw"


def test_a_launch_is_compared_by_what_it_holds() -> None:
    def one(argv: tuple[str, ...] = ("a",)) -> doeff_job.JobLaunch:
        return doeff_job.JobLaunch(argv, "/w", (), EnvMode.EXTEND, None, None)

    assert one() == one() and one() != one(("b",))
    assert (one().entry_args, one().entry_env) == ((), ())


# ---- the context a child reads: what job_launch writes is what the typed reader reads ------------------------------------------------------------------


def test_what_a_job_launch_writes_is_what_the_typed_reader_reads() -> None:
    job = spec(placement=2, memory_mib=64, runtime_env='{"k":1}', env_key="k1")
    plan = launch(
        job, extra_env={"DOEFF_WORKER_NAME": "w1", "DOEFF_WORKER_COORDINATOR": "http://c:8080"},
        program_path="/state/programs/ab/cd.json", program_env="DOEFF_WORKER_PROGRAM", venv="/roots/k/.venv",
    )
    context = doeff_job.worker_context_of_environ(env_of(plan))
    assert context == {
        "coordinator": "http://c:8080", "worker": "w1", "job": "svc", "revision": "rev1", "attempt": 1, "instance": "1-abc",
        "spec_hash": doeff_job.spec_hash(job), "placement": 2, "worker_pid": 42, "program": "/state/programs/ab/cd.json",
        "runtime_env": '{"k":1}', "runtime_env_key": "k1", "task_memory_mib": 64,
    }


def test_a_plain_job_has_no_optional_part_in_its_context_and_no_placement_means_none() -> None:
    plan = launch(spec(), extra_env={"DOEFF_WORKER_NAME": "w1", "DOEFF_WORKER_COORDINATOR": "http://c:8080"})
    context = doeff_job.worker_context_of_environ(env_of(plan))
    assert (context["placement"], context["program"], context["runtime_env"], context["runtime_env_key"], context["task_memory_mib"]) == (None,) * 5


def test_a_context_that_cannot_be_read_raises_with_every_name_and_never_a_default() -> None:
    with pytest.raises(ValueError) as missing:
        doeff_job.worker_context_of_environ({})
    for name in ("COORDINATOR", "NAME", "JOB", "REVISION", "ATTEMPT", "INSTANCE", "SPEC_HASH", "PLACEMENT", "PID"):
        assert f"DOEFF_WORKER_{name}" in str(missing.value)
    plan = launch(spec())  # the coordinator is not in extra_env
    with pytest.raises(ValueError, match="DOEFF_WORKER_COORDINATOR"):
        doeff_job.worker_context_of_environ(env_of(plan))
    wrong = env_of(launch(spec(), extra_env={"DOEFF_WORKER_NAME": "w1", "DOEFF_WORKER_COORDINATOR": "c"})) | {"DOEFF_WORKER_ATTEMPT": "three"}
    with pytest.raises(ValueError, match="DOEFF_WORKER_ATTEMPT.*three"):
        doeff_job.worker_context_of_environ(wrong)
