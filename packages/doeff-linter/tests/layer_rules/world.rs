//! World handlers: where they are listed and placed, what a test reaches, contract tests, the world catalog, and the forms of tests.

use super::*;

/// A repo that writes the allow-list (:world-handlers) (layers core, foundation, entry, and service billing).
fn world_repo(files: &[(&str, String)]) -> tempfile::TempDir {
    world_repo_with(files, "", "[\"DOEFF106\", \"DOEFF131\"]")
}

/// R1: in a repo that writes an allow-list, raw I/O is allowed only in the modules of the list's definitions (not allowed by layer — entry and
/// foundation modules not in the list also hit), and only the list's definitions may name doeff's real-I/O handlers in :wraps (DOEFF131).
#[test]
fn world_handler_list_limits_raw_io_and_wrapped_handlers() {
    let files = [
        (
            "app/foundation/host.hy",
            tags("shared", "foundation")
                + "(import httpx)\n(import doeff_core_effects._os_file [os-file-handler])\n(import doeff_core_effects._file_effects [ReadText])\n\
                   (defk with-host [body] (with-handlers [os-file-handler (fn [] (httpx.AsyncClient))] body))\n\
                   (defk token-in-file [path] (with-handlers [os-file-handler] (ReadText path)))\n",
        ),
        (
            "app/foundation/unreachable.hy",
            tags("shared", "foundation") + "(import httpx)\n(import urllib.parse)\n(defn refuse [u] (raise (httpx.ConnectError (urllib.parse.quote u))))\n",
        ),
        ("app/foundation/sockets.hy", tags("shared", "foundation") + "(import socket)\n(defn open-one [] (socket.socket))\n"),
        (
            "app/billing/entry/main.hy",
            tags("billing", "entry")
                + "(import httpx)\n(import doeff_core_effects._os_file [os-file-handler])\n\
                   (defn fetch [] (httpx.get \"http://x\"))\n(defk run [body] (with-handlers [os-file-handler] body))\n",
        ),
        ("app/billing/entry/good.hy", tags("billing", "entry") + "(import app.foundation.host [with-host])\n(defk ok [body] (with-host body))\n"),
    ];
    let dir = world_repo(&files);
    let (_, report) = editor(dir.path());
    let raw = keys(&report, "DOEFF106");
    assert_eq!(
        raw,
        vec!["app/billing/entry/main.hy::DOEFF106::fetch::httpx.get", "app/foundation/sockets.hy::DOEFF106::open_one::socket.socket"],
        "the list's module (host), and httpx and urllib.parse (unreachable) used only as exception types, do not hit: {}",
        report
    );
    assert!(violation(&report, "app/billing/entry/main.hy::DOEFF106::fetch::httpx.get")["message"].as_str().unwrap().contains(":world-handlers"));
    let named = keys(&report, "DOEFF131");
    assert_eq!(
        named,
        vec![
            "app/billing/entry/main.hy::DOEFF131::run::world::doeff_core_effects._os_file:os-file-handler",
            "app/foundation/host.hy::DOEFF131::token_in_file::world::doeff_core_effects._os_file:os-file-handler",
        ],
        "inside the list's definition with-host does not hit; a definition not in the list in the same module, and entry, do hit: {}",
        report
    );
    let found = violation(&report, "app/foundation/host.hy::DOEFF131::token_in_file::world::doeff_core_effects._os_file:os-file-handler");
    assert_eq!(found["severity"], "error");
    assert_eq!(found["level"], "critical");
}

/// The route-following of DOEFF107 does not enter the allow-list (:world-handlers) definitions. The list's with-host and a make-client
/// not in the list reach the same raw side effect (httpx.AsyncClient) — with-host calls make-client inside. `entry` is the body of the entry module.
fn via_repo(entry: &str) -> tempfile::TempDir {
    let files = [
        ("app/foundation/client.hy", tags("shared", "foundation") + "(import httpx)\n(defk make-client [] (httpx.AsyncClient))\n"),
        (
            "app/foundation/host.hy",
            tags("shared", "foundation") + "(import app.foundation.client [make-client])\n(defk with-host [body] (make-client) body)\n",
        ),
        (
            "app/billing/entry/main.hy",
            tags("billing", "entry") + "(import app.foundation.host [with-host])\n(import app.foundation.client [make-client])\n" + entry,
        ),
    ];
    world_repo_with(&files, "", "[\"DOEFF107\"]")
}

/// The DOEFF107 key that hit definition `name` of the entry module.
fn via_keys_of(report: &Value, name: &str) -> Vec<String> {
    keys(report, "DOEFF107").into_iter().filter(|k| k.starts_with(&format!("app/billing/entry/main.hy::DOEFF107::{}::", name))).collect()
}

#[test]
fn via_through_a_declared_world_handler_is_not_reported() {
    let dir = via_repo("(defk run [body] (with-host body))\n");
    let (_, report) = editor(dir.path());
    assert!(via_keys_of(&report, "run").is_empty(), "beyond the list's with-host is with-host's responsibility: {}", report);
}

#[test]
fn via_through_an_undeclared_definition_is_reported() {
    let dir = via_repo("(defk run [] (make-client))\n");
    let (_, report) = editor(dir.path());
    let found = via_keys_of(&report, "run");
    assert_eq!(found.len(), 1, "a route through make-client, which is not in the list, hits: {}", report);
    assert!(found[0].contains("make-client") && found[0].ends_with("httpx.AsyncClient"), "{:?}", found);
}

#[test]
fn via_is_reported_when_an_undeclared_path_exists_beside_a_declared_one() {
    // It calls the list's with-host first, so following without stopping would let the with-host>make-client route take the same evidence first — even after stopping,
    // it hits via the make-client route that does not go through the list
    let dir = via_repo("(defk run [body] (with-host body) (make-client))\n");
    let (_, report) = editor(dir.path());
    let found = via_keys_of(&report, "run");
    assert_eq!(found.len(), 1, "a route that does not go through the list hits: {}", report);
    assert!(!found[0].contains("with-host"), "the route does not include the list's definition: {:?}", found);
}

/// R2: the allow-list definitions exist and are in a module of layer foundation (DOEFF132 — the position is the list element in architecture.hy).
#[test]
fn world_handler_list_entries_exist_in_the_foundation_layer() {
    let files = [
        ("app/foundation/host.hy", tags("shared", "foundation") + "(defk with-host [body] body)\n"),
        ("app/billing/entry/main.hy", tags("billing", "entry") + "(defk run [body] body)\n"),
    ];
    let extra = r#"
                   (world-handler "app.foundation.host:gone" :touches [file])
                   (world-handler "app.billing.entry.main:run" :touches [file])
                   (world-handler "app.foundation.nowhere:x" :touches [file])"#;
    let dir = world_repo_with(&files, extra, "[\"DOEFF132\"]");
    let (_, report) = editor(dir.path());
    assert_eq!(
        keys(&report, "DOEFF132"),
        vec![
            "architecture.hy::DOEFF132::app.billing.entry.main:run",
            "architecture.hy::DOEFF132::app.foundation.host:gone",
            "architecture.hy::DOEFF132::app.foundation.nowhere:x",
        ],
        "an existing foundation with-host does not hit: {}",
        report
    );
    let misplaced = violation(&report, "architecture.hy::DOEFF132::app.billing.entry.main:run");
    assert!(misplaced["message"].as_str().unwrap().contains("is in layer entry"), "{}", misplaced);
    assert_eq!(misplaced["level"], "critical");
    assert!(violation(&report, "architecture.hy::DOEFF132::app.foundation.host:gone")["message"].as_str().unwrap().contains("has no definition gone"));
    let line = std::fs::read_to_string(dir.path().join("architecture.hy")).unwrap().lines().position(|l| l.contains("app.foundation.host:gone")).unwrap();
    assert_eq!(violation(&report, "architecture.hy::DOEFF132::app.foundation.host:gone")["range"]["start"]["line"], line);
}

/// DOEFF132 with `:world-handler-places`: additional foundation dir patterns outside `:root` (both flat `<pkg>/foundation` and two-level `<pkg>/*/foundation`)
/// are accepted as allow-list locations, while still requiring the file and Hy definition to exist and rejecting non-foundation dirs and excluded `tests/` dirs.
#[test]
fn world_handler_places_accepts_extra_foundation_dirs_and_rejects_others() {
    let files = [
        ("app/foundation/host.hy", tags("shared", "foundation") + "(defk with-host [body] body)\n"),
        ("app/billing/entry/main.hy", tags("billing", "entry") + "(defk run [body] body)\n"),
        ("agent-env/cli/agora_cli/foundation/http.hy", "(defk http-answerers [env] env)\n".to_string()),
        ("agent-env/cli/agora_cli/daemon/foundation/stop.hy", "(defk request-clock [] 0)\n".to_string()),
        ("agent-env/cli/agora_cli/tell/entry/tell_main.hy", "(defk main [] 0)\n".to_string()),
        ("agent-env/cli/agora_cli/foundation/tests/test_http.hy", "(defk helper [] 0)\n".to_string()),
    ];
    let extra = r#"
                   (world-handler "agent-env.cli.agora_cli.foundation.http:http-answerers" :touches [http])
                   (world-handler "agent-env.cli.agora_cli.daemon.foundation.stop:request-clock" :touches [clock])
                   (world-handler "agent-env.cli.agora_cli.foundation.http:missing-def" :touches [http])
                   (world-handler "agent-env.cli.agora_cli.tell.entry.tell_main:main" :touches [http])
                   (world-handler "agent-env.cli.agora_cli.foundation.tests.test_http:helper" :touches [http])
                   (world-handler "agent-env.cli.agora_cli.foundation.nowhere:x" :touches [http])
                   (world-handler "app.billing.entry.main:run" :touches [file])"#;
    let dir = world_repo_with(&files, extra, "[\"DOEFF132\", \"DOEFF104\", \"DOEFF114\"]");
    let arch_path = dir.path().join("architecture.hy");
    let text = std::fs::read_to_string(&arch_path).unwrap().replace(
        ":foundation foundation",
        ":foundation foundation\n  :world-handler-places [\"agent-env/cli/agora_cli/foundation\" \"agent-env/cli/agora_cli/*/foundation\"]",
    );
    std::fs::write(&arch_path, &text).unwrap();
    let (_, report) = editor(dir.path());
    assert_eq!(
        keys(&report, "DOEFF132"),
        vec![
            "architecture.hy::DOEFF132::agent-env.cli.agora_cli.foundation.http:missing-def",
            "architecture.hy::DOEFF132::agent-env.cli.agora_cli.foundation.nowhere:x",
            "architecture.hy::DOEFF132::agent-env.cli.agora_cli.foundation.tests.test_http:helper",
            "architecture.hy::DOEFF132::agent-env.cli.agora_cli.tell.entry.tell_main:main",
            "architecture.hy::DOEFF132::app.billing.entry.main:run",
        ],
        "level-1 and level-2 agent-env foundation handlers pass DOEFF132 while missing definitions, non-foundation dirs, and excluded test dirs fail: {}",
        report
    );
    assert!(
        violation(&report, "architecture.hy::DOEFF132::agent-env.cli.agora_cli.foundation.http:missing-def")["message"]
            .as_str()
            .unwrap()
            .contains("has no definition missing-def")
    );
    // Files under `:world-handler-places` are NOT pulled into the layer rules (DOEFF104/DOEFF114).
    assert!(keys(&report, "DOEFF104").is_empty(), "extra foundation places must not enter layer rules: {}", report);
    assert!(keys(&report, "DOEFF114").is_empty(), "extra foundation places must not enter layer placement rules: {}", report);

    // Malformed `:world-handler-places` (two `*` segments) is a declaration error (exit code 2).
    let bad = text.replace("agent-env/cli/agora_cli/*/foundation", "agent-env/*/agora_cli/*/foundation");
    std::fs::write(&arch_path, bad).unwrap();
    let (code, _, stderr) = run(dir.path(), &["--output-format", "editor-json", "--no-log"], None);
    assert_eq!(code, 2, "{}", stderr);
    assert!(stderr.contains(":world-handler-places"), "{}", stderr);
}

/// DOEFF137, DOEFF133, and DOEFF106 with `:world-handler-places`: contract tests inside a sub-package root (e.g. `agent-env/cli/tests/` importing
/// `agora_cli.foundation.*` and `tests.*`) connect to `:world-handlers` entries spelled from the repo root, and `:world-handlers` permits raw I/O
/// in those foundation files under `:raw-io-roots`.
#[test]
fn world_handler_places_contract_tests_and_edge_kinds_follow_subroot_imports() {
    let files = [
        ("app/foundation/host.hy", tags("shared", "foundation") + "(defk with-host [body] body)\n"),
        (
            "agent-env/cli/agora_cli/foundation/http.hy",
            "(import httpx)\n(defk http-answerers [env] (httpx.AsyncClient))\n(defk untested-client [] (httpx.AsyncClient))\n".to_string(),
        ),
        (
            "agent-env/cli/agora_cli/daemon/foundation/stop.hy",
            "(import time)\n(defk request-clock [] (time.monotonic))\n".to_string(),
        ),
        (
            "agent-env/cli/agora_cli/tell/entry/tell_main.hy",
            "(import subprocess)\n(defk bad-entry [] (subprocess.run [\"true\"]))\n".to_string(),
        ),
        // Contract test helper and deftest inside the sub-package root `agent-env/cli`, importing via `agora_cli.*` and `tests.*`.
        (
            "agent-env/cli/tests/contract_handlers.hy",
            "(import agora_cli.foundation.http [http-answerers])\n\
             (val HTTP-REAL (+ http-answerers.__module__ \":\" http-answerers.__name__))\n(val HTTP-SIM \"sim-http\")\n"
                .to_string(),
        ),
        (
            "agent-env/cli/tests/test_http_contract.hy",
            "(import tests.contract_handlers [HTTP-REAL HTTP-SIM])\n\
             (deftest test-http-answers {:interpreters [HTTP-REAL HTTP-SIM] :marks [\"real_world\"]} (assert True))\n"
                .to_string(),
        ),
        (
            "app/foundation/tests/test_host_contract.hy",
            "(import app.foundation.host [with-host])\n\
             (val HOST (+ with-host.__module__ \":\" with-host.__name__))\n(val SIM \"sim\")\n\
             (deftest test-host-answers {:interpreters [HOST SIM] :marks [\"real_world\"]} (assert True))\n"
                .to_string(),
        ),
    ];
    let extra = r#"
                   (world-handler "agent-env.cli.agora_cli.foundation.http:http-answerers" :touches [http])
                   (world-handler "agent-env.cli.agora_cli.foundation.http:untested-client" :touches [http])
                   (world-handler "agent-env.cli.agora_cli.daemon.foundation.stop:request-clock" :touches [clock]
                     :contract-test (none :repo-test "agent-env/cli/tests/test_http_contract.hy::test-http-answers"))"#;
    let dir = world_repo_with(&files, extra, "[\"DOEFF106\", \"DOEFF132\", \"DOEFF133\", \"DOEFF137\"]");
    let arch_path = dir.path().join("architecture.hy");
    let text = std::fs::read_to_string(&arch_path).unwrap().replace(
        ":foundation foundation",
        ":foundation foundation\n  :edge-mark \"real_world\"\n  :raw-io-roots [\"app\" \"agent-env/cli/agora_cli\"]\n  :world-handler-places [\"agent-env/cli/agora_cli/foundation\" \"agent-env/cli/agora_cli/*/foundation\"]",
    );
    std::fs::write(&arch_path, &text).unwrap();
    let (_, report) = editor(dir.path());
    assert!(keys(&report, "DOEFF132").is_empty(), "all listed agent-env foundation handlers are valid: {}", report);
    assert_eq!(
        keys(&report, "DOEFF137"),
        vec!["architecture.hy::DOEFF137::agent-env.cli.agora_cli.foundation.http:untested-client"],
        "http-answerers reached via sub-root imports and request-clock with a reasoned waiver pass DOEFF137, while untested-client hits: {}",
        report
    );
    assert!(
        keys(&report, "DOEFF133").is_empty(),
        "test-http-answers reaches http-answerers via sub-root imports and carries real_world: {}",
        report
    );
    assert_eq!(
        keys(&report, "DOEFF106"),
        vec!["agent-env/cli/agora_cli/tell/entry/tell_main.hy::DOEFF106::bad_entry::subprocess.run"],
        "raw I/O in listed agent-env foundation modules is allowed while unlisted agent-env modules hit DOEFF106: {}",
        report
    );
}

/// R3: the kind of test is derived from where it reaches — a deftest that reaches a list definition, a :wraps handler, or raw I/O (following definitions)
/// needs an :edge-mark at the edge, and a deftest that does not reach has no mark locally. A mismatch is DOEFF133 (critical).
#[test]
fn test_kind_is_derived_from_what_the_test_reaches() {
    let files = [
        ("app/foundation/host.hy", tags("shared", "foundation") + "(defk with-host [body] body)\n"),
        ("app/billing/core/calc.hy", tags("billing", "judgment") + "(defk add [a b] (+ a b))\n"),
        ("app/billing/core/helpers.hy", tags("billing", "judgment") + "(import app.foundation.host [with-host])\n(defk hosted [body] (with-host body))\n"),
        (
            "app/billing/tests/test_kinds.hy",
            "(import pytest)\n(import subprocess)\n(import doeff_core_effects._os_file [os-file-handler])\n\
             (import app.billing.core.calc [add])\n(import app.billing.core.helpers [hosted])\n\
             (deftest test-local-good (<- n (add 1 2)) (assert (= n 3)))\n\
             (deftest test-local-marked {:marks [\"real_world\"]} (<- n (add 1 2)) (assert (= n 3)))\n\
             (deftest test-edge-two-steps (<- n (hosted (add 1 2))) (assert n))\n\
             (deftest test-edge-wrapped (<- n (with-handlers [os-file-handler] (add 1 2))) (assert n))\n\
             (deftest test-edge-raw-good {:marks [\"real_world\"]} (assert (subprocess.run [\"true\"])))\n"
                .to_string(),
        ),
        (
            "app/billing/tests/test_module_mark.hy",
            "(import pytest)\n(import app.billing.core.helpers [hosted])\n(setv pytestmark pytest.mark.real-world)\n\
             (deftest test-edge-module-marked (<- n (hosted 1)) (assert n))\n"
                .to_string(),
        ),
        // :marks of a deftest nested inside a defadr list [..] also count as a mark (does not hit).
        (
            "app/billing/tests/test_nested_adr.hy",
            "(import app.billing.core.helpers [hosted])\n\
             (defadr adr-nested :title \"nested\" :tests [(deftest test-edge-in-a-list {:marks [\"real_world\"]} (<- n (hosted 1)) (assert n))])\n"
                .to_string(),
        ),
        // An edge definition that is only passed by value to a read-only receiver (:static-readers) is not executed, so it does not reach (local — does not hit).
        ("app/billing/core/closure.hy", tags("billing", "judgment") + "(defk read-closure [case] (str case))\n"),
        (
            "app/billing/tests/test_closure.hy",
            "(import app.billing.core.closure [read-closure])\n(import app.billing.core.helpers [hosted])\n\
             (deftest test-local-reads-a-foundation (<- text (read-closure hosted)) (assert text))\n"
                .to_string(),
        ),
        // A mark spelling that appears in a comment or in a test's string value is not the module's mark (a local test stays unmarked — does not hit).
        (
            "app/billing/tests/test_mark_in_text.hy",
            "(import app.billing.core.calc [add])\n;; explanation of the mark spelling: pytestmark = pytest.mark.real_world\n\
             (deftest test-local-reads-spellings\n  (<- n (add 1 2))\n  (assert (in \"pytest\" \"(val pytestmark pytest.mark.real-world)\")))\n\
             (deftest test-local-reads-a-marks-spelling\n  (assert (in \"marks\" \"(deftest test-x {:marks [\\\"real_world\\\"]} 1)\")))\n\
             (deftest test-local-with-fixture-and-doc-marked [tmp-path] \"description\" {:marks [\"real_world\"]} (<- n (add 1 2)) (assert n))\n"
                .to_string(),
        ),
    ];
    let architecture_extra = "";
    let dir = world_repo_with(&files, architecture_extra, "[\"DOEFF133\"]");
    let arch_path = dir.path().join("architecture.hy");
    let text = std::fs::read_to_string(&arch_path)
        .unwrap()
        .replace(":foundation foundation", ":foundation foundation\n  :edge-mark \"real_world\"\n  :static-readers [\"app.billing.core.closure:read-closure\"]");
    std::fs::write(&arch_path, text).unwrap();
    let (_, report) = editor(dir.path());
    assert_eq!(
        keys(&report, "DOEFF133"),
        vec![
            "app/billing/tests/test_kinds.hy::DOEFF133::test_edge_two_steps::edge",
            "app/billing/tests/test_kinds.hy::DOEFF133::test_edge_wrapped::edge",
            "app/billing/tests/test_kinds.hy::DOEFF133::test_local_marked::local",
            // :marks in the settings after the fixture list and the docstring also count as a mark (read the same as doeff-hy's deftest).
            "app/billing/tests/test_mark_in_text.hy::DOEFF133::test_local_with_fixture_and_doc_marked::local",
        ],
        "edges with a mark (:marks and a module pytestmark) and local tests without a mark do not hit; :marks inside a string is not a mark: {}",
        report
    );
    let two_steps = violation(&report, "app/billing/tests/test_kinds.hy::DOEFF133::test_edge_two_steps::edge");
    assert!(two_steps["message"].as_str().unwrap().contains("hosted → with-host → app.foundation.host:with-host"), "{}", two_steps["message"]);
    assert_eq!(two_steps["level"], "critical");
}

/// A reference that only checks an edge definition as a value — direct operands of comparison forms (is, is-not, =, !=, in, not-in) and assert (including the message shown on
/// failure) (including inside literal lists and tuples, and dotted attribute reads of the operand) — does not reach (local, does not hit). A reference that calls, passes to another definition,
/// compares the result of a call inside a comparison, or reads an attribute outside a comparison reaches as before (it is an edge with no mark, so it hits — so as not to break the shape of DOEFF137 where an interpreter constant names a handler
/// with `f.__module__`).
#[test]
fn inspecting_a_value_does_not_reach_but_passing_or_calling_it_does() {
    let files = [
        ("app/foundation/host.hy", tags("shared", "foundation") + "(defk with-host [body] body)\n"),
        ("app/billing/core/calc.hy", tags("billing", "judgment") + "(defk add [a b] (+ a b))\n"),
        ("app/billing/core/helpers.hy", tags("billing", "judgment") + "(import app.foundation.host [with-host])\n(defk hosted [body] (with-host body))\n"),
        (
            "app/billing/tests/test_inspect.hy",
            "(import app.billing.core.calc [add])\n(import app.billing.core.helpers [hosted])\n(import app.billing.core [helpers])\n\
             (deftest test-local-compares-identity (val args [add]) (assert (is-not (get args 0) hosted)))\n\
             (deftest test-local-compares-a-literal-list (assert (!= [add 1] [hosted 1])) (assert (not-in hosted #(add))))\n\
             (deftest test-local-compares-a-qualified-name (assert (is helpers.hosted hosted)))\n\
             (deftest test-local-compares-a-dunder (assert (= hosted.__doeff_needs__ (frozenset)) hosted.__doeff_needs__))\n\
             (deftest test-edge-passes-the-value (<- n (add hosted 1)) (assert n))\n\
             (deftest test-edge-compares-a-call-result (assert (= (hosted 1) 1)))\n\
             (deftest test-edge-reads-a-dunder-outside-a-comparison (val spelling (+ hosted.__module__ \":\")) (assert spelling))\n"
                .to_string(),
        ),
    ];
    let dir = world_repo_with(&files, "", "[\"DOEFF133\"]");
    let arch_path = dir.path().join("architecture.hy");
    let text = std::fs::read_to_string(&arch_path).unwrap().replace(":foundation foundation", ":foundation foundation\n  :edge-mark \"real_world\"");
    std::fs::write(&arch_path, text).unwrap();
    let (_, report) = editor(dir.path());
    assert_eq!(
        keys(&report, "DOEFF133"),
        vec![
            "app/billing/tests/test_inspect.hy::DOEFF133::test_edge_compares_a_call_result::edge",
            "app/billing/tests/test_inspect.hy::DOEFF133::test_edge_passes_the_value::edge",
            "app/billing/tests/test_inspect.hy::DOEFF133::test_edge_reads_a_dunder_outside_a_comparison::edge",
        ],
        "operands of comparisons and dunder attribute reads do not reach; references passed to another definition and calls inside a comparison do: {}",
        report
    );
}

/// A defrecord field name is a declared name, not a reference to an import (function) of the same name — a test that merely uses a record with a field named like a function that reaches the outside world
/// does not reach (no false red). A test that really calls that function reaches as before.
#[test]
fn a_defrecord_field_named_like_a_world_function_does_not_reach_it() {
    let files = [
        ("app/foundation/host.hy", tags("shared", "foundation") + "(defk with-host [body] body)\n"),
        ("app/billing/core/board.hy", tags("billing", "judgment") + "(import app.foundation.host [with-host])\n(defk old-serving [] (with-host 1))\n"),
        (
            "app/billing/core/obs.hy",
            tags("billing", "judgment")
                + "(import app.billing.core.board [old-serving])\n(defrecord Obs (#^ int old-serving))\n(defk make-obs [] (Obs 1))\n(defk call-it [] (old-serving))\n",
        ),
        (
            "app/billing/tests/test_field.hy",
            "(import app.billing.core.obs [make-obs call-it])\n\
             (deftest test-local-builds-the-record (assert (make-obs)))\n\
             (deftest test-edge-calls-the-function (assert (call-it)))\n"
                .to_string(),
        ),
    ];
    let dir = world_repo_with(&files, "", "[\"DOEFF133\"]");
    let arch_path = dir.path().join("architecture.hy");
    let text = std::fs::read_to_string(&arch_path).unwrap().replace(":foundation foundation", ":foundation foundation\n  :edge-mark \"real_world\"");
    std::fs::write(&arch_path, text).unwrap();
    let (_, report) = editor(dir.path());
    assert_eq!(
        keys(&report, "DOEFF133"),
        vec!["app/billing/tests/test_field.hy::DOEFF133::test_edge_calls_the_function::edge"],
        "a field name does not reach; only a test that calls the function does: {}",
        report
    );
}

/// A Python function (`.py`) in the repo that a deftest names (through a Hy definition) is followed to child processes inside it
/// (`subprocess.run`, `os.system`) and to Python callees decided by name (functions in the same module, imported functions, class construction and
/// `self.m`) — if it reaches, it is an edge (a mark is needed). Names in type annotations and except types are not execution of values (they do not reach). Calls from a Python function
/// back to a Hy definition are also followed. A Python module with broken syntax is not silently made local; it is named in the report's errors.
#[test]
fn test_kind_follows_python_functions_into_their_subprocesses() {
    let files = [
        ("app/foundation/host.hy", tags("shared", "foundation") + "(defk with-host [body] body)\n"),
        ("app/billing/core/calc.hy", tags("billing", "judgment") + "(defk add [a b] (+ a b))\n"),
        (
            "tools/bake.py",
            "import subprocess\nfrom tools.inner import spawn\nfrom app.foundation.host import with_host\n\n\
             def launch(argv: list[str]) -> int:\n    return spawn(argv)\n\n\
             def quiet(done: subprocess.CompletedProcess) -> int:\n    try:\n        return done.returncode\n    except subprocess.TimeoutExpired:\n        return 1\n\n\
             def hosted(body):\n    return with_host(body)\n\n\
             class Runner:\n    def __init__(self):\n        self.start()\n    def start(self):\n        import os\n        os.system('true')\n\n\
             def build():\n    return Runner()\n"
                .to_string(),
        ),
        ("tools/inner.py", "import subprocess as sp\n\ndef spawn(argv):\n    return sp.run(argv, check=False).returncode\n".to_string()),
        ("tools/broken.py", "def mystery(:\n".to_string()),
        ("app/billing/core/helpers.hy", tags("billing", "judgment") + "(import tools.bake [launch])\n(defk bake-all [argv] (launch argv))\n"),
        (
            "app/billing/tests/test_python.hy",
            "(import app.billing.core.calc [add])\n(import app.billing.core.helpers [bake-all])\n(import tools.bake [launch quiet hosted build])\n\
             (import tools.broken [mystery])\n\
             (deftest test-edge-launch-unmarked (assert (= (launch [\"true\"]) 0)))\n\
             (deftest test-edge-launch-marked {:marks [\"real_world\"]} (assert (= (launch [\"true\"]) 0)))\n\
             (deftest test-edge-through-a-hy-helper (assert (= (bake-all [\"true\"]) 0)))\n\
             (deftest test-edge-through-a-constructor (assert (build)))\n\
             (deftest test-edge-back-into-hy (assert (hosted 1)))\n\
             (deftest test-local-quiet (assert (= (quiet (add 1 2)) 3)))\n\
             (deftest test-local-quiet-marked {:marks [\"real_world\"]} (assert (= (quiet 1) 1)))\n\
             (deftest test-local-broken-module (assert (mystery)))\n"
                .to_string(),
        ),
    ];
    let dir = world_repo_with(&files, "", "[\"DOEFF133\"]");
    let arch_path = dir.path().join("architecture.hy");
    let text = std::fs::read_to_string(&arch_path).unwrap().replace(":foundation foundation", ":foundation foundation\n  :edge-mark \"real_world\"");
    std::fs::write(&arch_path, text).unwrap();
    let (_, report) = editor(dir.path());
    assert_eq!(
        keys(&report, "DOEFF133"),
        vec![
            "app/billing/tests/test_python.hy::DOEFF133::test_edge_back_into_hy::edge",
            "app/billing/tests/test_python.hy::DOEFF133::test_edge_launch_unmarked::edge",
            "app/billing/tests/test_python.hy::DOEFF133::test_edge_through_a_constructor::edge",
            "app/billing/tests/test_python.hy::DOEFF133::test_edge_through_a_hy_helper::edge",
            "app/billing/tests/test_python.hy::DOEFF133::test_local_quiet_marked::local",
        ],
        "an unmarked test reaching a Python function's child process hits as an edge; marked ones, and functions with only annotations and except types, do not hit: {}",
        report
    );
    let launch = violation(&report, "app/billing/tests/test_python.hy::DOEFF133::test_edge_launch_unmarked::edge");
    assert!(launch["message"].as_str().unwrap().contains("tools.bake.launch → tools.inner.spawn → subprocess.run"), "{}", launch["message"]);
    let helper = violation(&report, "app/billing/tests/test_python.hy::DOEFF133::test_edge_through_a_hy_helper::edge");
    assert!(helper["message"].as_str().unwrap().contains("bake-all → tools.bake.launch"), "{}", helper["message"]);
    let errors = report["errors"].as_array().unwrap();
    assert!(errors.iter().any(|e| e.as_str().unwrap().contains("tools/broken.py")), "the module with broken syntax is named: {}", report);
}

/// A contract test runs the same deftest under both assemblies via the name constants (string constants outside the file) of `:interpreters [real stand-in]`. It resolves the imported name constant
/// to a definition, and adds the assembly that the module's name -> assembly table assigns to that name to what the deftest reaches — even if the body calls only local definitions,
/// it is an edge (a mark is needed) if only the real assembly reaches the outside world. A deftest that runs only the stand-in stays local (25 contract tests in agora-controllers).
#[test]
fn test_kind_follows_the_interpreters_to_their_assemblies() {
    let files = [
        ("app/foundation/host.hy", tags("shared", "foundation") + "(defk with-host [body] body)\n"),
        ("app/billing/core/calc.hy", tags("billing", "judgment") + "(defk add [a b] (+ a b))\n"),
        ("app/billing/core/stand.hy", tags("billing", "judgment") + "(defk with-stand [body] body)\n"),
        (
            "app/billing/tests/contract_handlers.hy",
            "(import app.foundation.host [with-host])\n(import app.billing.core.stand [with-stand])\n\
             (val REAL \"app.foundation.host:with-host@live\")\n(val STAND \"app.billing.core.stand:with-stand\")\n\
             (defk under-real [program] (with-host program))\n(defk under-stand [program] (with-stand program))\n\
             (val INTERPRETERS {REAL under-real STAND under-stand})\n"
                .to_string(),
        ),
        (
            "app/billing/tests/test_contract.hy",
            "(import app.billing.tests.contract_handlers [REAL STAND])\n(import app.billing.core.calc [add])\n\
             (deftest test-contract-marked {:interpreters [REAL STAND] :marks [\"real_world\"]} (<- n (add 1 2)) (assert n))\n\
             (deftest test-contract-unmarked {:interpreters [REAL STAND]} (<- n (add 1 2)) (assert n))\n\
             (deftest test-stand-only-marked {:interpreters [STAND] :marks [\"real_world\"]} (<- n (add 1 2)) (assert n))\n\
             (deftest test-stand-only-good {:interpreters [STAND]} (<- n (add 1 2)) (assert n))\n"
                .to_string(),
        ),
    ];
    let dir = world_repo_with(&files, "", "[\"DOEFF133\"]");
    let arch_path = dir.path().join("architecture.hy");
    let text = std::fs::read_to_string(&arch_path).unwrap().replace(":foundation foundation", ":foundation foundation\n  :edge-mark \"real_world\"");
    std::fs::write(&arch_path, text).unwrap();
    let (_, report) = editor(dir.path());
    assert_eq!(
        keys(&report, "DOEFF133"),
        vec![
            "app/billing/tests/test_contract.hy::DOEFF133::test_contract_unmarked::edge",
            "app/billing/tests/test_contract.hy::DOEFF133::test_stand_only_marked::local",
        ],
        "a contract test reaching the real assembly is an edge (a marked one does not hit), and a test running only the stand-in is local: {}",
        report
    );
    let unmarked = violation(&report, "app/billing/tests/test_contract.hy::DOEFF133::test_contract_unmarked::edge");
    assert!(unmarked["message"].as_str().unwrap().contains("under-real → with-host → app.foundation.host:with-host"), "{}", unmarked["message"]);
}

/// Each allow-list handler needs an edge test (a deftest with a non-empty :interpreters that reaches the handler's definition in the same graph as DOEFF133)
/// — if missing, DOEFF137 (critical, detail = the list spelling) at the list element in architecture.hy. Elements of :interpreters stay
/// symbols of constants outside the file (not resolved). A handler with a :contract-test (none …) with a reason is not judged; a none without a reason fires (#1796).
#[test]
fn world_handler_needs_a_contract_test_that_runs_interpreters() {
    let files = [
        (
            "app/foundation/host.hy",
            tags("shared", "foundation")
                + "(defk with-host [body] body)\n(defk with-clock [body] body)\n(defk with-queue [body] body)\n(defk with-exempt [body] body)\n",
        ),
        // A constant of an interpreter assembly (a symbol outside the file) names the handler — the deftest just lists this constant in :interpreters.
        (
            "app/foundation/tests/contract_handlers.hy",
            "(import app.foundation.host [with-host])\n\
             (val HOST (+ with-host.__module__ \":\" with-host.__name__))\n(val SIM \"sim-host\")\n"
                .to_string(),
        ),
        (
            "app/foundation/tests/test_host_contract.hy",
            "(import app.foundation.tests.contract_handlers [HOST SIM])\n\
             (deftest test-host-answers\n  \"the real one and the simulation pass the same check\"\n  {:interpreters [HOST SIM] :marks [\"real_world\"]}\n  (assert True))\n"
                .to_string(),
        ),
        // A deftest without :interpreters that merely reaches, and an empty :interpreters, do not count as an edge test.
        (
            "app/foundation/tests/test_clock_plain.hy",
            "(import app.foundation.host [with-clock with-queue])\n\
             (deftest test-clock-reached {:marks [\"real_world\"]} (<- n (with-clock 1)) (assert n))\n\
             (deftest test-queue-empty-interpreters {:interpreters [] :marks [\"real_world\"]} (<- n (with-queue 1)) (assert n))\n"
                .to_string(),
        ),
    ];
    let extra = r#"
                   (world-handler "app.foundation.host:with-clock" :touches [clock])
                   (world-handler "app.foundation.host:with-queue" :touches [thread])
                   (world-handler "app.foundation.host:with-exempt" :touches [file]
                     :contract-test (none :doeff-test "packages/doeff-core-effects/tests/test_os_file.hy::test-os-file-contract"))"#;
    let dir = world_repo_with(&files, extra, "[\"DOEFF137\"]");
    let arch_path = dir.path().join("architecture.hy");
    let text = std::fs::read_to_string(&arch_path).unwrap().replace(":foundation foundation", ":foundation foundation\n  :edge-mark \"real_world\"");
    std::fs::write(&arch_path, &text).unwrap();
    let (_, report) = editor(dir.path());
    assert_eq!(
        keys(&report, "DOEFF137"),
        vec!["architecture.hy::DOEFF137::app.foundation.host:with-clock", "architecture.hy::DOEFF137::app.foundation.host:with-queue"],
        "with-host reached by an edge test, and with-exempt with a reasoned :contract-test (none …), do not hit: {}",
        report
    );
    let clock = violation(&report, "architecture.hy::DOEFF137::app.foundation.host:with-clock");
    assert_eq!(clock["level"], "critical");
    assert_eq!(clock["severity"], "error");
    let line = text.lines().position(|l| l.contains("app.foundation.host:with-clock")).unwrap();
    assert_eq!(clock["range"]["start"]["line"], line);

    // A bare symbol none without a reason fires — it hits even when written on with-host, which an edge test reaches (#1796).
    let bare = text
        .replace(
            "\n                     :contract-test (none :doeff-test \"packages/doeff-core-effects/tests/test_os_file.hy::test-os-file-contract\")",
            " :contract-test none",
        )
        .replace("(world-handler \"app.foundation.host:with-clock\"", "(world-handler \"app.foundation.host:with-clock\" :contract-test none");
    assert_ne!(bare, text);
    std::fs::write(&arch_path, &bare).unwrap();
    let (_, report) = editor(dir.path());
    assert_eq!(
        keys(&report, "DOEFF137"),
        vec![
            "architecture.hy::DOEFF137::app.foundation.host:with-clock",
            "architecture.hy::DOEFF137::app.foundation.host:with-exempt",
            "architecture.hy::DOEFF137::app.foundation.host:with-queue"
        ],
        "with-exempt and with-clock with a none without a reason hit: {}",
        report
    );
    let exempt = violation(&report, "architecture.hy::DOEFF137::app.foundation.host:with-exempt");
    assert!(exempt["message"].as_str().unwrap().contains("has no reason in :contract-test none"), "{}", exempt);

    // The value of :contract-test is only a reasoned (none …) or the symbol none — other values are declaration errors (exit code 2).
    let bad = bare.replace("with-exempt\" :touches [file] :contract-test none", "with-exempt\" :touches [file] :contract-test (none :doeff-test \"\")");
    assert_ne!(bad, bare);
    std::fs::write(&arch_path, bad).unwrap();
    let (code, _, stderr) = run(dir.path(), &["--output-format", "editor-json", "--no-log"], None);
    assert_eq!(code, 2, "{}", stderr);
    assert!(stderr.contains("world-handler app.foundation.host:with-exempt :contract-test must be (none"), "{}", stderr);
}

/// Extension of DOEFF137 (the stand-in list :stand-ins): for each pair (stand-in, real), a deftest with a non-empty :interpreters that reaches both the stand-in and the real one
/// (a contract test — the verified fake / Pact shape) is needed. The real one may be outside the index (a package such as doeff), in which case it is followed from the definition naming the real one.
/// A constant that spells an interpreter as a name string (`"module:name"` / `"module:name@<variant>"`) also counts as a definition naming that handler. A test with :interpreters that reaches only one side, or one that reaches both but has no :interpreters, does not count. A reasoned :contract-test (none …)
/// pair is not judged; a none without a reason fires. The hit position is the list element, the detail is "stand-in->real", and the severity is critical.
#[test]
fn stand_in_needs_a_contract_test_that_runs_it_beside_the_real_handler() {
    let files = [
        (
            "app/foundation/host.hy",
            tags("shared", "foundation") + "(defk with-host [body] body)\n(defk with-mail [body] body)\n(defk with-queue [body] body)\n(defk with-clock [body] body)\n",
        ),
        (
            "app/foundation/peers.hy",
            tags("shared", "foundation")
                + "(defk with-fake-mail [body] body)\n(defk with-fake-llm [body] body)\n(defk with-fake-queue [body] body)\n\
                   (defk with-fake-clock [body] body)\n(defk with-fake-disk [body] body)\n(defk with-fake-bare [body] body)\n\
                   (defk with-fake-store [body] body)\n",
        ),
        // A constant of an interpreter assembly (a symbol outside the file) names the handler — the real LLM handler is in a package outside the index.
        (
            "app/foundation/tests/contract_handlers.hy",
            "(import app.foundation.host [with-host with-mail with-queue])\n\
             (import app.foundation.peers [with-fake-mail with-fake-llm with-fake-queue])\n\
             (import doeff_openai.live [with-live])\n\
             (val HOST (+ with-host.__module__ \":\" with-host.__name__))\n(val SIM \"sim-host\")\n\
             (val MAIL (+ with-mail.__module__ \":\" with-mail.__name__))\n(val FAKE-MAIL (+ with-fake-mail.__module__ \":\" with-fake-mail.__name__))\n\
             (val LIVE (+ with-live.__module__ \":\" with-live.__name__))\n(val FAKE-LIVE (+ with-fake-llm.__module__ \":\" with-fake-llm.__name__))\n\
             (val FAKE-QUEUE (+ with-fake-queue.__module__ \":\" with-fake-queue.__name__))\n\
             (val STORE \"doeff_records.store:with-store@postgres\")\n(val FAKE-STORE \"app.foundation.peers:with-fake-store\")\n"
                .to_string(),
        ),
        // Good example: a test listing the real one and the stand-in in :interpreters (a pair whose real one is in the index, and a pair whose real one is outside the index).
        (
            "app/foundation/tests/test_peer_contracts.hy",
            "(import app.foundation.tests.contract_handlers [HOST SIM MAIL FAKE-MAIL LIVE FAKE-LIVE FAKE-QUEUE STORE FAKE-STORE])\n\
             (deftest test-host-answers {:interpreters [HOST SIM] :marks [\"real_world\"]} (assert True))\n\
             (deftest test-mail-answers-alike {:interpreters [MAIL FAKE-MAIL] :marks [\"real_world\"]} (assert True))\n\
             (deftest test-live-answers-alike {:interpreters [LIVE FAKE-LIVE] :marks [\"real_world\"]} (assert True))\n\
             (deftest test-queue-fake-alone {:interpreters [FAKE-QUEUE SIM]} (assert True))\n\
             (deftest test-store-answers-alike {:interpreters [STORE FAKE-STORE] :marks [\"real_world\"]} (assert True))\n"
                .to_string(),
        ),
        // Bad example: reaches both the clock's stand-in and the real one, but has no :interpreters.
        (
            "app/foundation/tests/test_clock_plain.hy",
            "(import app.foundation.host [with-clock])\n(import app.foundation.peers [with-fake-clock])\n\
             (deftest test-clock-both {:marks [\"real_world\"]} (<- a (with-clock 1)) (<- b (with-fake-clock 1)) (assert (= a b)))\n"
                .to_string(),
        ),
    ];
    let extra = r#"]
  :edge-mark "real_world"
  :stand-ins [(stand-in "app.foundation.peers:with-fake-mail" :real "app.foundation.host:with-mail")
              (stand-in "app.foundation.peers:with-fake-llm" :real "doeff_openai.live:with-live")
              (stand-in "app.foundation.peers:with-fake-store" :real "doeff_records.store:with-store")
              (stand-in "app.foundation.peers:with-fake-queue" :real "app.foundation.host:with-queue")
              (stand-in "app.foundation.peers:with-fake-clock" :real "app.foundation.host:with-clock")
              (stand-in "app.foundation.peers:with-fake-disk" :real "doeff_core_effects._os_file:os-file-handler"
                :contract-test (none :doeff-test "packages/doeff-core-effects/tests/test_os_file.hy::test-os-file-contract"))
              (stand-in "app.foundation.peers:with-ghost" :real "doeff_openai.live:with-live")"#;
    let dir = world_repo_with(&files, extra, "[\"DOEFF137\"]");
    let arch_path = dir.path().join("architecture.hy");
    let text = std::fs::read_to_string(&arch_path).unwrap();
    let (_, report) = editor(dir.path());
    assert_eq!(
        keys(&report, "DOEFF137"),
        vec![
            "architecture.hy::DOEFF137::app.foundation.peers:with-fake-clock->app.foundation.host:with-clock",
            "architecture.hy::DOEFF137::app.foundation.peers:with-fake-queue->app.foundation.host:with-queue",
            "architecture.hy::DOEFF137::app.foundation.peers:with-ghost->doeff_openai.live:with-live",
        ],
        "mail and live (real one outside the index), store (interpreters spelled as name strings — the real one with a @variant), and the reasoned disk, do not hit; queue that does not reach the real one, clock without :interpreters, and ghost with no definition hit: {}",
        report
    );
    let clock = violation(&report, "architecture.hy::DOEFF137::app.foundation.peers:with-fake-clock->app.foundation.host:with-clock");
    assert_eq!(clock["level"], "critical");
    assert_eq!(clock["severity"], "error");
    assert!(clock["message"].as_str().unwrap().contains("of the same contract as real app.foundation.host:with-clock"), "{}", clock);
    let line = text.lines().position(|l| l.contains("app.foundation.peers:with-fake-clock")).unwrap();
    assert_eq!(clock["range"]["start"]["line"], line);
    let ghost = violation(&report, "architecture.hy::DOEFF137::app.foundation.peers:with-ghost->doeff_openai.live:with-live");
    assert!(ghost["message"].as_str().unwrap().contains("the stand-in's definition is not in the index"), "{}", ghost);

    // A bare symbol none without a reason fires — it hits even when written on mail, which a contract test reaches.
    let bare = text.replace(":real \"app.foundation.host:with-mail\")", ":real \"app.foundation.host:with-mail\" :contract-test none)");
    assert_ne!(bare, text);
    std::fs::write(&arch_path, &bare).unwrap();
    let (_, report) = editor(dir.path());
    let mail = violation(&report, "architecture.hy::DOEFF137::app.foundation.peers:with-fake-mail->app.foundation.host:with-mail");
    assert!(mail["message"].as_str().unwrap().contains("has no reason in :contract-test none"), "{}", mail);

    // A malformed list (a pair without :real) is a declaration error (exit code 2).
    let bad = text.replace("(stand-in \"app.foundation.peers:with-ghost\" :real \"doeff_openai.live:with-live\")", "(stand-in \"app.foundation.peers:with-ghost\")");
    assert_ne!(bad, text);
    std::fs::write(&arch_path, bad).unwrap();
    let (code, _, stderr) = run(dir.path(), &["--output-format", "editor-json", "--no-log"], None);
    assert_eq!(code, 2, "{}", stderr);
    assert!(stderr.contains("stand-in app.foundation.peers:with-ghost has no :real"), "{}", stderr);
}

/// #1564: a property test using a seeded pseudo-random number is local; an operation using OS entropy stays an edge.
#[test]
fn test_kind_distinguishes_seeded_random_from_entropy() {
    let files = [
        ("app/foundation/host.hy", tags("shared", "foundation") + "(defk with-host [body] body)\n"),
        ("app/billing/tests/test_random.hy", r#"
(import random uuid secrets)
(defk draw [rng] {:pre [(: rng random.Random)]} (.random rng))
(defk with-seed [seed] (val rng (random.Random seed)) (val alias rng) (draw alias))
(deftest test-seeded (with-seed 7))
(deftest test-local-import (import random) (val rng (random.Random 619)) (.randint rng 0 9))
(deftest test-unseeded (val rng (random.Random)) (.random rng))
(deftest test-none-seed (random.Random None))
(deftest test-global (random.random))
(deftest test-uuid (uuid.uuid4))
(deftest test-secrets (secrets.token-hex 8))
"#.to_string()),
    ];
    let dir = world_repo_with(&files, "", "[\"DOEFF133\"]");
    let architecture = dir.path().join("architecture.hy");
    let text = std::fs::read_to_string(&architecture).unwrap()
        .replace(":foundation foundation", ":foundation foundation\n  :edge-mark \"real_world\"");
    std::fs::write(architecture, text).unwrap();
    let (_, report) = editor(dir.path());
    assert_eq!(keys(&report, "DOEFF133"), vec![
        "app/billing/tests/test_random.hy::DOEFF133::test_global::edge",
        "app/billing/tests/test_random.hy::DOEFF133::test_none_seed::edge",
        "app/billing/tests/test_random.hy::DOEFF133::test_secrets::edge",
        "app/billing/tests/test_random.hy::DOEFF133::test_unseeded::edge",
        "app/billing/tests/test_random.hy::DOEFF133::test_uuid::edge",
    ], "{report}");
}

/// Real I/O handlers are known from doeff's inventory (data/world_handlers.json) — :wraps accepts only those in the inventory (outside is a config error),
/// a handler in the inventory but not in :wraps (subprocess-handler) named outside the list is also DOEFF131, and removing a file from :edge-touches makes a test that reaches
/// only the file local (decision B).
#[test]
fn world_catalog_widens_the_rules_and_edge_touches_narrow_the_edge() {
    // If :wraps is outside the inventory, it is a config error (exit code 2).
    let outside = r#"
                   (world-handler "app.foundation.host:with-other" :touches [http] :wraps ["somewhere.else:mystery-handler"])"#;
    let dir = world_repo_with(&[("app/foundation/host.hy", tags("shared", "foundation") + "(defk with-host [body] body)\n(defk with-other [body] body)\n")], outside, "[\"DOEFF131\"]");
    let (code, _, stderr) = run(dir.path(), &["--output-format", "editor-json", "--no-log"], None);
    assert_eq!(code, 2, "{}", stderr);
    assert!(stderr.contains("somewhere.else:mystery-handler is not in the catalog of real I/O handlers"), "{}", stderr);

    let files = [
        ("app/foundation/host.hy", tags("shared", "foundation") + "(defk with-host [body] body)\n"),
        (
            "app/billing/entry/main.hy",
            tags("billing", "entry") + "(import doeff_core_effects._os_process [subprocess-handler])\n(defk run [body] (with-handlers [subprocess-handler] body))\n",
        ),
        (
            "app/billing/tests/test_io.hy",
            "(import doeff_core_effects._os_file [os-file-handler])\n(import doeff_core_effects._os_process [subprocess-handler])\n\
             (deftest test-files-only (<- n (with-handlers [os-file-handler] 1)) (assert n))\n\
             (deftest test-files-marked {:marks [\"real_world\"]} (<- n (with-handlers [os-file-handler] 1)) (assert n))\n\
             (deftest test-process (<- n (with-handlers [subprocess-handler] 1)) (assert n))\n"
                .to_string(),
        ),
    ];
    let dir = world_repo_with(&files, "", "[\"DOEFF131\", \"DOEFF133\"]");
    let arch_path = dir.path().join("architecture.hy");
    let text = std::fs::read_to_string(&arch_path)
        .unwrap()
        .replace(":foundation foundation", ":foundation foundation\n  :edge-mark \"real_world\"\n  :edge-touches [http db process clock cluster network thread]");
    std::fs::write(&arch_path, text).unwrap();
    let (_, report) = editor(dir.path());
    let named = keys(&report, "DOEFF131");
    assert!(named.contains(&"app/billing/entry/main.hy::DOEFF131::run::world::doeff_core_effects._os_process:subprocess-handler".to_string()), "{:?}", named);
    let found = violation(&report, "app/billing/entry/main.hy::DOEFF131::run::world::doeff_core_effects._os_process:subprocess-handler");
    assert!(found["message"].as_str().unwrap().contains("no definition in the roster lists this handler in :wraps"), "{}", found["message"]);
    assert_eq!(
        keys(&report, "DOEFF133"),
        vec!["app/billing/tests/test_io.hy::DOEFF133::test_files_marked::local", "app/billing/tests/test_io.hy::DOEFF133::test_process::edge"],
        "a test that reaches only a file is local (unmarked does not hit), and process is an edge: {}",
        report
    );
}

/// The catalog of real I/O handlers of a package outside doeff is kept by the package's repo and named by the using repo in `[tool.doeff-linter] world_catalogs`
/// (from the config file's dir): its rows may be written in :wraps and widen DOEFF131 like the bundled rows. Without it the same :wraps is a config error that names
/// world_catalogs; a file that does not exist is read as no rows, and the :wraps that needed it is the config error that names the file; `--world-catalog` replaces the config's list (the commit hook and the merge gate use it for trees placed elsewhere).
#[test]
fn a_repo_catalog_adds_handlers_of_packages_outside_doeff() {
    let catalog = r#"{"handlers": [{"handler": "pkg_agents:agent-handler", "touches": ["process"], "why": "starts the agent as a child process"}]}"#;
    let extra = r#"
                   (world-handler "app.foundation.host:with-agents" :touches [process] :wraps ["pkg_agents:agent-handler"])"#;
    let files = [
        ("app/foundation/host.hy", tags("shared", "foundation") + "(defk with-host [body] body)\n(defk with-agents [body] body)\n"),
        ("app/billing/entry/main.hy", tags("billing", "entry") + "(import pkg_agents [agent-handler])\n(defk run [body] (with-handlers [agent-handler] body))\n"),
        ("catalogs/agents.json", catalog.to_string()),
    ];
    let dir = world_repo_with(&files, extra, "[\"DOEFF131\"]");
    let root = dir.path();
    let (code, _, stderr) = run(root, &["--output-format", "editor-json", "--no-log"], None);
    assert_eq!(code, 2, "{}", stderr);
    assert!(stderr.contains("pkg_agents:agent-handler is not in the catalog of real I/O handlers"), "{}", stderr);
    assert!(stderr.contains("world_catalogs"), "the error does not name the way to add the catalog: {}", stderr);

    let pyproject = root.join("pyproject.toml");
    let base = std::fs::read_to_string(&pyproject).unwrap();
    std::fs::write(&pyproject, format!("{}world_catalogs = [\"catalogs/agents.json\"]\n", base)).unwrap();
    let (_, report) = editor(root);
    let key = "app/billing/entry/main.hy::DOEFF131::run::world::pkg_agents:agent-handler";
    assert!(keys(&report, "DOEFF131").contains(&key.to_string()), "{}", report);

    std::fs::write(&pyproject, format!("{}world_catalogs = [\"catalogs/missing.json\"]\n", base)).unwrap();
    let (code, _, stderr) = run(root, &["--output-format", "editor-json", "--no-log"], None);
    assert_eq!(code, 2, "{}", stderr);
    assert!(stderr.contains("world_catalogs names files that do not exist") && stderr.contains("catalogs/missing.json"), "{}", stderr);

    let flag = root.join("catalogs/agents.json");
    let (code, stdout, stderr) = run(root, &["--output-format", "editor-json", "--no-log", "--world-catalog", flag.to_str().unwrap()], None);
    assert_ne!(code, 2, "{}", stderr);
    let report: Value = serde_json::from_str(&stdout).unwrap_or_else(|e| panic!("not JSON ({}): {}\n{}", e, stdout, stderr));
    assert!(keys(&report, "DOEFF131").contains(&key.to_string()), "{}", report);
}

/// environ answerers decide real I/O by name — os-environ-reader, which reads this process's os.environ, is env in the inventory,
/// and listing it outside the list gives DOEFF131. environ-table-reader, which answers only from a given table of values, is not in the inventory, and listing it in the same place does not hit
/// (so as not to falsely detect the shape where a simulated host answers from a table of values). Previously a single name environ-reader read os.environ only when its argument was the default, and could not be put in the inventory.
/// The pair lives in a package outside doeff, so the os.environ reader comes from the repo's catalog (world_catalogs) — a row read from there decides by name the same way.
#[test]
fn os_environ_reader_is_a_world_handler_and_the_table_reader_is_not() {
    let catalog = r#"{"handlers": [{"handler": "pkg_host.host_contract:os-environ-reader", "touches": ["env"], "why": "reads this process's os.environ"}]}"#;
    let files = [
        ("app/foundation/host.hy", tags("shared", "foundation") + "(defk with-host [body] body)\n"),
        (
            "app/billing/entry/main.hy",
            tags("billing", "entry")
                + "(import pkg_host.host_contract [environ-table-reader os-environ-reader])\n\
                   (defk run [body] (with-handlers [(os-environ-reader)] body))\n\
                   (defk run-on-table [body] (with-handlers [(environ-table-reader {\"NAME\" \"value\"})] body))\n",
        ),
        ("catalogs/host.json", catalog.to_string()),
    ];
    let dir = world_repo_with(&files, "", "[\"DOEFF131\"]");
    let pyproject = dir.path().join("pyproject.toml");
    let base = std::fs::read_to_string(&pyproject).unwrap();
    std::fs::write(&pyproject, format!("{}world_catalogs = [\"catalogs/host.json\"]\n", base)).unwrap();
    let (_, report) = editor(dir.path());
    assert_eq!(report["errors"], serde_json::json!([]), "{}", report["errors"]);
    assert_eq!(
        keys(&report, "DOEFF131"),
        vec!["app/billing/entry/main.hy::DOEFF131::run::world::pkg_host.host_contract:os-environ-reader"],
        "{}",
        report
    );
}

/// R6: tests are only deftest — for files selected by the :test-forms spelling type, emit one DOEFF135 (critical) per file for Python def test_*, per-module skip,
/// check scripts outside pytest, and deftest runners. A file with only deftest does not hit.
#[test]
fn test_forms_other_than_deftest_are_red() {
    let files = [
        ("app/foundation/host.hy", tags("shared", "foundation") + "(defk with-host [body] body)\n"),
        ("app/billing/tests/test_good.hy", "(deftest test-one (assert True))\n".to_string()),
        ("app/billing/tests/test_python.py", "import pytest\n\ndef helper():\n    pass\n\ndef test_a():\n    assert True\n\nclass TestB:\n    def test_b(self):\n        assert True\n".to_string()),
        ("app/billing/tests/test_skipped.hy", "(import pytest)\n(pytest.skip \"missing on the doeff side\" :allow-module-level True)\n(deftest test-x (assert True))\n".to_string()),
        // A multi-line pytestmark where the bundle name and the skip mark are on different lines (the shape of agora's test_local_agora_e2e.hy).
        (
            "app/billing/tests/test_marked_multiline.hy",
            "(import pytest)\n;; a per-module skip is written with the pytestmark mark (words in comments do not hit).\n(val pytestmark\n  (pytest.mark.skip :reason (+ \"first line of the reason (with parentheses too)\"\n                              \"second line of the reason\")))\n(deftest test-x (assert True))\n"
                .to_string(),
        ),
        ("app/billing/tests/test_marked_multiline.py", "import pytest\n\npytestmark = [\n    pytest.mark.skip(reason=\"x\"),\n]\n".to_string()),
        // A multi-line bundle of a non-skip mark, and a one-line mark, do not hit. A per-test skip after the bundle is not counted as the bundle either.
        (
            "app/billing/tests/test_marked_real_world.hy",
            "(import pytest)\n(val pytestmark\n  pytest.mark.real-world)\n(deftest test-x (assert True))\n(deftest test-y (pytest.mark.skip))\n".to_string(),
        ),
        ("app/billing/tests/test_marked_one_line.hy", "(import pytest)\n(val pytestmark pytest.mark.real-world)\n(deftest test-x (assert True))\n".to_string()),
        ("scripts/check_things.hy", "(defn main [] 0)\n".to_string()),
        ("app/billing/tests/billing_deftest_runner.hy", "(defn main [] 0)\n".to_string()),
    ];
    let dir = world_repo_with(&files, "", "[\"DOEFF135\"]");
    let arch_path = dir.path().join("architecture.hy");
    let text = std::fs::read_to_string(&arch_path).unwrap().replace(
        ":foundation foundation",
        ":foundation foundation\n  :test-forms {:tests [\"test_*.hy\" \"test_*.py\"] :check-scripts [\"scripts/check_*.hy\"] :runners [\"*_deftest_runner.hy\"]}",
    );
    std::fs::write(&arch_path, text).unwrap();
    let (_, report) = editor(dir.path());
    assert_eq!(
        keys(&report, "DOEFF135"),
        vec![
            "app/billing/tests/billing_deftest_runner.hy::DOEFF135::runner",
            "app/billing/tests/test_marked_multiline.hy::DOEFF135::module-skip",
            "app/billing/tests/test_marked_multiline.py::DOEFF135::module-skip",
            "app/billing/tests/test_python.py::DOEFF135::python-test",
            "app/billing/tests/test_skipped.hy::DOEFF135::module-skip",
            "scripts/check_things.hy::DOEFF135::check-script",
        ],
        "{}",
        report
    );
    // A multi-line bundle points at the line of the bundle name.
    let multiline = violation(&report, "app/billing/tests/test_marked_multiline.hy::DOEFF135::module-skip");
    assert_eq!(multiline["range"]["start"]["line"], 2);
    let python = violation(&report, "app/billing/tests/test_python.py::DOEFF135::python-test");
    assert!(python["message"].as_str().unwrap().contains("2 Python def test_* functions"), "{}", python["message"]);
    assert_eq!(python["range"]["start"]["line"], 5);
    assert_eq!(python["level"], "critical");
}

/// The allow-list rules (DOEFF106, 131) also hit files outside the layer locations (dirs outside the layers, and dirs outside :root listed in :raw-io-roots).
/// Test files and dirs outside :raw-io-roots (scripts/) do not hit.
#[test]
fn world_handler_rules_cover_files_outside_the_layers() {
    let files = [
        ("app/foundation/host.hy", tags("shared", "foundation") + "(defk with-host [body] body)\n"),
        ("app/billing/runtime/handlers.hy", "(import socket)\n(defn open-one [] (socket.socket))\n".to_string()),
        (
            "services/record/main.hy",
            "(import threading)\n(import doeff_core_effects._os_file [os-file-handler])\n(defn serve [] (threading.Thread))\n(defn run [body] (with-handlers [os-file-handler] body))\n"
                .to_string(),
        ),
        ("services/record/tests/test_main.hy", "(import socket)\n(deftest test-x (socket.socket))\n".to_string()),
        ("scripts/tool.hy", "(import subprocess)\n(defn go [] (subprocess.run [\"true\"]))\n".to_string()),
        // A collection of executable ADRs (a file with defadr) and the real I/O of a deftest in a file are the tests' share — they do not hit.
        ("app/sim/adr/defadr_rule.hy", "(import pathlib [Path])\n(defadr rule \"x\")\n(defn read-src [] (open \"a.hy\"))\n".to_string()),
        ("app/sim/checks.hy", "(import socket)\n(deftest test-open (socket.socket))\n".to_string()),
    ];
    let dir = world_repo_with(&files, "", "[\"DOEFF106\", \"DOEFF131\"]");
    let arch_path = dir.path().join("architecture.hy");
    let text = std::fs::read_to_string(&arch_path).unwrap().replace(":foundation foundation", ":foundation foundation\n  :raw-io-roots [\"app\" \"services\"]");
    std::fs::write(&arch_path, text).unwrap();
    let (_, report) = editor(dir.path());
    assert_eq!(
        keys(&report, "DOEFF106"),
        vec!["app/billing/runtime/handlers.hy::DOEFF106::open_one::socket.socket", "services/record/main.hy::DOEFF106::serve::threading.Thread"],
        "{}",
        report
    );
    assert_eq!(keys(&report, "DOEFF131"), vec!["services/record/main.hy::DOEFF131::run::world::doeff_core_effects._os_file:os-file-handler"], "{}", report);
    let found = violation(&report, "services/record/main.hy::DOEFF131::run::world::doeff_core_effects._os_file:os-file-handler");
    assert!(found["message"].as_str().unwrap().contains("outside the layer locations"), "{}", found["message"]);
    assert_eq!(found["level"], "critical");

    // A single-file run (--stdin) also applies 106 and 131 to files outside the layer locations and gives the same hits as a whole run — because a single-file
    // run claims to judge these two (judged_rules), the editor replaces the whole result with this result.
    let main = dir.path().join("services/record/main.hy");
    let text = std::fs::read_to_string(&main).unwrap();
    let (_, stdout, stderr) = run(dir.path(), &["--output-format", "editor-json", "--no-log", "--stdin", "--path", main.to_str().unwrap()], Some(&text));
    let single: Value = serde_json::from_str(&stdout).unwrap_or_else(|e| panic!("not JSON ({}): {}\n{}", e, stdout, stderr));
    assert_eq!(keys(&single, "DOEFF106"), vec!["services/record/main.hy::DOEFF106::serve::threading.Thread"], "{}", single);
    assert_eq!(keys(&single, "DOEFF131"), keys(&report, "DOEFF131"), "{}", single);
    let judged: Vec<&str> = single["judged_rules"].as_array().unwrap().iter().map(|r| r.as_str().unwrap()).collect();
    assert!(judged.contains(&"DOEFF106") && judged.contains(&"DOEFF131"), "{:?}", judged);
}
