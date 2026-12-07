"""Optimization of collection from records, and counterexamples for compatibility with falling back to normal pytest (#1551)."""

import ast
import subprocess
import sys
from collections.abc import Callable
from pathlib import Path
from unittest import mock

import pytest

pytest_plugins = ["pytester"]

PRELUDE = """
(require doeff-hy.macros [deftest val])
(import pytest)
"""


@pytest.fixture
def indexed_project(pytester: pytest.Pytester, monkeypatch: pytest.MonkeyPatch) -> pytest.Pytester:
    pytester.makeini("""
        [pytest]
        doeff_adr_hy_files = test_*.hy
        doeff_adr_items_cache = items
        doeff_adr_wiring = off
    """)
    pytester.makeconftest("""
        import pytest
        from doeff import run
        @pytest.fixture
        def doeff_interpreter():
            return run
        @pytest.fixture
        def answer():
            return 42
    """)
    monkeypatch.setenv("PYTHONDONTWRITEBYTECODE", "1")
    return pytester


# Per-child time limit, before it is stretched by load (seconds).
CHILD_DEADLINE_SECONDS = 30

Collect = Callable[[pytest.Pytester], pytest.RunResult]


@pytest.fixture
def child_deadline(deadline_scale_factor: float) -> float:
    """Per-child time limit. Stretched by the load factor that the root conftest applies to the pytest-timeout deadline."""
    return CHILD_DEADLINE_SECONDS * deadline_scale_factor


@pytest.fixture
def collect(child_deadline: float) -> Collect:
    def run(project: pytest.Pytester) -> pytest.RunResult:
        return project.runpytest_subprocess(
            "--collect-only", "-q", "-p", "no:cacheprovider", timeout=child_deadline
        )

    return run


def nodeids(result: pytest.RunResult) -> list[str]:
    return [line for line in result.stdout.lines if line.startswith("test_") and "::" in line]


def test_plugin_import_defers_runtime_api_and_preserves_exports(child_deadline: float) -> None:
    script = """
import sys
import doeff_adr._pytest_plugin
assert 'doeff_hy' in sys.modules
assert 'doeff_adr._registry' not in sys.modules
assert 'yaml' not in sys.modules
import doeff_adr
namespace = {}
exec('from doeff_adr import *', namespace)
assert {'AdrSpec', 'RegisterAdr', 'doeff_hy'} <= namespace.keys()
from doeff_adr import AdrIds, AdrSpec, ClearRegistry, RegisterAdr, adr_registry
from doeff_adr._registry import AdrSpec as ActualSpec
from doeff import run
assert AdrSpec is ActualSpec
run(adr_registry()(ClearRegistry()))
run(adr_registry()(RegisterAdr('lazy', title='lazy', status='accepted')))
assert run(adr_registry()(AdrIds())) == ['lazy']
assert doeff_adr.RegisterAdr is RegisterAdr
try:
    doeff_adr.unknown_api
except AttributeError:
    pass
else:
    raise AssertionError('unknown API must fail')
"""
    result = subprocess.run(
        [sys.executable, "-c", script],
        capture_output=True,
        text=True,
        timeout=child_deadline,
        check=False,
    )
    assert result.returncode == 0, result.stderr


def test_duplicate_records_keep_last_value_and_first_position(
    indexed_project: pytest.Pytester, collect: Collect
) -> None:
    project = indexed_project
    project.makefile(
        ".hy",
        test_duplicates=PRELUDE
        + """
        (deftest test-repeat [x] {:params {"x" [1]}} (assert False))
        (deftest test-middle (assert True))
        (deftest test-repeat [x] {:params {"x" [2 3]}} (assert (in x [2 3])))
    """,
    )
    cold = collect(project)
    warm = collect(project)
    assert nodeids(warm) == nodeids(cold)
    assert [item.split("::")[-1] for item in nodeids(warm)] == [
        "test_repeat[2]",
        "test_repeat[3]",
        "test_middle",
    ]
    assert "collected from record: 1 files; imported during collection: 0 files" in warm.stdout.str()
    project.runpytest_subprocess("-q", "-p", "no:cacheprovider").assert_outcomes(passed=3)


def test_unknown_hooks_import_real_module_and_keep_added_items(
    indexed_project: pytest.Pytester, collect: Collect
) -> None:
    project = indexed_project
    conftest = project.path / "conftest.py"
    conftest.write_text(
        conftest.read_text()
        + """
from _pytest.python import FunctionDefinition

@pytest.hookimpl(wrapper=True)
def pytest_pycollect_makeitem(collector, name, obj):
    result = yield
    if isinstance(result, list):
        for item in result:
            item.user_properties.append(('wrapper', 'present'))
    if name == 'EXTRA':
        return [pytest.Function.from_parent(collector, name='test_added', callobj=obj)]
    return result

def pytest_generate_tests(metafunc):
    assert isinstance(metafunc.definition, FunctionDefinition)
    assert metafunc.module.EXTRA is not None
    if 'value' in metafunc.fixturenames:
        metafunc.parametrize('value', [10, 20], ids=['ten', 'twenty'])

def pytest_collection_finish(session):
    for item in session.items:
        if item.name != 'test_added':
            assert ('wrapper', 'present') in item.user_properties
"""
    )
    project.makefile(
        ".hy",
        test_plugin=PRELUDE
        + """
        (defn extra [] (assert True))
        (val EXTRA extra)
        (deftest test-values [value] (assert (in value [10 20])))
    """,
    )
    cold = collect(project)
    warm = collect(project)
    assert cold.ret == warm.ret == 0
    assert nodeids(cold) == nodeids(warm)
    assert len(nodeids(warm)) == 3
    assert "imported during collection: 1 files" in warm.stdout.str()
    project.runpytest_subprocess("-q", "-p", "no:cacheprovider").assert_outcomes(passed=3)


def test_fixture_visibility_and_nested_override(
    indexed_project: pytest.Pytester, collect: Collect
) -> None:
    project = indexed_project
    project.makefile(
        ".hy",
        test_a=PRELUDE
        + """
        (defn local-answer [] 7)
        (val answer ((pytest.fixture) local-answer))
        (deftest test-local [answer] (assert (= answer 7)))
        (deftest test-local-again [answer] (assert (= answer 7)))
    """,
        test_b=PRELUDE
        + """
        (deftest test-global [answer] (assert (= answer 42)))
        (deftest test-global-again [answer] (assert (= answer 42)))
    """,
    )
    nested = project.path / "nested"
    nested.mkdir()
    (nested / "conftest.py").write_text("""
import pytest
@pytest.fixture
def answer():
    return 99
@pytest.fixture(autouse=True)
def needs_answer(answer):
    assert answer == 99
@pytest.fixture
def used(answer):
    assert answer == 99
""")
    (nested / "test_c.hy").write_text(
        PRELUDE
        + """
        (deftest test-nested [answer] (assert (= answer 99)))
        (deftest test-nested-again [answer] (assert (= answer 99)))
    """
    )
    (nested / "test_d.hy").write_text(
        PRELUDE
        + """
        (val pytestmark (pytest.mark.usefixtures "used"))
        (deftest test-used (assert True))
    """
    )
    cold = collect(project)
    warm = collect(project)
    assert cold.ret == warm.ret == 0
    assert nodeids(warm) == nodeids(cold)
    assert "collected from record: 3 files; imported during collection: 1 files" in warm.stdout.str()
    assert "a module mark with arguments" in warm.stdout.str()
    project.runpytest_subprocess("-q", "-p", "no:cacheprovider").assert_outcomes(passed=7)


def test_indirect_and_individual_marks_use_normal_import(
    indexed_project: pytest.Pytester, collect: Collect
) -> None:
    project = indexed_project
    conftest = project.path / "conftest.py"
    conftest.write_text(
        conftest.read_text()
        + """
@pytest.fixture
def indirect(request):
    return request.param * 2
"""
    )
    project.makefile(
        ".hy",
        test_params=PRELUDE
        + """
        (defn [(pytest.mark.parametrize "indirect" [3 4] :indirect True)] test-indirect [indirect]
          (assert (in indirect [6 8])))
        (deftest test-marks [x] {:params {"x" [(pytest.param 1 :id "kept")
            (pytest.param 2 :id "skipped" :marks pytest.mark.skip)]}}
          (assert (= x 1)))
    """,
    )
    cold = collect(project)
    warm = collect(project)
    assert cold.ret == warm.ret == 0
    assert nodeids(cold) == nodeids(warm)
    assert "imported during collection: 1 files" in warm.stdout.str()
    project.runpytest_subprocess("-q", "-p", "no:cacheprovider").assert_outcomes(
        passed=3, skipped=1
    )


def test_plain_items_share_closures_without_definition_nodes(
    indexed_project: pytest.Pytester, collect: Collect
) -> None:
    project = indexed_project
    for file in ("test_one", "test_two"):
        project.makefile(
            ".hy",
            **{
                file: PRELUDE
                + """
            (deftest test-first [answer] (assert (= answer 42)))
            (deftest test-second [answer] (assert (= answer 42)))
        """
            },
        )
    collect(project)
    conftest = project.path / "conftest.py"
    conftest.write_text(
        conftest.read_text()
        + """
import sys
from _pytest.python import FunctionDefinition
counts = {'definitions': 0, 'closures': 0}
def profile(frame, event, arg):
    if event == 'call':
        if frame.f_code.co_name == '__init__' and isinstance(frame.f_locals.get('self'), FunctionDefinition):
            counts['definitions'] += 1
        if frame.f_code.co_name == 'getfixtureclosure':
            counts['closures'] += 1

def pytest_sessionstart(session):
    sys.setprofile(profile)

def pytest_collection_finish(session):
    sys.setprofile(None)
    print('COUNTS', counts)
    assert counts == {'definitions': 0, 'closures': 1}
    assert len({id(item._fixtureinfo.names_closure) for item in session.items}) == 4
    assert len({id(item._fixtureinfo.name2fixturedefs) for item in session.items}) == 4
"""
    )
    warm = collect(project)
    assert warm.ret == 0, warm.stdout.str()


def test_fixture_registration_between_files_invalidates_closure(
    indexed_project: pytest.Pytester, collect: Collect
) -> None:
    project = indexed_project
    for filename in ("test_one", "test_two"):
        project.makefile(
            ".hy",
            **{
                filename: PRELUDE
                + """
            (deftest test-value [answer] (assert (= answer 42)))
        """
            },
        )
    collect(project)
    conftest = project.path / "conftest.py"
    conftest.write_text(
        conftest.read_text()
        + """
from types import ModuleType

@pytest.fixture(autouse=True)
def added():
    return 'late'

def report_hook(fixture):
    def pytest_collectreport(report):
        if report.nodeid == 'test_one.hy':
            manager = report.result[0].session._fixturemanager
            holder = ModuleType("late")
            holder.added = fixture
            manager.parsefactories(holder, nodeid="")
    return pytest_collectreport

pytest_collectreport = report_hook(added)
del added

def pytest_collection_finish(session):
    first, second = session.items
    assert 'added' not in first.fixturenames
    assert 'added' in second.fixturenames
"""
    )
    warm = collect(project)
    assert warm.ret == 0, warm.stdout.str()


def test_recollection_in_same_process_owns_new_fixture_cache(
    indexed_project: pytest.Pytester, collect: Collect
) -> None:
    project = indexed_project
    project.makefile(
        ".hy",
        test_repeat=PRELUDE
        + """
        (deftest test-value [answer] (assert (= answer 42)))
        (deftest test-value-again [answer] (assert (= answer 42)))
    """,
    )
    collect(project)
    for _ in range(2):
        result = project.runpytest_inprocess("-q", "-p", "no:cacheprovider")
        result.assert_outcomes(passed=2)
        assert "collected from record: 1 files; imported during collection: 0 files" in result.stdout.str()


def test_path_patterns_keep_symlink_external_globs_and_collected_files(
    indexed_project: pytest.Pytester,
    tmp_path: Path,
    collect: Collect,
    child_deadline: float,
) -> None:
    project = indexed_project
    nested = project.path / "nested"
    nested.mkdir()
    source = nested / "policy.hy"
    source.write_text(PRELUDE + "(deftest test-path (assert True))\n")
    (project.path / "defadr_alias.hy").symlink_to(source)
    ini = project.path / "tox.ini"
    ini.write_text(ini.read_text().replace("test_*.hy", "nested/*.hy"))
    conftest = project.path / "conftest.py"
    conftest.write_text(
        conftest.read_text()
        + """
def pytest_collection_finish(session):
    if session.testsfailed:
        return
    from doeff_adr._pytest_plugin import session_wiring, WiringVerified
    verdict = session_wiring(session)
    assert isinstance(verdict, WiringVerified)
    assert len(verdict.executable_adrs) == 1
"""
    )
    cold, warm = collect(project), collect(project)
    assert cold.ret == warm.ret == 0
    assert cold.stdout.str().count("::test_path") == 2
    assert warm.stdout.str().count("::test_path") == 2
    external = tmp_path / "defadr_external.hy"
    external.write_text(PRELUDE + "(deftest test-external (assert True))\n")
    assert not external.is_relative_to(project.path)
    outside = project.runpytest_subprocess(
        "-c",
        str(ini),
        "--rootdir",
        str(project.path),
        str(external),
        "--collect-only",
        "-q",
        timeout=child_deadline,
    )
    assert outside.ret != 0
    assert "outside pytest root" in outside.stdout.str()


@pytest.mark.semgrep
def test_pytest_patch_guard_rejects_mutation_and_accepts_local_cache(
    tmp_path: Path, child_deadline: float
) -> None:
    import yaml

    root = Path(__file__).resolve().parents[3]
    definitions = yaml.safe_load((root / ".semgrep.yaml").read_text())
    rule = next(
        rule
        for rule in definitions["rules"]
        if rule["id"] == "doeff-adr-no-process-wide-pytest-patching"
    )
    config = tmp_path / "guard.yaml"
    config.write_text(yaml.safe_dump({"rules": [rule]}))
    fixture = tmp_path / "doeff_adr" / "indexed_pytest.py"
    fixture.parent.mkdir()
    fixture.write_text("""
from _pytest.fixtures import FixtureManager
from _pytest.python import Function, FunctionDefinition, Module
from _pytest import python
# ruleid: doeff-adr-no-process-wide-pytest-patching
FixtureManager.getfixtureclosure = replacement
# ruleid: doeff-adr-no-process-wide-pytest-patching
Function.from_parent = replacement
# ruleid: doeff-adr-no-process-wide-pytest-patching
FunctionDefinition.from_parent = replacement
# ruleid: doeff-adr-no-process-wide-pytest-patching
Module.collect = replacement
# ruleid: doeff-adr-no-process-wide-pytest-patching
python.pytest_generate_tests = replacement
# ok: doeff-adr-no-process-wide-pytest-patching
info = manager.getfixtureinfo(item, function, None)
# ok: doeff-adr-no-process-wide-pytest-patching
item = Function.from_parent(collector, name=name, fixtureinfo=info)
""")
    result = subprocess.run(
        [
            "semgrep",
            "--test",
            "--metrics=off",
            "--disable-version-check",
            "--config",
            str(config),
            str(fixture),
        ],
        capture_output=True,
        text=True,
        timeout=child_deadline,
        check=False,
    )
    assert result.returncode == 0, result.stdout + result.stderr
    assert "All tests passed" in result.stdout + result.stderr


def test_pytest_patch_guard_semgrep_test_disables_network_checks(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    spy = mock.Mock(
        return_value=subprocess.CompletedProcess(
            args=["semgrep"], returncode=0, stdout="1/1: All tests passed\n", stderr=""
        )
    )
    monkeypatch.setattr(subprocess, "run", spy)
    test_pytest_patch_guard_rejects_mutation_and_accepts_local_cache(
        tmp_path, CHILD_DEADLINE_SECONDS
    )

    test_calls = [call.args[0] for call in spy.call_args_list if "--test" in call.args[0]]
    assert len(test_calls) == 1
    assert "--metrics=off" in test_calls[0]
    assert "--disable-version-check" in test_calls[0]


def test_unknown_report_wrapper_preserves_module_additions(
    indexed_project: pytest.Pytester, collect: Collect, child_deadline: float
) -> None:
    project = indexed_project
    project.makefile(
        ".hy",
        test_report=PRELUDE
        + """
        (defn extra [] (assert True))
        (val EXTRA extra)
        (deftest test-original (assert True))
    """,
    )
    collect(project)
    conftest = project.path / "conftest.py"
    conftest.write_text(
        conftest.read_text()
        + """
@pytest.hookimpl(wrapper=True)
def pytest_make_collect_report(collector):
    if isinstance(collector, pytest.Module) and collector.path.suffix == '.hy':
        collector.obj.test_added = collector.obj.EXTRA
    return (yield)
"""
    )
    result = project.runpytest_subprocess("-q", "-p", "no:cacheprovider", timeout=child_deadline)
    result.assert_outcomes(passed=2)
    assert "imported during collection: 1 files" in result.stdout.str()


def test_lazy_runtime_import_keeps_import_errors(child_deadline: float) -> None:
    script = """
import importlib.abc
import sys
class BrokenYaml(importlib.abc.MetaPathFinder):
    def find_spec(self, fullname, path=None, target=None):
        if fullname == 'yaml':
            raise ImportError('YAML unavailable')
sys.meta_path.insert(0, BrokenYaml())
import doeff_adr._pytest_plugin
try:
    from doeff_adr import AdrSpec
except ImportError as exc:
    assert str(exc) == 'YAML unavailable'
else:
    raise AssertionError('the original import error must reach the caller')
"""
    result = subprocess.run(
        [sys.executable, "-c", script],
        capture_output=True,
        text=True,
        timeout=child_deadline,
        check=False,
    )
    assert result.returncode == 0, result.stderr


@pytest.mark.parametrize("deadline_scale_factor", [2.0])
def test_child_deadline_follows_the_load_scale(child_deadline: float) -> None:
    """The child time limit stretches with the load factor that the root conftest applies to the pytest-timeout deadline.

    Counterexample: a fixed 30 seconds per child. In the daily 10-11 20:00 node-a run, while the worker Pod was pinned at its CPU limit of 8,
    the second child of test_plain_items_share_closures_without_definition_nodes (1.5 seconds alone) was killed at 30 seconds.
    """
    assert child_deadline == pytest.approx(2.0 * CHILD_DEADLINE_SECONDS)


def test_every_child_deadline_in_this_file_is_scaled() -> None:
    """The ``timeout=`` this file passes to children is the stretched child_deadline, not a hard-coded number (the counterexample is the fixed 30 seconds above)."""
    tree = ast.parse(Path(__file__).read_text(encoding="utf-8"))
    fixed = [
        keyword.value.lineno
        for keyword in ast.walk(tree)
        if isinstance(keyword, ast.keyword)
        and keyword.arg == "timeout"
        and isinstance(keyword.value, ast.Constant)
        and isinstance(keyword.value.value, (int, float))
    ]
    assert fixed == [], f"lines that start a child with a fixed time limit: {fixed}"


def test_fixture_registry_reads_each_known_pytest_layout_and_names_an_unknown_one() -> None:
    """pytest up to 9.1 keeps ``_arg2fixturedefs``; 9.2 keeps ``_arg2node2fixturedefs`` and
    ``_arg2nodeid2fixturedefs``. Any other layout is named with the running pytest version, and the
    module falls back to normal import with that reason instead of an AttributeError."""
    from types import SimpleNamespace

    from doeff_adr._indexed_pytest import (
        FixtureInfoCache,
        fixture_registry,
        indexed_collection_blocker,
    )

    first, second = object(), object()
    flat = SimpleNamespace(_arg2fixturedefs={"answer": [first]})
    assert fixture_registry(flat) == {"answer": (first,)}
    node = type("Node", (), {"nodeid": "pkg"})()
    split = SimpleNamespace(
        _arg2node2fixturedefs={"answer": {node: [first]}},
        _arg2nodeid2fixturedefs={"answer": {"pkg/sub": [second]}},
    )
    assert fixture_registry(split) == {("answer", node): (first,), ("answer", "pkg/sub"): (second,)}
    cache = FixtureInfoCache()
    cache.refresh(split)
    split._arg2node2fixturedefs["answer"][node].insert(0, second)
    entries = cache._mut_definitions
    cache.refresh(split)
    assert cache._mut_definitions != entries

    unknown = SimpleNamespace(_name2fixturedefs={})
    assert fixture_registry(unknown) is None
    collector = SimpleNamespace(session=SimpleNamespace(_fixturemanager=unknown))
    reason = indexed_collection_blocker(collector)
    assert reason is not None
    assert f"pytest {pytest.__version__}" in reason
    assert "use normal import and collection" in reason
    with pytest.raises(RuntimeError, match="_arg2node2fixturedefs"):
        FixtureInfoCache().refresh(unknown)


def test_installed_defsemgrep_with_a_config_is_collected_from_its_record(
    indexed_project: pytest.Pytester, collect: Collect
) -> None:
    """The expansion of defsemgrep with :config names its declaring module, not its file, so doeff-hy can verify the
    expansion record and the second collection reads the record instead of importing the file again."""
    project = indexed_project
    (project.path / "rules.yaml").write_text("rules: []\n")
    project.makefile(
        ".hy",
        test_rule="""
        (require doeff-adr.macros [defsemgrep])
        (defsemgrep no-socket-rule
          "no-socket"
          [{"relative-path" "app/net.py" "source" "import socket\\n"}]
          [{"relative-path" "app/net.py" "source" "x = 1\\n"}]
          :config "rules.yaml")
    """,
    )
    cold = collect(project)
    warm = collect(project)
    assert cold.ret == warm.ret == 0, warm.stdout.str()
    assert nodeids(cold) == nodeids(warm) == ["test_rule.hy::test_no_socket_rule_defsemgrep"]
    assert "collected from record: 1 files; imported during collection: 0 files" in warm.stdout.str()
