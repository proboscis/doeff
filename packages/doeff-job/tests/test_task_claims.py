"""The rules on what a detached task may claim and on the limits of its groups, against the answers of the Hy code they replaced.

`fixtures/task_claims_golden.json` holds one row per call. A row of `claims` carries the claims of one task, why the coordinator refused them and, when it did
not, the fields of the request. The other rows carry a function, its arguments and its answer.
"""

import json
from pathlib import Path
from types import SimpleNamespace

import doeff_job

ROWS = json.loads((Path(__file__).parent / "fixtures" / "task_claims_golden.json").read_text(encoding="utf-8"))
LIMIT_FIELDS = ("group", "scope", "limit", "per_part", "system", "cpu_millis")


def _answer(row: list) -> list:
    """The row with the answers of doeff_job in place of the recorded ones."""
    match row:
        case ["claims", dict(given), _, _]:
            claims = doeff_job.TaskClaims(**given)
            refusal = claims.refusal()
            return ["claims", given, refusal, None if refusal else claims.fields()]
        case ["group_limit_spec", [list(limit)], _]:
            return [row[0], [limit], doeff_job.group_limit_spec(SimpleNamespace(**dict(zip(LIMIT_FIELDS, limit, strict=True))))]
        case [str(name), list(arguments), _]:
            return [name, arguments, getattr(doeff_job, name)(*arguments)]
    raise AssertionError(row)


def test_every_rule_answers_what_the_hy_rule_answered() -> None:
    """The answers are compared as JSON text, so that `True` is not `1`."""
    wrong = [(row, answer) for row in ROWS if json.dumps(answer := _answer(row), sort_keys=True) != json.dumps(row, sort_keys=True)]
    assert wrong == []


def test_the_named_groups_are_written_as_the_list_the_rules_read() -> None:
    """A group named without a part has no `part` field, which the rules would refuse when empty."""
    named = doeff_job.task_limits_json((SimpleNamespace(group="g", part=""), SimpleNamespace(group="h", part="p")))
    assert named == [{"group": "g"}, {"group": "h", "part": "p"}]
    assert doeff_job.task_limits_refusal(named) is None


def test_a_group_of_a_lone_surrogate_is_judged_like_any_text() -> None:
    """JSON can carry half of a surrogate pair, which has no UTF-8 spelling."""
    claims = [{"group": "\ud800"}, {"group": "\ud800"}]
    assert doeff_job.task_limits_refusal(claims[:1]) is None
    assert doeff_job.task_limits_refusal(claims) is not None
