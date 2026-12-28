from __future__ import annotations

import json
import shutil
import subprocess
from pathlib import Path
from typing import Any, cast

import pytest

pytestmark = pytest.mark.semgrep

REPO_ROOT = Path(__file__).resolve().parents[2]


def _semgrep_results(
    config: Path, target: str, *, cwd: Path, project_root: Path = REPO_ROOT
) -> list[dict[str, Any]]:
    semgrep_bin = shutil.which("semgrep")
    if semgrep_bin is None:
        pytest.skip("semgrep is not installed")

    completed = subprocess.run(
        # --metrics=off --disable-version-check: do not mix the network (sending, querying for a new version)
        # into the scan -- cut off machine circumstances such as reachability and response time from entering the scan.
        # --project-root=project_root (default REPO_ROOT; only tests that look at the rule's paths in a temporary tree pass another root): do not leave root to inference from git metadata -- in a scan tree
        # with no .git, root falls to the scanned dir itself, and only
        # paths.include that refers to segments above the target silently dies (node-h measurement 2026-08-17). root is the tree's root, not cwd
        # (the fixture dir) -- the rule side's include of the fixtures copy
        # (/tests/semgrep/fixtures/...) is written relative to the repo root.
        [
            semgrep_bin,
            "--metrics=off",
            "--disable-version-check",
            "--project-root",
            str(project_root),
            "--no-git-ignore",
            "--config",
            str(config),
            "--json",
            target,
        ],
        cwd=cwd,
        capture_output=True,
        text=True,
        check=False,
    )
    if completed.returncode not in {0, 1}:
        raise AssertionError(
            f"semgrep failed:\nstdout:\n{completed.stdout}\nstderr:\n{completed.stderr}"
        )

    # exit 1 is returned by both "has findings" and "crash at startup" -- only when the JSON could be read
    # can we say the scan ran (node-h measurement 2026-08-17: a crash from an interpreter mismatch
    # returned exit 1 + empty stdout and turned into a bare JSONDecodeError traceback).
    try:
        payload = json.loads(completed.stdout)
    except ValueError as exc:
        raise AssertionError(
            f"semgrep produced no JSON verdict (exit {completed.returncode}) — "
            f"the scan did not run; stderr:\n{completed.stderr}"
        ) from exc
    return cast(list[dict[str, Any]], payload.get("results", []))


def _semgrep_rule_ids(config: Path, target: str, *, cwd: Path) -> set[str]:
    return {str(result["check_id"]) for result in _semgrep_results(config, target, cwd=cwd)}


def _has_rule(check_ids: set[str], expected_rule_id: str) -> bool:
    suffix = f".{expected_rule_id}"
    return any(check_id == expected_rule_id or check_id.endswith(suffix) for check_id in check_ids)


def _rule_start_lines(results: list[dict[str, Any]], expected_rule_id: str) -> set[int]:
    lines: set[int] = set()
    for result in results:
        check_id = str(result["check_id"])
        if not _has_rule({check_id}, expected_rule_id):
            continue
        start = cast(dict[str, int], result["start"])
        lines.add(start["line"])
    return lines


def test_vm_failfast_rust_rules_detect_known_bad_examples() -> None:
    fixture_root = REPO_ROOT / "tests/semgrep/fixtures/rust"
    check_ids = _semgrep_rule_ids(
        REPO_ROOT / "packages/doeff-vm/.semgrep.yaml",
        "packages",
        cwd=fixture_root,
    )

    expected = {
        "no-bare-ok-in-handler-can-handle",
        "no-silent-if-let-current-segment",
        "no-bare-ok-in-traceback-build",
        "doeff-vm-no-dispatch-id-runtime",
    }
    assert all(_has_rule(check_ids, rule_id) for rule_id in expected)


def test_a_python_call_past_the_guard_is_found_and_a_guarded_one_is_not() -> None:
    results = _semgrep_results(
        REPO_ROOT / "packages/doeff-vm/.semgrep.yaml",
        "packages/doeff-vm/src/unguarded_python_call_sample.rs",
        cwd=REPO_ROOT / "tests/semgrep/fixtures/rust",
    )

    assert _rule_start_lines(results, "doeff-vm-python-is-called-guarded") == {2, 3, 4, 5, 7, 9, 10}


def test_the_vm_calls_python_only_through_the_guard() -> None:
    results = _semgrep_results(REPO_ROOT / "packages/doeff-vm/.semgrep.yaml", "packages/doeff-vm/src", cwd=REPO_ROOT)

    assert _rule_start_lines(results, "doeff-vm-python-is-called-guarded") == set()


def test_vm_failfast_python_rules_detect_known_bad_examples() -> None:
    fixture_root = REPO_ROOT / "tests/semgrep/fixtures/python"
    check_ids = _semgrep_rule_ids(
        REPO_ROOT / ".semgrep.yaml",
        "doeff",
        cwd=fixture_root,
    )

    expected = {
        "no-silent-except-in-traceback",
        "no-silent-except-return-none",
    }
    assert all(_has_rule(check_ids, rule_id) for rule_id in expected)


def test_withhandler_return_clause_rule_detects_external_legacy_calls() -> None:
    fixture_root = REPO_ROOT / "tests/semgrep/fixtures/python"
    results = _semgrep_results(
        REPO_ROOT / ".semgrep.yaml",
        "doeff/withhandler_return_clause_sample.py",
        cwd=fixture_root,
    )

    assert _rule_start_lines(results, "doeff-withhandler-no-return-clause") == {20, 21, 22, 23}


def test_public_withhandler_rule_detects_legacy_hy_import_and_calls() -> None:
    fixture_root = REPO_ROOT / "tests/semgrep/fixtures/python"
    results = _semgrep_results(
        REPO_ROOT / ".semgrep.yaml",
        "doeff/public_withhandler_sample.hy",
        cwd=fixture_root,
    )

    assert _rule_start_lines(results, "doeff-no-public-withhandler-shim") == {1}


def test_defhandler_must_be_top_level_rule_detects_nested_handler() -> None:
    fixture_root = REPO_ROOT / "tests/semgrep/fixtures/python"
    results = _semgrep_results(
        REPO_ROOT / ".semgrep.yaml",
        "packages/doeff-handler-sample/src/doeff_handler_sample/nested_defhandler_forbidden.hy",
        cwd=fixture_root,
    )

    assert _rule_start_lines(results, "doeff-hy-defhandler-must-be-top-level") == {4}


def test_gc_traverse_null_guard_rule_reaches_nested_src_directories() -> None:
    """The traverse null-guard ban must cover every .rs under both VM crates' src/.

    doeff-vm-core keeps most of the VM under src/vm/, so a `paths.include` written
    as `src/*.rs` reads as if the crate were covered while a `visit.call(` added one
    directory down passes lint silently. The defect this rule guards
    (agora-1 pod `ai usage` rc=-11, 2026-08-26) is a SIGSEGV, so a silent hole in
    the population is the whole failure mode.
    """
    fixture_root = REPO_ROOT / "tests/semgrep/fixtures/rust"
    results = _semgrep_results(REPO_ROOT / ".semgrep.yaml", "packages", cwd=fixture_root)
    rule_id = "doeff-vm-traverse-must-null-guard-py-fields"
    hit = {
        str(result["path"]) for result in results if _has_rule({str(result["check_id"])}, rule_id)
    }
    assert hit == {
        "packages/doeff-vm/src/gc_traverse_unguarded.rs",
        "packages/doeff-vm-core/src/vm/gc_traverse_unguarded.rs",
    }


def test_doeff_watch_threads_and_poll_rule_stops_both_outside_their_entry() -> None:
    """A thread that takes SIGCHLD, or a raw poll whose EINTR looks like a timeout, is named; helper.rs and sys.rs are not."""
    fixture_root = REPO_ROOT / "tests/semgrep/fixtures/rust"
    results = _semgrep_results(
        REPO_ROOT / ".semgrep.yaml", "packages/doeff-watch", cwd=fixture_root
    )
    rule_id = "doeff-watch-threads-and-poll-have-one-entry"
    hit = {
        (str(result["path"]), int(result["start"]["line"]))
        for result in results
        if _has_rule({str(result["check_id"])}, rule_id)
    }
    path = "packages/doeff-watch/src/thread_and_poll_elsewhere.rs"
    assert hit == {(path, 5), (path, 9), (path, 13)}
