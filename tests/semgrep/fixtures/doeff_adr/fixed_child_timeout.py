"""Hit and clean cases for doeff-adr-tests-no-fixed-child-timeout."""

import subprocess


def bad_cases(pytester):
    # ruleid: doeff-adr-tests-no-fixed-child-timeout
    subprocess.run(["python", "-c", "pass"], timeout=30, check=False)
    # ruleid: doeff-adr-tests-no-fixed-child-timeout
    subprocess.run(["python", "-c", "pass"], timeout=60.0, check=False)
    # ruleid: doeff-adr-tests-no-fixed-child-timeout
    pytester.runpytest_subprocess("-q", timeout=120)
    # ruleid: doeff-adr-tests-no-fixed-child-timeout
    pytester.runpytest_subprocess(timeout=1.5)


def ok_cases(pytester, child_deadline: float, per_test_deadline: float | None):
    # ok: doeff-adr-tests-no-fixed-child-timeout
    subprocess.run(["python", "-c", "pass"], timeout=child_deadline, check=False)
    # ok: doeff-adr-tests-no-fixed-child-timeout
    subprocess.run(["python", "-c", "pass"], timeout=per_test_deadline, check=False)
    # ok: doeff-adr-tests-no-fixed-child-timeout
    subprocess.run(["python", "-c", "pass"], timeout=None, check=False)
    # ok: doeff-adr-tests-no-fixed-child-timeout
    pytester.runpytest_subprocess("-q", timeout=child_deadline)
    # ok: doeff-adr-tests-no-fixed-child-timeout
    subprocess.run(["python", "-c", "pass"], check=False)
