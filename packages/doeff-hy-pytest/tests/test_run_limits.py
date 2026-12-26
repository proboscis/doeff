"""A test whose program grows without an end fails by name in a repo that configured no limit.

Each run below is a child pytest in a project of its own, which only says where its Hy tests are.
"""

import pytest

pytest_plugins = ["pytester"]

CONFTEST = """\
import pytest


@pytest.fixture
def doeff_interpreter():
    from doeff import run

    return lambda program, *, env=None: run(program)
"""

ENDLESS_RECURSION_HY = """\
(require doeff-hy.macros [defk deftest <-])
(import doeff [run])

(defk endless [level]
  {:pre [(: level int)] :post [(: % int)]}
  "Calls itself without an end."
  (<- deeper int (endless (+ level 1)))
  deeper)

(deftest test-endless-recursion
  (assert (= (run (endless 0)) 0)))
"""

ENDLESS_FIBERS_PY = """\
from doeff import EffectBase, K, do, handler, run, with_handlers


class Never(EffectBase[int]):
    pass


@handler
def never(effect: Never, k: K):
    yield effect


@do
def endless_under_handlers(level):
    return (yield with_handlers([never], endless_under_handlers(level + 1)))


def test_endless_fibers():
    run(endless_under_handlers(0))


def test_the_next_test_is_judged_afresh():
    pass
"""

ENDLESS_SETUP_PY = """\
import pytest
from doeff import do, run


@do
def endless(level):
    return (yield endless(level + 1))


@pytest.fixture
def grown():
    return run(endless(0))


def test_uses_the_fixture(grown):
    pass
"""

OLDER_DOEFF_PLUGIN = """\
from doeff_core_effects import _run_limits

del _run_limits.native._set_run_limits
"""

NO_LIMIT_CONFIGURED = '[tool.pytest.ini_options]\ndoeff_adr_hy_files = ["test_*.hy"]\n'


@pytest.fixture
def project(pytester: pytest.Pytester) -> pytest.Pytester:
    """A project that says nothing about limits."""
    pytester.makepyprojecttoml(NO_LIMIT_CONFIGURED)
    pytester.makeconftest(CONFTEST)
    return pytester


def _run(project: pytest.Pytester, *options: str) -> pytest.RunResult:
    return project.runpytest_subprocess("-q", "-p", "no:cacheprovider", *options)


def test_an_endless_recursion_of_a_hy_test_fails_by_name(project: pytest.Pytester) -> None:
    """The failure names the function and the file of the innermost call."""
    project.makefile(".hy", test_endless=ENDLESS_RECURSION_HY)
    result = _run(project)
    result.assert_outcomes(failed=1)
    result.stdout.fnmatch_lines(
        [
            "*RecursionDepthExceeded: recursion depth exceeded: 100001 program frames *",
        ]
    )
    result.stdout.fnmatch_lines(["*limit 100000, innermost call endless at *test_endless.hy:*"])


def test_endless_fibers_of_a_python_test_fail_by_name(project: pytest.Pytester) -> None:
    """A Python test is covered like a Hy one, and the test after it runs."""
    project.makepyfile(test_fibers=ENDLESS_FIBERS_PY)
    result = _run(project)
    result.assert_outcomes(passed=1, failed=1)
    result.stdout.fnmatch_lines(["*LiveFibersExceeded: live fibers exceeded: * limit 200000, *"])


def test_a_fixture_that_grows_without_an_end_is_an_error_by_name(project: pytest.Pytester) -> None:
    """The limits cover the setup of a test, not only its call."""
    project.makepyfile(test_setup=ENDLESS_SETUP_PY)
    result = _run(project)
    result.assert_outcomes(errors=1)
    result.stdout.fnmatch_lines(["*RecursionDepthExceeded: recursion depth exceeded: 100001 program frames *"])


def test_a_doeff_without_the_limits_is_named_at_the_end_of_the_run(project: pytest.Pytester) -> None:
    """The test itself passes; the run tells that a runaway would not have been stopped, and why."""
    project.makepyfile(older_doeff=OLDER_DOEFF_PLUGIN, test_ok="def test_ok():\n    pass\n")
    result = _run(project, "-p", "older_doeff")
    result.assert_outcomes(passed=1)
    result.stdout.fnmatch_lines(["no test had a limit on how much its program may grow: *rebuild the Rust extension*"])


def test_a_run_with_the_limits_says_nothing_of_them(project: pytest.Pytester) -> None:
    """No line when there is nothing to tell."""
    project.makepyfile(test_ok="def test_ok():\n    pass\n")
    result = _run(project)
    result.assert_outcomes(passed=1)
    result.stdout.no_fnmatch_line("*may grow*")
