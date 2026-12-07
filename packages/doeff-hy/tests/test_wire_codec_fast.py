"""Check that the fast paths of wire_codec return the same answers as the previous paths.

Fast paths = the path where Codec.decode reads the input without re-copying it with _plain (_Node.fast, a reader with the fields fully laid out, construction that bypasses the constructor),
and the path where Codec.encode_json spells out directly without building the encoding tree (_Node.text, a writer with the fields fully laid out). Both fall back to the previous path
where they do not apply (copy with _plain then decode; _json_text(encode(value, True))). Here the same input is also run through the previous path, and we check that the answers (down to value types,
the list of Malformed errors, bytes, and the type of exception raised) are the same.
"""

import dataclasses
import importlib
import json
import math
import sys
from pathlib import Path

import doeff_hy  # noqa: F401  # enable the Hy import hook
import pytest
from doeff_hy import _wire_codec as wire_codec
from doeff_hy._frozen import FrozenMap, freeze_json
from doeff_hy._json_value import OpaqueJson
from doeff_hy._wire_codec import Codec, _json_text, _plain, _RefusedError, codec_of, row_codec_of

TESTS_DIR = Path(__file__).resolve().parent
if str(TESTS_DIR) not in sys.path:
    sys.path.insert(0, str(TESTS_DIR))

types = importlib.import_module("wire_codec_types")


def _typed(value: object) -> object:
    """Turn a value into a (type, content) tree -- compare while distinguishing 1 and 1.0, tuple and list, str and StrEnum, and field order, which == does not."""
    if dataclasses.is_dataclass(value) and not isinstance(value, type):
        return (type(value), tuple((field.name, _typed(getattr(value, field.name))) for field in dataclasses.fields(value)))
    if isinstance(value, dict):
        return (dict, tuple((key, _typed(item)) for key, item in value.items()))
    if isinstance(value, list | tuple | frozenset):
        items = sorted(value) if isinstance(value, frozenset) else value
        return (type(value), tuple(_typed(item) for item in items))
    if isinstance(value, float) and math.isnan(value):
        return (float, "nan")
    return (type(value), value)


def _old_decode(codec: Codec[object], value: object) -> object:
    """The previous path's decode (copy the input with _plain, then the judge's decode -- Codec.decode before the fast path was added)."""
    try:
        return codec.node.decode(_plain(value))
    except _RefusedError as invalid:
        return codec._malformed(invalid.problems)


def _same_decode(codec: Codec[object], value: object) -> None:
    """The fast-path decode and the previous path return the same value (down to type), the same Malformed, or an exception of the same type."""
    try:
        old = _typed(_old_decode(codec, value))
    except Exception as error:
        with pytest.raises(type(error)):
            codec.decode(value)
        return
    assert _typed(codec.decode(value)) == old


def _same_text(codec: Codec[object], value: object) -> None:
    """The fast-path encode_json and the previous path (_json_text(encode(value, True))) return the same string or an exception of the same type."""
    try:
        old = _json_text(codec.node.encode(value, True))
    except Exception as error:
        with pytest.raises(type(error)):
            codec.encode_json(value)
        return
    assert codec.encode_json(value) == old


# Compare on both a plain dict input (the value from json.loads) and the frozen form of the same value (FrozenMap, tuple).
DECODE_CASES: list[tuple[str, object]] = [
    ("Vocab", {}),
    ("Vocab", {"s": "x", "i": 3, "f": 1, "b": True, "oi": None, "color": "blue", "lit": "y"}),
    ("Vocab", {"ti": [1, 2], "tf": [1, "a"], "ls": ["a"], "fs": ["a", "a"], "di": {"k": 1}}),
    ("Vocab", {"bare": {"x": [1, {"y": None}]}, "anyValue": [1, "a"], "opaque": {"a": [1.5]}}),
    ("Vocab", {"note": {"noteText": "n"}, "u": "s", "fi": 2, "cs": "red", "arr": ["a"]}),
    ("Vocab", {"u": 1.5}),
    ("Vocab", {"i": True}),
    ("Vocab", {"s": "\ud800"}),
    ("Vocab", {"s": "Grüße €"}),
    ("Vocab", {"color": "RED"}),
    ("Vocab", {"tf": [1]}),
    ("Vocab", {"unknownKey": 1}),
    ("Vocab", {"ti": [1, "a", 3]}),
    ("Arms", {"ab": {"x": 1}, "da": {"k": 2}}),
    ("Arms", {"ab": {"x": 1, "y": 2}, "da": {"x": 3}}),
    ("Arms", {"ab": {"y": 1}}),
    ("Picks", {"picks": [{"kindName": "a", "size": 1}, {"label": "b", "count": 2}, {"n": 3}]}),
    ("Picks", {"picks": [{"label": "b"}, {"label": "b", "other": [1]}, {"kindName": "a"}]}),
    ("Picks", {"picks": [{"kindName": "\ud800", "size": 1}, {"label": "\ud800"}, {"n": 1, "x": "\ud800"}]}),
    ("Picks", {"picks": [{"zz": 1}, {}, {"size": 1}, {"kind_name": "a", "size": 1}]}),
    ("Mixed", {"so": "s", "oa": {"x": 1}, "io": "z"}),
    ("Mixed", {"so": {"a": 1}, "oa": [1], "io": 2}),
    ("Checked", {"n": 1}),
    ("Checked", {"n": 0}),
    ("HoldsChecked", {"k": {"n": 0}}),
    ("Asserting", {"n": 1}),
    ("Asserting", {"n": -1}),
    ("Required", {"laneId": "a", "landedAt": None}),
    ("Required", {"laneId": "a"}),
    ("Lenient", {"lane_id": "a", "other": [1, 2]}),
    ("Outer", {"inner": {"nVal": 1}, "byKey": {"a": {"nVal": 2}}}),
    ("Outer", {"inner": {"nVal": 1, "extra": 0}}),
    ("LeaseAnswer", {"leaseId": "l", "state": "held", "holders": [{"holderId": "h", "expiresAt": 1}]}),
    ("Defaults", {"maybeLeaf": None, "maybeColor": None, "color": "red"}),
    (
        "Defaults",
        {
            "maybeLeaf": {"leafName": "x"},
            "maybeColor": "blue",
            "color": "red",
            "leaves": [],
            "byName": {"a": {"leafName": "b", "n": 3}},
            "holes": [1, None],
            "litOrInt": "a",
            "noneFirst": "s",
            "ids": [3, 3],
            "notANumber": 1.5,
            "colorOrInt": "blue",
            "spec": None,
            "pair": [1],
            "table": {},
            "maybePair": [1, "x"],
        },
    ),
]


@pytest.mark.parametrize(("name", "raw"), DECODE_CASES)
def test_fast_decode_answers_like_the_old_path(name: str, raw: object) -> None:
    codec = codec_of(getattr(types, name))
    _same_decode(codec, raw)
    _same_decode(codec, freeze_json(raw))


def test_fast_decode_answers_like_the_old_path_for_derived_and_deep_values() -> None:
    vocab = codec_of(types.Vocab)
    _same_decode(vocab, {"color": types.Color.BLUE, "s": types.Color.RED, "i": types.Color.RED})
    _same_decode(vocab, {"opaque": OpaqueJson.of([1, 2]), "anyValue": OpaqueJson.of({"a": 1})})
    _same_decode(vocab, {1: 2})
    _same_decode(vocab, {"bare": {"x": {1, 2}}})
    deep: object = 1
    for _ in range(205):
        deep = [deep]
    _same_decode(vocab, {"anyValue": deep})
    _same_decode(vocab, {"ti": deep})


@dataclasses.dataclass(frozen=True, kw_only=True)
class _Plain:
    """A row type whose constructor is written by hand (not a defrecord expansion) -- the fast path builds it through the constructor."""

    n: int
    tags: tuple[str, ...] = ()


def test_bare_construction_equals_the_constructor_for_records() -> None:
    # A type whose constructor the defrecord expansion wrote is built by the fast path without the constructor -- down to the field order (vars), the same as via the constructor.
    row = row_codec_of(types.PlainRecord)
    made = row.decode({"n": 3})
    assert _typed(made) == _typed(types.PlainRecord(n=3))
    plain = row_codec_of(_Plain)
    assert _typed(plain.decode({"n": 1})) == _typed(_Plain(n=1))
    assert _typed(plain.decode({"n": 1, "tags": ["a"]})) == _typed(_Plain(n=1, tags=("a",)))


ENCODE_VALUES: list[object] = [
    types.Vocab(),
    types.Vocab(s="Grüße €", f=1e-7, i=True, fi=1e16, oi=None, ti=(1, 2), fs=frozenset({"b", "a"})),
    types.Vocab(f=float("nan"), u="x", cs=types.Color.BLUE, arr=("a",), bare={"k": (1, 2.5e-5)}),
    types.Vocab(any_value={1: "a", None: 2}, di={"a": 1}, opaque=OpaqueJson.of({"x": [1, 2]})),
    types.Vocab(s="\ud800"),
    types.Vocab(any_value={1, 2}),
    types.Arms(ab=types.ArmB(x=1, y=2), da={"k": 1}),
    types.Mixed(so=OpaqueJson.of("s"), oa=types.ArmA(x=1), io=object()),
    types.Defaults(maybe_leaf=None, maybe_color=None, color=types.Color.RED),
    types.Defaults(maybe_leaf=types.Leaf(leaf_name="x"), maybe_color=types.Color.BLUE, color=types.Color.RED,
                   not_a_number=0.5, infinite=-1e300, pair=(1, "a"), maybe_pair=(1, "x")),
]


@pytest.mark.parametrize("value", ENCODE_VALUES)
def test_fast_text_writes_the_same_bytes_as_the_old_path(value: object) -> None:
    _same_text(codec_of(type(value)), value)


ROW_VALUES: list[object] = [
    types.PlainRecord(n=1),
    _Plain(n=2, tags=("a", "ü€")),
    _Plain(n=True, tags=("a", 1)),  # type: ignore[arg-type]  # a sample of writing values that do not match the type the same as the previous path
]


@pytest.mark.parametrize("value", ROW_VALUES)
def test_fast_row_text_and_decode_round_trip_like_the_old_path(value: object) -> None:
    codec = row_codec_of(type(value))
    _same_text(codec, value)
    _same_decode(codec, json.loads(_json_text(codec.node.encode(value, True))))


def test_fast_path_reads_frozen_nested_and_ignored_fields_without_plain(monkeypatch: pytest.MonkeyPatch) -> None:
    """Slotted defrecord / defwire with nested FrozenMap, tuple, omitted optional fields, ignored extra fields, and multi-arm unions
    must decode directly on the fast path without calling _plain."""
    plain_calls = 0
    real_plain = wire_codec._plain

    def counting_plain(value: object, room: int = wire_codec._DEPTH_LIMIT) -> object:
        nonlocal plain_calls
        plain_calls += 1
        return real_plain(value, room)

    monkeypatch.setattr(wire_codec, "_plain", counting_plain)

    nested_row = row_codec_of(types.NestedRow)
    full = freeze_json(
        {
            "id": "r-1",
            "color": "blue",
            "current": {"key": "k-1", "rank": 2, "note": "ok"},
            "history": [{"key": "k-0", "rank": 1}, {"key": "k-1", "rank": 2, "note": None}],
            "tags": ["a", "b"],
        }
    )
    sparse_with_extra = freeze_json(
        {
            "id": "r-2",
            "color": "red",
            "current": {"key": "k-2", "rank": 0},
            "extra_scalar": 42,
            "extra_nested": {"nested_list": [1, "x", None], "nested_map": {"a": True}},
        }
    )
    for raw in (full, sparse_with_extra):
        made = nested_row.decode(raw)
        assert isinstance(made, types.NestedRow)
        assert plain_calls == 0, f"unexpected _plain calls: {plain_calls}"
        assert _typed(made) == _typed(_old_decode(nested_row, raw))
        plain_calls = 0

    # defwire with nested FrozenMap / tuple, :unknown :ignore with extra fields, and multi-arm object union with FrozenMap.
    for cls, payload in (
        (types.LeaseAnswer, {"leaseId": "l-1", "state": "held", "holders": [{"holderId": "h-1", "expiresAt": 1.5}]}),
        (types.Lenient, {"lane_id": "L", "extra": {"a": [1, "b"]}}),
        (types.Arms, {"ab": {"x": 1, "y": 2}, "da": {"k": 3}}),
        (types.Arms, {"ab": {"x": 1}}),
        (types.Outer, {"inner": {"nVal": 1}, "byKey": {"a": {"nVal": 2}}}),
    ):
        codec = codec_of(cls)
        frozen = freeze_json(payload)
        made = codec.decode(frozen)
        assert isinstance(made, cls)
        assert plain_calls == 0, f"{cls.__name__} called _plain {plain_calls} times"
        assert _typed(made) == _typed(_old_decode(codec, frozen))
        plain_calls = 0


def test_ignored_unknown_fields_preserve_old_path_errors_and_edge_cases() -> None:
    """Unknown fields on :unknown :ignore / row_codec_of must still reject non-JSON values, lone surrogates, deep nesting, and non-str keys the same as _plain."""
    nested_row = row_codec_of(types.NestedRow)
    lenient = codec_of(types.Lenient)
    deep: object = 1
    for _ in range(205):
        deep = [deep]
    for codec, base in (
        (nested_row, {"id": "r-1", "color": "red"}),
        (lenient, {"lane_id": "L"}),
    ):
        _same_decode(codec, {**base, "extra": {1, 2}})
        _same_decode(codec, {**base, "extra": "\ud800"})
        _same_decode(codec, {**base, "extra": {"inner": "\ud800"}})
        _same_decode(codec, {**base, "extra": ["ok", "\ud800"]})
        _same_decode(codec, {**base, "extra": deep})
        _same_decode(codec, {**base, 1: "numeric-key"})
        _same_decode(codec, freeze_json({**base, "extra": "\ud800"}))
        _same_decode(codec, freeze_json({**base, "extra": deep}))
    # FrozenMap direct membership and get
    fm = FrozenMap({"a": 1, "b": None})
    assert "a" in fm and "b" in fm and "c" not in fm
    assert fm.get("a") == 1 and fm.get("b", 9) is None and fm.get("c") is None and fm.get("c", 9) == 9


def test_a_union_arm_that_lacks_a_required_field_is_refused_without_the_slow_copy(monkeypatch: pytest.MonkeyPatch) -> None:
    """An arm whose required wire name is absent from the object is refused before any field is read: _fast_fallback (the _plain copy and decode_counted again) is not called for it.
    Before this, every arm that was not the right one but had the fields of the object (an :ignore arm, or an arm with more fields) went through _fast_fallback."""
    calls: list[str] = []
    original = wire_codec._WireNode._fast_fallback

    def counting(self: wire_codec._WireNode, value: object, room: int) -> object:
        calls.append(self.wire_type.__name__)
        return original(self, value, room)

    monkeypatch.setattr(wire_codec._WireNode, "_fast_fallback", counting)
    codec = codec_of(types.Picks)
    for text, kind in (
        ('{"picks":[{"kindName":"a","size":1}]}', types.PickA),
        ('{"picks":[{"label":"b","count":2}]}', types.PickB),
        ('{"picks":[{"label":"b"}]}', types.PickB),
        ('{"picks":[{"n":3}]}', types.OutsideArm),
    ):
        decoded = codec.decode_json(text)
        assert type(decoded.picks[0]) is kind, text
    assert calls == []
    refused = codec.decode_json('{"picks":[{"zz":1}]}')  # no arm has its required field: every arm refuses on the names alone
    assert type(refused).__name__ == "Malformed"
    assert calls == []
