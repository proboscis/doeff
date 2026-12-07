"""Callable fields taken out of a record's statically known tuple field.

A record handed to a Program (``bundle``) holds a tuple of parts (``parts``) fixed where the
module builds it; helper Programs pick a part by type (``isinstance``) or by a runtime
predicate (``(= one.path path)``) and hand back a callable field of it, which the caller
calls or hands on (``(<- (admit req))``).  Nothing here names a record type: the reader
follows a tuple field of a record it can read, over-approximating what a predicate it
cannot decide selects (every element that may pass), and keeps a tuple it cannot read as a
place it cannot follow.
"""

import pytest
from doeff_effect_analyzer._program_effects import analyze_program

pytest.importorskip("hy")
pytest.importorskip("doeff_hy")

EFFECTS_PY = """\
from doeff import EffectBase


class Mark(EffectBase):
    pass


class Tick(EffectBase):
    pass


class Extra(EffectBase):
    pass
"""

RECORDS_PY = """\
from dataclasses import dataclass


@dataclass(frozen=True)
class ReadPart:
    path: str
    answer: object


@dataclass(frozen=True)
class AdmitPart:
    admit: object


@dataclass(frozen=True)
class ReactPart:
    react: object


@dataclass(frozen=True)
class Bundle:
    parts: tuple
"""

APP_HY = """\
(require doeff-hy.macros [defk])
(import {pkg}.effects [Mark Tick Extra])
(import {pkg}.records [Bundle ReadPart AdmitPart ReactPart])

(defk read-a [req]
  {:pre [(: req int)] :post [(: % int)] :tags {:context "analyzer-test" :role "program"}}
  (<- (Mark))
  1)

(defk read-b [req]
  {:pre [(: req int)] :post [(: % int)] :tags {:context "analyzer-test" :role "program"}}
  (<- (Tick))
  2)

(defk admit-it [req]
  {:pre [(: req int)] :post [(: % int)] :tags {:context "analyzer-test" :role "program"}}
  (<- (Mark))
  3)

(defk react-it [req]
  {:pre [(: req int)] :post [(: % int)] :tags {:context "analyzer-test" :role "program"}}
  (<- (Tick))
  4)

(defk leaky-read [req]
  {:pre [(: req int)] :post [(: % int)] :tags {:context "analyzer-test" :role "program"}}
  (<- (Extra))
  5)

(setv BUNDLE (Bundle :parts #((ReadPart :path "/a" :answer read-a) (ReadPart :path "/b" :answer read-b)
                              (AdmitPart :admit admit-it) (ReactPart :react react-it))))
(setv LEAKY-BUNDLE (Bundle :parts #((ReadPart :path "/a" :answer read-a) (ReadPart :path "/b" :answer leaky-read)
                                    (AdmitPart :admit admit-it) (ReactPart :react react-it))))
(setv ADMIT-ONLY (Bundle :parts #((AdmitPart :admit admit-it))))

; The helpers are never called; their contracts only need to be well formed.
(defk reacting-of [bundle]
  {:pre [(: bundle Bundle)] :post [(: % (| ReactPart None))] :tags {:context "analyzer-test" :role "program"}}
  (next (gfor part bundle.parts :if (isinstance part ReactPart) part) None))

(defk admit-of [bundle]
  {:pre [(: bundle Bundle)] :post [(: % (| int None))] :tags {:context "analyzer-test" :role "program"}}
  (next (gfor part bundle.parts :if (isinstance part AdmitPart) part.admit) None))

(defk hosted-of [bundle]
  {:pre [(: bundle Bundle)] :post [(: % tuple)] :tags {:context "analyzer-test" :role "program"}}
  (tuple (gfor part bundle.parts :if (isinstance part ReadPart) part)))

(defk answer-of [hosted path]
  {:pre [(: hosted tuple) (: path str)] :post [(: % (| int None))] :tags {:context "analyzer-test" :role "program"}}
  (next (gfor one hosted :if (= one.path path) one.answer) None))

(defk staged [admit req]
  {:pre [(: admit (| int None)) (: req int)] :post [(: % int)] :tags {:context "analyzer-test" :role "program"}}
  (when (is-not admit None)
    (<- (admit req)))
  0)

(defk route [bundle path]
  {:pre [(: bundle Bundle) (: path str)] :post [(: % int)] :tags {:context "analyzer-test" :role "program"}}
  (<- hosted (hosted-of bundle))
  (<- answer (answer-of hosted path))
  (<- admit (admit-of bundle))
  (<- reacting (reacting-of bundle))
  (when (is-not answer None)
    (<- (answer 1)))
  (<- (staged admit 1))
  (when (is-not reacting None)
    (<- (staged reacting.react 1)))
  0)

(defk entry []
  {:pre [] :post [(: % int)] :tags {:context "analyzer-test" :role "program"}}
  (<- (route BUNDLE "/a"))
  0)

(defk entry-leaky []
  {:pre [] :post [(: % int)] :tags {:context "analyzer-test" :role "program"}}
  (<- (route LEAKY-BUNDLE "/a"))
  0)

(defk entry-admit-only []
  {:pre [] :post [(: % int)] :tags {:context "analyzer-test" :role "program"}}
  (<- (route ADMIT-ONLY "/a"))
  0)

(defk entry-dynamic [bundle]
  {:pre [(: bundle Bundle)] :post [(: % int)] :tags {:context "analyzer-test" :role "program"}}
  (<- (route bundle "/a"))
  0)
"""


@pytest.fixture
def pkg(make_package) -> str:
    return make_package({"effects.py": EFFECTS_PY, "records.py": RECORDS_PY, "app.hy": APP_HY})


def _names(report) -> set[str]:
    return {name.rsplit(".", 1)[-1] for name in report.effect_names}


def test_callables_taken_out_of_a_static_tuple_field_are_followed(pkg: str) -> None:
    report = analyze_program(f"{pkg}.app:entry")

    assert report.unresolved == (), report.to_dict()
    assert _names(report) == {"Mark", "Tick"}


def test_every_part_a_runtime_predicate_may_pick_is_followed(pkg: str) -> None:
    # Counter-example (gap): one candidate of the predicate filter performs an effect the
    # others do not; it must show in the effects, not be dropped with the candidate set.
    report = analyze_program(f"{pkg}.app:entry_leaky")

    assert report.unresolved == (), report.to_dict()
    assert _names(report) == {"Mark", "Tick", "Extra"}


def test_a_record_without_the_picked_part_performs_nothing_for_it(pkg: str) -> None:
    report = analyze_program(f"{pkg}.app:entry_admit_only")

    assert report.unresolved == (), report.to_dict()
    assert _names(report) == {"Mark"}


def test_a_tuple_the_reader_cannot_read_stays_unresolved(pkg: str) -> None:
    # Counter-example: the record is a parameter nothing binds — the picked callables are
    # places the reader cannot follow, never dropped as performing nothing.
    report = analyze_program(f"{pkg}.app:entry_dynamic")

    assert report.unresolved != (), report.to_dict()
