"""A record a caller constructs, handed on as an argument, read through a field of it.

``(val apart (Apart :layers (layers-of bridge)))`` … ``(Spawn (held apart))`` — the record is built once
in a body and handed through functions to one that performs ``apart.layers``.  The reader keeps the
construction with the instance (``_Instance.construction``), so the field is the expression written
there, read in the scope it was written in: a Program built there, or the call of a ``partial`` an outer
caller wrote and handed in (``(partial turn-layers lane)``), read as the call of the function it holds.

What stays unread: a local bound to two constructions or bound again, a field left to its default, a
``partial`` that spreads its arguments.  Two constructions of the same type at two places are two values.
"""

import pytest
from doeff_effect_analyzer._program_effects import analyze_program, runs_where_performed

EFFECTS_PY = """\
from doeff import EffectBase


class Layered(EffectBase):
    pass


class Other(EffectBase):
    pass


class Stamp(EffectBase):
    pass
"""

RECORDS_PY = """\
from dataclasses import dataclass


@dataclass(frozen=True)
class Apart:
    tag: str
    layers: object


@dataclass(frozen=True)
class Defaulted:
    tag: str
    layers: object = None
"""

TURNS_HY = """\
(require doeff-hy.macros [defk <-])
(import functools [partial])
(import collections.abc [Callable])
(import doeff [Program])
(import doeff_core_effects [Spawn])
(import {pkg}.effects [Layered Other Stamp])
(import {pkg}.records [Apart Defaulted])

(defk layered []
  {:pre [] :post [(: % NoneType)]}
  (<- (Layered))
  None)

(defk other []
  {:pre [] :post [(: % NoneType)]}
  (<- (Other))
  None)

(defk root [apart]
  {:pre [(: apart Apart)] :post [(: % NoneType)]}
  (<- apart.layers)
  None)

(defk grounded [apart]
  {:pre [(: apart Apart)] :post [(: % NoneType)]}
  (<- (root apart))
  None)

(defk held [apart]
  {:pre [(: apart Apart)] :post [(: % NoneType)]}
  (<- (grounded apart))
  None)

(defk held-defaulted [apart]
  {:pre [(: apart Defaulted)] :post [(: % NoneType)]}
  (<- apart.layers)
  None)

(defk started-with-program []
  {:pre [] :post [(: % NoneType)]}
  (val apart (Apart :tag "a" :layers (layered)))
  (<- (Spawn (held apart)))
  None)

(defk turn-layers [lane bridge]
  {:pre [(: lane Program) (: bridge Program)] :post [(: % NoneType)]}
  (<- (Stamp))
  (<- lane)
  (<- bridge)
  None)

(defk started-with-partial [layers-of]
  {:pre [(: layers-of Callable)] :post [(: % NoneType)]}
  (val bridge (layered))
  (val apart (Apart :tag "p" :layers (layers-of bridge)))
  (<- (Spawn (held apart)))
  None)

(defk host []
  {:pre [] :post [(: % NoneType)]}
  (<- (started-with-partial (partial turn-layers (other))))
  None)

(defk host-spread [lanes]
  {:pre [(: lanes tuple)] :post [(: % NoneType)]}
  (<- (started-with-partial (partial turn-layers #* lanes)))
  None)

(defk two-constructions [flag]
  {:pre [(: flag bool)] :post [(: % NoneType)]}
  (if flag
      (setv apart (Apart :tag "x" :layers (layered)))
      (setv apart (Apart :tag "y" :layers (other))))
  (<- (Spawn (held apart)))
  None)

(defk bound-again []
  {:pre [] :post [(: % NoneType)]}
  (setv apart (Apart :tag "x" :layers (layered)))
  (setv apart (Apart :tag "y" :layers (other)))
  (<- (Spawn (held apart)))
  None)

(defk left-to-default []
  {:pre [] :post [(: % NoneType)]}
  (val apart (Defaulted :tag "d"))
  (<- (Spawn (held-defaulted apart)))
  None)

(defk first-site []
  {:pre [] :post [(: % NoneType)]}
  (val apart (Apart :tag "1" :layers (layered)))
  (<- (held apart))
  None)

(defk second-site []
  {:pre [] :post [(: % NoneType)]}
  (val apart (Apart :tag "2" :layers (other)))
  (<- (held apart))
  None)

(defk both-sites []
  {:pre [] :post [(: % NoneType)]}
  (<- (first-site))
  (<- (second-site))
  None)
"""


@pytest.fixture
def pkg(make_package) -> str:
    return make_package({"effects.py": EFFECTS_PY, "records.py": RECORDS_PY, "turns.hy": TURNS_HY})


def _read(pkg: str, program: str):
    """The effects that leave ``program`` with Spawn's child folded in, and the places left open."""
    residual = analyze_program(f"{pkg}.turns:{program}").residual_with(runs_where_performed)
    names = {cls.__name__ for cls in residual.effect_types}
    return names, [u.text for u in residual.unresolved]


# --------------------------------------------------------------------------- what is read


def test_a_field_written_as_a_program_is_read_where_the_record_was_constructed(pkg: str) -> None:
    """``(Spawn (held apart))`` → ``grounded`` → ``root`` performs ``apart.layers``: the field holds
    ``(layered)``, written where ``apart`` was constructed — Layered leaves, nothing is open."""
    names, unresolved = _read(pkg, "started_with_program")
    assert unresolved == []
    assert names >= {"Layered"}


def test_a_field_written_as_the_call_of_a_partial_an_outer_caller_wrote_is_read_as_its_function(
    pkg: str,
) -> None:
    """``host`` hands ``(partial turn-layers (other))``; the field is ``(layers-of bridge)``: read as
    ``turn-layers`` with ``lane`` = ``(other)`` (the host's scope) and ``bridge`` = ``(layered)`` (the
    constructing body's scope)."""
    names, unresolved = _read(pkg, "host")
    assert unresolved == []
    assert names >= {"Stamp", "Other", "Layered"}


# --------------------------------------------------------------------------- what stays unread


@pytest.mark.parametrize(
    "program",
    ["two_constructions", "bound_again", "left_to_default", "host_spread"],
)
def test_a_record_the_reader_cannot_pin_to_one_written_value_stays_unread(
    pkg: str, program: str
) -> None:
    """Two constructions, a local bound again, a field left to its default, a partial that spreads
    its arguments: the field is not one expression the reader can read, so the place stays open."""
    _, unresolved = _read(pkg, program)
    assert unresolved != []


def test_two_constructions_of_the_same_type_at_two_places_are_two_values(pkg: str) -> None:
    """``first-site`` and ``second-site`` hand ``held`` an ``Apart`` each: the read of ``held`` with
    one is not the read with the other — Layered and Other both leave."""
    names, unresolved = _read(pkg, "both_sites")
    assert unresolved == []
    assert names >= {"Layered", "Other"}
