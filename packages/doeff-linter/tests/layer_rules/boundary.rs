//! Boundary parts, environment branches, and the layers and places where mappings are not allowed.

use super::*;

/// A world_repo declaring boundary parts (:boundary-parts) (`parts` is the list of :boundary-parts elements, `enable` is the list of rules).
fn boundary_repo(files: &[(&str, String)], parts: &str, enable: &str) -> tempfile::TempDir {
    let dir = world_repo_with(files, "", enable);
    declare_boundary_parts(&dir, parts);
    dir
}

/// Add boundary parts (:boundary-parts — `parts` is the list of elements) to a temporary repo's architecture.hy.
fn declare_boundary_parts(dir: &tempfile::TempDir, parts: &str) {
    let arch_path = dir.path().join("architecture.hy");
    let text = std::fs::read_to_string(&arch_path)
        .unwrap()
        .replace(":foundation foundation", &format!(":foundation foundation\n  :edge-mark \"real_world\"\n  :boundary-parts [{}]", parts));
    std::fs::write(&arch_path, text).unwrap();
}

/// Inside a boundary-part (:boundary-parts) module, DOEFF106 does not hit raw side effects of the declared :touches kinds
/// — raw side effects outside the kinds, and modules with no declaration, hit as before. The same for files inside layers and files outside the layer locations.
#[test]
fn boundary_parts_allow_only_the_declared_touches() {
    let bench = "(import socket)\n(import time)\n(import subprocess)\n\
                 (defn open-one [] (socket.socket))\n(defn now [] (time.time))\n(defn spawn [] (subprocess.run [\"true\"]))\n";
    let files = [
        ("app/billing/entry/bench.hy", tags("billing", "entry") + bench),
        ("app/billing/entry/other.hy", tags("billing", "entry") + "(import socket)\n(defn open-one [] (socket.socket))\n"),
        ("app/tools/probe.hy", bench.to_string()),
    ];
    let parts = r#"(boundary-part "app.billing.entry.bench" :touches [network clock] :reason "an edge rig that fires at a real listener")
                   (boundary-part "app.tools.probe" :touches [network clock] :reason "an entry run by a person")"#;
    let dir = boundary_repo(&files, parts, "[\"DOEFF106\"]");
    let (_, report) = editor(dir.path());
    assert_eq!(
        keys(&report, "DOEFF106"),
        vec![
            "app/billing/entry/bench.hy::DOEFF106::spawn::subprocess.run",
            "app/billing/entry/other.hy::DOEFF106::open_one::socket.socket",
            "app/tools/probe.hy::DOEFF106::spawn::subprocess.run",
        ],
        "the declared network and clock do not hit; process outside the kinds and a module with no declaration do: {}",
        report
    );
}

/// Inside a boundary-part (:boundary-parts) module, raw calls to the touch targets declared in :touches (time.time -> clock) do not hit
/// DOEFF151 either (the same mapping as DOEFF106 — the place that passes the raw clock is one declaration of the part). Counterexamples = a module with no declaration, a part without
/// clock in :touches, and time.time in an undeclared file outside the layer locations, and even inside a part a call that is not a raw side effect (the effect Now) hits.
/// A single-file run (the editor shape passing pre-save contents on stdin) reads the same declaration.
#[test]
fn retired_calls_skip_only_the_raw_calls_a_boundary_part_declares() {
    let stamp = "(defk stamp [] (time.time))\n";
    let files = [
        ("app/billing/entry/bench.hy", format!("{}(defk later [] (Now))\n", stamp)),
        ("app/billing/entry/other.hy", stamp.to_string()),
        ("app/billing/entry/wire.hy", stamp.to_string()),
        ("app/tools/probe.hy", stamp.to_string()),
        ("app/tools/loose.hy", stamp.to_string()),
    ];
    let parts = r#"(boundary-part "app.billing.entry.bench" :touches [network clock] :reason "an edge rig that fires at a real listener")
                   (boundary-part "app.billing.entry.wire" :touches [network] :reason "an edge rig that does not read the clock")
                   (boundary-part "app.tools.probe" :touches [clock] :reason "an entry run by a person")"#;
    let dir = retired_repo(&files);
    declare_boundary_parts(&dir, parts);
    let (_, report) = editor(dir.path());
    assert_eq!(
        keys(&report, "DOEFF151"),
        vec![
            "app/billing/entry/bench.hy::DOEFF151::Now",
            "app/billing/entry/other.hy::DOEFF151::time.time",
            "app/billing/entry/wire.hy::DOEFF151::time.time",
            "app/tools/loose.hy::DOEFF151::time.time",
        ],
        "only time.time in a part that declares clock does not hit; time.time in a module with no declaration or in a part without clock, and Now inside a part, do: {}",
        report
    );
    let (_, stdout, stderr) =
        run(dir.path(), &["--output-format", "editor-json", "--no-log", "--stdin", "--path", "app/billing/entry/bench.hy"], Some(&files[0].1));
    let single: Value = serde_json::from_str(&stdout).unwrap_or_else(|e| panic!("not JSON ({}): {}\n{}", e, stdout, stderr));
    assert_eq!(keys(&single, "DOEFF151"), vec!["app/billing/entry/bench.hy::DOEFF151::Now"], "a single-file run also reads the part declaration: {}", single);
}

/// When a Hy definition in a :layers layer of the declaration (:environment-branches) compares with a value of an environment name or branches on a dry-run mark,
/// DOEFF168 hits as critical. Counterexamples = a comparison with a value that is not an environment name, and the same shape in a layer not in :layers (entry), do not hit.
#[test]
fn environment_branches_hit_only_in_the_declared_business_layers() {
    let files = [
        ("app/billing/core/rules.hy", tags("billing", "judgment") + "(defk total-of [mode total] (if (= mode \"emulated\") 0 total))\n"),
        ("app/billing/core/write.hy", tags("billing", "judgment") + "(defk write [dry-run] (when dry-run (return 0)) 1)\n"),
        ("app/billing/core/kinds.hy", tags("billing", "judgment") + "(defk kind-of [kind] (if (= kind \"message\") 0 1))\n"),
        ("app/billing/entry/wiring.hy", tags("billing", "entry") + "(defk choose [mode] (if (= mode \"production\") 1 0))\n"),
    ];
    let dir = world_repo_with(&files, "", "[\"DOEFF168\"]");
    let arch_path = dir.path().join("architecture.hy");
    let text = std::fs::read_to_string(&arch_path).unwrap().replace(
        ":foundation foundation",
        ":foundation foundation\n  :environment-branches {:values [\"production\" \"emulated\"] :flags [\"dry-run\"] :layers [core]}",
    );
    std::fs::write(&arch_path, text).unwrap();
    let (_, report) = editor(dir.path());
    assert_eq!(
        keys(&report, "DOEFF168"),
        vec!["app/billing/core/rules.hy::DOEFF168::value:emulated", "app/billing/core/write.hy::DOEFF168::flag:dry-run"],
        "a comparison with an environment name value and a branch on a dry-run mark in core hit; a value that is not an environment name and the entry layer do not: {}",
        report
    );
    let hit = violation(&report, "app/billing/core/rules.hy::DOEFF168::value:emulated");
    assert_eq!(hit["level"], "critical", "{}", hit);
}

/// If a `-` appears in a keyword field name of a match class pattern, it hits as critical in any Hy file in the layer locations
/// (a clause that never matches because Hy does not mangle keywords to attribute names). A field written with `_`, a positional-argument pattern, and a keyword in a clause body do not hit.
/// Inside a defk form it does not hit because doeff-hy rewrites field names to attribute names (doeff_hy/match_fields.py).
#[test]
fn hyphenated_fields_in_match_class_patterns_hit_in_every_layer() {
    let files = [
        ("app/billing/core/rules.hy", tags("billing", "judgment") + "(deff kind-of [r] (match r (Rec :ended-reason None) 0 _ 1))\n"),
        ("app/billing/entry/wiring.hy", tags("billing", "entry") + "(defhandler choose (Pick [r] (resume (match r (Rec :a-b 1) 0 _ 1))))\n"),
        ("app/billing/core/fixed.hy", tags("billing", "judgment") + "(deff kind-of [r] (match r (Rec :ended_reason None) 0 (Rec None 1) 2 _ (Rec :a-b 1)))\n"),
        ("app/billing/core/inside_defk.hy", tags("billing", "judgment") + "(defk kind-of [r] (match r (Rec :ended-reason None) 0 _ 1))\n"),
    ];
    let dir = world_repo_with(&files, "", "[\"DOEFF169\"]");
    let (_, report) = editor(dir.path());
    assert_eq!(
        keys(&report, "DOEFF169"),
        vec!["app/billing/core/rules.hy::DOEFF169::Rec:ended-reason", "app/billing/entry/wiring.hy::DOEFF169::Rec:a-b"],
        "a field name with `-` hits outside defk regardless of layer; a `_` field, positional arguments, a clause body, and inside defk do not: {}",
        report
    );
    let hit = violation(&report, "app/billing/core/rules.hy::DOEFF169::Rec:ended-reason");
    assert_eq!(hit["level"], "critical", "{}", hit);
}

/// In a layer that passes values only by type (the layer's :wire-free True — here core), a defwire declaration (DOEFF170), and a mapping in the type of :pre / :post and
/// defrecord fields (including a typed mapping) and a tuple with no content type (DOEFF171) hit as critical. The same shape in a layer with no declaration (entry), a typed
/// list of the same type as a typed defrecord, and a repo with the declaration removed do not hit (the judgment enters from the layer's declaration).
#[test]
fn wire_free_layer_forbids_defwire_and_maps() {
    let files = [
        (
            "app/billing/core/rules.hy",
            tags("billing", "judgment")
                + "(defwire InvoiceWire [] (#^ str id) (#^ JsonBody extra))\n(defrecord Invoice (#^ str id) (#^ dict extra))\n\
                   (defk total [invoices index]\n  {:pre [(: invoices (of list Invoice)) (: index (of dict str Invoice))] :post [(: % int)]}\n  0)\n",
        ),
        (
            "app/billing/core/clean.hy",
            tags("billing", "judgment") + "(defrecord Line (#^ str id) (#^ (of tuple str ...) tags))\n(defk ids [lines]\n  {:pre [(: lines (of list Line))] :post [(: % (of tuple str ...))]}\n  #())\n",
        ),
        (
            "app/billing/entry/wiring.hy",
            tags("billing", "entry") + "(defwire PageWire [] (#^ str id))\n(defk serve [body]\n  {:pre [(: body dict)] :post [(: % dict)]}\n  body)\n",
        ),
    ];
    let dir = world_repo_with(&files, "", "[\"DOEFF170\", \"DOEFF171\"]");
    let path = dir.path().join("architecture.hy");
    let declared = std::fs::read_to_string(&path).unwrap();
    std::fs::write(&path, declared.replace("(layer core :roles [judgment] :imports [core])", "(layer core :roles [judgment] :imports [core] :wire-free True)")).unwrap();
    let (_, report) = editor(dir.path());
    assert_eq!(keys(&report, "DOEFF170"), vec!["app/billing/core/rules.hy::DOEFF170::wire:InvoiceWire"], "{}", report);
    assert_eq!(
        keys(&report, "DOEFF171"),
        vec![
            "app/billing/core/rules.hy::DOEFF171::field:Invoice.extra",
            "app/billing/core/rules.hy::DOEFF171::field:InvoiceWire.extra",
            "app/billing/core/rules.hy::DOEFF171::pre:total:index"
        ],
        "a dict field in core (defrecord, defwire) and a :pre of a typed mapping hit; a typed list, a tuple of the same type, and the entry layer do not: {}",
        report
    );
    for key in ["app/billing/core/rules.hy::DOEFF170::wire:InvoiceWire", "app/billing/core/rules.hy::DOEFF171::pre:total:index"] {
        assert_eq!(violation(&report, key)["level"], "critical", "{}", key);
    }
    // Without the declaration, the same file does not hit (the layer's declaration is the entry of the judgment).
    std::fs::write(&path, declared).unwrap();
    let (_, report) = editor(dir.path());
    assert!(keys(&report, "DOEFF170").is_empty() && keys(&report, "DOEFF171").is_empty(), "{}", report);
}

/// DOEFF171 also hits Python-file fields (dataclass field annotations) of a layer that passes values only by type (previously it counted only Hy files, and
/// silently missed a Mapping[ field in a core .py). Three failure cases: a mapping field in a core .py fires / a .py that turns the same field into a class
/// with a name and field types does not fire / the same field in an entry-layer (no declaration) .py does not fire for DOEFF171, and DOEFF172 counts it.
#[test]
fn wire_free_layer_judges_python_dataclass_fields() {
    let dataclass = |body: &str| format!("from collections.abc import Mapping\nfrom dataclasses import dataclass\n\n\n@dataclass(frozen=True)\n{}", body);
    let files = [
        ("app/billing/core/views.py", dataclass("class Totals:\n    counts: Mapping[str, int]\n    lines: tuple\n    ids: tuple[str, ...]\n")),
        (
            "app/billing/core/typed.py",
            dataclass("class Count:\n    key: str\n    value: int\n\n\n@dataclass(frozen=True)\nclass Totals:\n    counts: tuple[Count, ...]\n"),
        ),
        ("app/billing/entry/page.py", dataclass("class Page:\n    counts: Mapping[str, int]\n")),
    ];
    let dir = world_repo_with(&files, "", "[\"DOEFF171\", \"DOEFF172\"]");
    let path = dir.path().join("architecture.hy");
    let declared = std::fs::read_to_string(&path).unwrap();
    std::fs::write(&path, declared.replace("(layer core :roles [judgment] :imports [core])", "(layer core :roles [judgment] :imports [core] :wire-free True)")).unwrap();
    let (_, report) = editor(dir.path());
    assert_eq!(
        keys(&report, "DOEFF171"),
        vec!["app/billing/core/views.py::DOEFF171::field:Totals.counts", "app/billing/core/views.py::DOEFF171::field:Totals.lines"],
        "a mapping field and a tuple with no content type in a core .py hit; a typed tuple, a field turned into a type, and an entry .py do not: {}",
        report
    );
    assert_eq!(violation(&report, "app/billing/core/views.py::DOEFF171::field:Totals.counts")["level"], "critical", "{}", report);
    assert_eq!(keys(&report, "DOEFF172"), vec!["app/billing/entry/page.py::DOEFF172::field:Page.counts"], "{}", report);
}

/// Smell of where mappings are placed (DOEFF172, major, warning — count only). It hits where a definition body outside a handler builds a mapping, and
/// mapping fields outside the layer that passes values only by type. Inside defhandler, a single point where :post is a mapping spelling, contract dictionaries, and fields of the layer that passes values only by type (DOEFF171's
/// territory) do not hit.
#[test]
fn dict_smells_count_built_maps_and_map_fields_outside_their_place() {
    let files = [
        (
            "app/billing/core/rules.hy",
            tags("billing", "judgment") + "(defrecord Invoice (#^ str id) (#^ dict extra))\n(defk index-of [rows]\n  {:pre [(: rows (of list Invoice))] :post [(: % int)]}\n  (len (dfor r rows r.id r)))\n",
        ),
        (
            "app/billing/entry/wiring.hy",
            tags("billing", "entry")
                + "(defrecord Page (#^ str id) (#^ (of dict str int) counts))\n\
                   (defk dump [page]\n  {:pre [(: page Page)] :post [(: % dict)]}\n  {\"id\" page.id})\n\
                   (defhandler with-cache [effect k]\n  (k {}))\n\
                   (defk serve [page]\n  {:pre [(: page Page)] :post [(: % int)]}\n  (len {:a 1}))\n",
        ),
    ];
    let dir = world_repo_with(&files, "", "[\"DOEFF172\"]");
    let path = dir.path().join("architecture.hy");
    let declared = std::fs::read_to_string(&path).unwrap();
    std::fs::write(&path, declared.replace("(layer core :roles [judgment] :imports [core])", "(layer core :roles [judgment] :imports [core] :wire-free True)")).unwrap();
    let (_, report) = editor(dir.path());
    assert_eq!(
        keys(&report, "DOEFF172"),
        vec![
            "app/billing/core/rules.hy::DOEFF172::built:index-of",
            "app/billing/entry/wiring.hy::DOEFF172::built:serve",
            "app/billing/entry/wiring.hy::DOEFF172::field:Page.counts"
        ],
        "building places and fields outside core hit; a :post that is a mapping dump, defhandler, and core fields do not: {}",
        report
    );
    let hit = violation(&report, "app/billing/entry/wiring.hy::DOEFF172::field:Page.counts");
    assert_eq!(hit["level"], "major", "{}", hit);
    assert_eq!(hit["severity"], "warning", "{}", hit);
}

/// Two failure cases of DOEFF172 — a definition that writes {…} in the position of a match pattern does not fire (a pattern does not build a value — previously it was
/// counted as "builds a mapping") / a definition that builds a mapping in the body of the same match fires.
#[test]
fn dict_smells_skip_match_patterns() {
    let files = [(
        "app/billing/entry/codec.hy",
        tags("billing", "entry")
            + "(defk detail-of [value]\n  {:pre [(: value dict)] :post [(: % str)] :tags {:context \"billing\" :role \"entry\"}}\n  (match value\n    {\"type\" \"call\"} \"call\"\n    _ \"other\"))\n\
               (defk counted [value]\n  {:pre [(: value dict)] :post [(: % int)] :tags {:context \"billing\" :role \"entry\"}}\n  (match value\n    {\"type\" \"call\"} (len {\"a\" 1})\n    _ 0))\n",
    )];
    let dir = world_repo_with(&files, "", "[\"DOEFF172\"]");
    let (_, report) = editor(dir.path());
    assert_eq!(keys(&report, "DOEFF172"), vec!["app/billing/entry/codec.hy::DOEFF172::built:counted"], "{{…}} in a pattern is not counted and a mapping in a body is: {}", report);
}

/// Two failure cases of DOEFF172 — a definition that has only a contract dictionary after the docstring does not fire (previously it counted the contract's metadata as
/// "a mapping built outside a handler") / a definition that builds a mapping in the body fires. :spells of :tags (the single-point claim that spells a wire shape) is not
/// counted outside core (here entry), and is counted even if claimed in the layer that passes values only by type (core).
#[test]
fn dict_smells_skip_the_contract_after_a_docstring_and_honour_spells_outside_core() {
    let files = [
        (
            "app/billing/entry/wire.hy",
            tags("billing", "entry")
                + "(defk note [n]\n  \"docstring comes first.\"\n  {:pre [(: n int)] :post [(: % str)] :tags {:context \"billing\" :role \"entry\"}}\n  (str n))\n\
                   (defk index-of [rows]\n  \"docstring comes first.\"\n  {:pre [(: rows list)] :post [(: % int)] :tags {:context \"billing\" :role \"entry\"}}\n  (len (dfor r rows r r)))\n\
                   (defk payload-text [n]\n  {:pre [(: n int)] :post [(: % str)] :tags {:context \"billing\" :role \"entry\" :spells \"json\"}}\n  (json.dumps {\"n\" n}))\n",
        ),
        (
            "app/billing/core/rules.hy",
            tags("billing", "judgment")
                + "(defk payload-text [n]\n  {:pre [(: n int)] :post [(: % str)] :tags {:context \"billing\" :role \"judgment\" :spells \"json\"}}\n  (json.dumps {\"n\" n}))\n",
        ),
    ];
    let dir = world_repo_with(&files, "", "[\"DOEFF172\"]");
    let path = dir.path().join("architecture.hy");
    let declared = std::fs::read_to_string(&path).unwrap();
    std::fs::write(&path, declared.replace("(layer core :roles [judgment] :imports [core])", "(layer core :roles [judgment] :imports [core] :wire-free True)")).unwrap();
    let (_, report) = editor(dir.path());
    assert_eq!(
        keys(&report, "DOEFF172"),
        vec!["app/billing/core/rules.hy::DOEFF172::built:payload-text", "app/billing/entry/wire.hy::DOEFF172::built:index-of"],
        "a definition with only a contract and :spells in entry do not fire; a mapping in the body and :spells in core do: {}",
        report
    );
}

/// A TypedDict declared as an external shape via top-level `(setattr Name "__doeff_tags__" (DefinitionTags ... :spells|:reads ...))`
/// does not emit DOEFF172 outside wire-free layers; undeclared TypedDicts, shapes outside BOUNDARY_FORMS, ordinary classes,
/// defrecords, and wire-free layers (DOEFF171) are judged as before.
#[test]
fn dict_smells_honour_declared_typed_dict_outside_core_only() {
    let files = [
        (
            "app/billing/entry/wire.hy",
            tags("billing", "entry")
                + "(import typing [TypedDict])\n\
                   (import doeff_hy._declarations [DefinitionTags])\n\
                   (defclass RunSpec [TypedDict] (#^ str name) (#^ (of dict str str) environ))\n\
                   (setattr RunSpec \"__doeff_tags__\" (DefinitionTags :context \"billing\" :role \"entry\" :spells \"json\"))\n\
                   (defclass PartialSpec [TypedDict :total False] (#^ (of dict str str) headers))\n\
                   (setattr PartialSpec \"__doeff_tags__\" (doeff_hy._declarations.DefinitionTags :context \"billing\" :role \"entry\" :reads \"http\"))\n\
                   (defclass Undeclared [TypedDict] (#^ (of dict str str) environ))\n\
                   (defclass UnknownShape [TypedDict] (#^ (of dict str str) environ))\n\
                   (setattr UnknownShape \"__doeff_tags__\" (DefinitionTags :context \"billing\" :role \"entry\" :spells \"yaml\"))\n\
                   (defclass Plain [] (#^ (of dict str str) environ))\n\
                   (setattr Plain \"__doeff_tags__\" (DefinitionTags :context \"billing\" :role \"entry\" :spells \"json\"))\n\
                   (defrecord Rec (#^ (of dict str str) environ))\n\
                   (setattr Rec \"__doeff_tags__\" (DefinitionTags :context \"billing\" :role \"entry\" :spells \"json\"))\n",
        ),
        (
            "app/billing/core/rules.hy",
            tags("billing", "judgment")
                + "(import typing [TypedDict])\n\
                   (import doeff_hy._declarations [DefinitionTags])\n\
                   (defclass CoreSpec [TypedDict] (#^ (of dict str str) environ))\n\
                   (setattr CoreSpec \"__doeff_tags__\" (DefinitionTags :context \"billing\" :role \"judgment\" :spells \"json\"))\n",
        ),
    ];
    let dir = world_repo_with(&files, "", "[\"DOEFF171\", \"DOEFF172\"]");
    let path = dir.path().join("architecture.hy");
    let declared = std::fs::read_to_string(&path).unwrap();
    std::fs::write(&path, declared.replace("(layer core :roles [judgment] :imports [core])", "(layer core :roles [judgment] :imports [core] :wire-free True)")).unwrap();
    let (_, report) = editor(dir.path());
    assert_eq!(
        keys(&report, "DOEFF172"),
        vec![
            "app/billing/entry/wire.hy::DOEFF172::field:Plain.environ",
            "app/billing/entry/wire.hy::DOEFF172::field:Rec.environ",
            "app/billing/entry/wire.hy::DOEFF172::field:Undeclared.environ",
            "app/billing/entry/wire.hy::DOEFF172::field:UnknownShape.environ",
        ],
        "declared TypedDicts are exempt from DOEFF172 outside core; undeclared, invalid shape, plain class, and defrecord still hit: {}",
        report
    );
    assert_eq!(
        keys(&report, "DOEFF171"),
        vec!["app/billing/core/rules.hy::DOEFF171::field:CoreSpec.environ"],
        "wire-free core still flags a declared TypedDict with DOEFF171: {}",
        report
    );
}

/// A boundary part names the allowed kinds (:touches — a closed vocabulary) and a reason (:reason). A missing one and a word outside the vocabulary are config errors that stop the run.
#[test]
fn boundary_parts_need_touches_and_a_reason() {
    let files = [("app/billing/entry/bench.hy", tags("billing", "entry") + "(defk run [] 1)\n")];
    let parts = r#"(boundary-part "app.billing.entry.bench" :touches [network])
                   (boundary-part "app.billing.entry.other" :touches [socket] :reason "outside the vocabulary")"#;
    let dir = boundary_repo(&files, parts, "[\"DOEFF106\"]");
    let (code, _, stderr) = run(dir.path(), &["--output-format", "editor-json", "--no-log"], None);
    assert_eq!(code, 2, "{}", stderr);
    assert!(stderr.contains("boundary-part app.billing.entry.bench has no :reason"), "{}", stderr);
    assert!(stderr.contains("socket in :touches of boundary-part app.billing.entry.other is not in the vocabulary"), "{}", stderr);
}

/// A boundary part's raw side effects are not hit by DOEFF106, but they remain as index evidence, so a deftest reaching the part needs the
/// :edge-mark mark at the edge (DOEFF133) — a test without the mark hits, and a test with the mark does not.
#[test]
fn tests_reaching_a_boundary_part_need_the_edge_mark() {
    let files = [
        ("app/billing/entry/bench.hy", tags("billing", "entry") + "(import socket)\n(defk open-one [] (socket.socket))\n"),
        (
            "app/billing/tests/test_bench.hy",
            "(import app.billing.entry.bench [open-one])\n\
             (deftest test-unmarked (<- s (open-one)) (assert s))\n\
             (deftest test-marked {:marks [\"real_world\"]} (<- s (open-one)) (assert s))\n"
                .to_string(),
        ),
    ];
    let parts = r#"(boundary-part "app.billing.entry.bench" :touches [network] :reason "an edge rig")"#;
    let dir = boundary_repo(&files, parts, "[\"DOEFF106\", \"DOEFF133\"]");
    let (_, report) = editor(dir.path());
    assert!(keys(&report, "DOEFF106").is_empty(), "the declared network does not hit: {}", report);
    assert_eq!(
        keys(&report, "DOEFF133"),
        vec!["app/billing/tests/test_bench.hy::DOEFF133::test_unmarked::edge"],
        "only a test without a mark that reaches the part hits: {}",
        report
    );
}
