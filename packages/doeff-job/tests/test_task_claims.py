"""The rules on what a detached task may claim and on the limits of its groups, against the answers of the Hy code they replaced.

`fixtures/task_claims_golden.json` holds one row per call: the function, its arguments and what the Hy function answered, the refusal texts whole.
"""

import json
from collections import Counter
from pathlib import Path
from types import SimpleNamespace

import doeff_job

ROWS = json.loads((Path(__file__).parent / "fixtures" / "task_claims_golden.json").read_text(encoding="utf-8"))
LIMIT_FIELDS = ("group", "scope", "limit", "per_part", "system", "cpu_millis")


def _argument(value: object) -> object:
    """An argument as the caller passes it: the claimed groups and a declared limit are written as plain lists in the fixture."""
    match value:
        case {"limits": list(pairs)} if len(value) == 1:
            return tuple(SimpleNamespace(group=group, part=part) for group, part in pairs)
        case {"limit": list(fields)} if len(value) == 1:
            return SimpleNamespace(**dict(zip(LIMIT_FIELDS, fields, strict=True)))
        case _:
            return value


def test_every_rule_answers_what_the_hy_rule_answered() -> None:
    """The answers are compared as JSON text, so `True` is not `1` and the order of the fields counts."""
    assert len(Counter(name for name, _, _ in ROWS)) == 19
    wrong = [
        (name, arguments, expected, answer)
        for name, arguments, expected in ROWS
        if json.dumps(answer := getattr(doeff_job, name)(*map(_argument, arguments))) != json.dumps(expected)
    ]
    assert wrong == []


def test_a_group_of_a_lone_surrogate_is_judged_like_any_text() -> None:
    """JSON can carry half of a surrogate pair, which has no UTF-8 spelling."""
    claims = [{"group": "\ud800"}, {"group": "\ud800"}]
    assert doeff_job.task_limits_refusal(claims[:1]) is None
    assert doeff_job.task_limits_refusal(claims) is not None
    assert doeff_job.task_notify_refusal("\ud800") is None
