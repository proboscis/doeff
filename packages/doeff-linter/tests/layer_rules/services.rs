//! What each service declares: simulation, invariants, system, writers, record waits, polling, entry modules and counterexamples.

use super::*;

/// R5: if not even one deftest under the simulation environment (:verification-environment) reaches a definition in a service's entry layer, it is
/// DOEFF136 (critical) at the defservice position. A service whose simulation-environment test calls the assembly, and a service without an entry layer, do not hit.
/// A call from a test inside the service (app/ledger/tests) is not counted since it is outside the simulation environment. billing is reached through a defsystem (a defsystem is also an owner of calls).
#[test]
fn services_not_run_on_the_sim_are_red() {
    let files = [
        ("app/foundation/host.hy", tags("shared", "foundation") + "(defk with-host [body] body)\n"),
        ("app/billing/entry/main.hy", tags("billing", "entry") + "(defk run [] 1)\n"),
        ("app/ledger/entry/main.hy", tags("ledger", "entry") + "(defk start [] 2)\n"),
        ("app/ledger/tests/test_own.hy", "(import app.ledger.entry.main [start])\n(deftest test-own (start))\n".to_string()),
        ("app/sim/bench.hy", "(import app.billing.entry.main [run])\n(defsystem billing-bench [foundation] (run))\n".to_string()),
        ("app/sim/tests/test_billing.hy", "(import app.sim.bench [billing-bench])\n(deftest test-billing-on-sim (billing-bench None))\n".to_string()),
    ];
    let dir = world_repo_with(&files, "", "[\"DOEFF136\"]");
    let arch_path = dir.path().join("architecture.hy");
    let text = std::fs::read_to_string(&arch_path).unwrap().replace(":foundation foundation", ":foundation foundation\n  :verification-environment \"sim\"")
        + "(defservice ledger \"Ledger\" {:layers [core entry]})\n(defservice notes \"Notes\" {:layers [core]})\n";
    std::fs::write(&arch_path, text).unwrap();
    let (_, report) = editor(dir.path());
    assert_eq!(keys(&report, "DOEFF136"), vec!["architecture.hy::DOEFF136::ledger"], "{}", report);
    let found = violation(&report, "architecture.hy::DOEFF136::ledger");
    assert!(found["message"].as_str().unwrap().contains("service ledger's entry layer ("), "{}", found["message"]);
    assert_eq!(found["severity"], "error", "{}", found);
}

/// When a service that has code (at least one definition in the entry layer) does not declare :invariants (a list of `module:function`) in its defservice,
/// a named function does not exist, or the function's :role is not judgment, DOEFF163 (critical) at the defservice position.
/// A service without an entry layer, and a service with no definitions in the entry layer, do not hit. A gap listed in the registry drops to warning.
#[test]
fn services_without_declared_invariants_are_red() {
    let judged = "{:pre [(: seen list)] :post [(: % list)] :tags {:context \"sim\" :role \"judgment\"}}";
    let files = [
        ("app/foundation/host.hy", tags("shared", "foundation") + "(defk with-host [body] body)\n"),
        ("app/billing/entry/main.hy", tags("billing", "entry") + "(defk run [] 1)\n"),
        ("app/ledger/entry/main.hy", tags("ledger", "entry") + "(defk start [] 2)\n"),
        ("app/orders/entry/main.hy", tags("orders", "entry") + "(defk take [] 3)\n"),
        ("app/stock/entry/main.hy", tags("stock", "entry") + "(defk count-all [] 4)\n"),
        (
            "app/sim/invariants.hy",
            format!(
                "(defk billing-holds [seen]\n  {}\n  \"Billing invariants.\"\n  [])\n\
                 (defk orders-run [seen]\n  {{:pre [(: seen list)] :post [(: % list)] :tags {{:context \"sim\" :role \"program\"}}}}\n  \"Not a judgment.\"\n  [])\n\
                 (defk stock-holds [seen]\n  {}\n  \"Stock invariants.\"\n  [])\n",
                judged, judged
            ),
        ),
    ];
    let dir = world_repo_with(&files, "", "[\"DOEFF163\"]");
    let arch_path = dir.path().join("architecture.hy");
    let text = std::fs::read_to_string(&arch_path)
        .unwrap()
        .replace("{:layers [core entry]})", "{:layers [core entry] :invariants [\"app.sim.invariants:billing-holds\"]})")
        + "(defservice ledger \"Ledger\" {:layers [core entry]})\n\
           (defservice orders \"Orders\" {:layers [core entry] :invariants [\"app.sim.invariants:gone\" \"app.sim.invariants:orders-run\"]})\n\
           (defservice stock \"Stock\" {:layers [core entry]})\n\
           (defservice notes \"Notes\" {:layers [core]})\n\
           (defservice empty \"Empty\" {:layers [core entry]})\n";
    std::fs::write(&arch_path, text).unwrap();
    // Known gap: stock's missing declaration is listed in the registry (drops to warning).
    let pyproject = dir.path().join("pyproject.toml");
    let settings = std::fs::read_to_string(&pyproject).unwrap() + "[tool.doeff-linter.registry]\nfiles = [\"registry/keys.txt\"]\n";
    std::fs::write(&pyproject, settings).unwrap();
    std::fs::create_dir_all(dir.path().join("registry")).unwrap();
    std::fs::write(dir.path().join("registry/keys.txt"), "architecture.hy::DOEFF163::stock\n").unwrap();
    let (_, report) = editor(dir.path());
    assert_eq!(
        keys(&report, "DOEFF163"),
        vec![
            "architecture.hy::DOEFF163::ledger",
            "architecture.hy::DOEFF163::orders::app.sim.invariants:gone",
            "architecture.hy::DOEFF163::orders::app.sim.invariants:orders-run",
            "architecture.hy::DOEFF163::stock",
        ],
        "{}",
        report
    );
    let missing = violation(&report, "architecture.hy::DOEFF163::ledger");
    assert!(missing["message"].as_str().unwrap().contains("service ledger does not declare :invariants"), "{}", missing["message"]);
    assert_eq!(missing["level"], "critical", "{}", missing);
    let gone = violation(&report, "architecture.hy::DOEFF163::orders::app.sim.invariants:gone");
    assert!(gone["message"].as_str().unwrap().contains("no definition (wrong module or function name)"), "{}", gone["message"]);
    let role = violation(&report, "architecture.hy::DOEFF163::orders::app.sim.invariants:orders-run");
    assert!(role["message"].as_str().unwrap().contains(":role is program"), "{}", role["message"]);
    let known = violation(&report, "architecture.hy::DOEFF163::stock");
    assert_eq!(known["severity"], "warning", "{}", known);
    assert_eq!(known["registered"], true, "{}", known);
}

/// Paired with DOEFF136: a service that has code declares :system (a defsystem placed in the cluster) in its defservice, and that system is
/// a defsystem in the entry layer whose argument is one typed foundation (the argument type of the job function that takes the foundation is not a plain Callable, mapping, or tuple).
/// Firing examples: no declaration, no definition, not a defsystem, two arguments, foundation type Callable, no type, outside entry, another service's entry system, an exception with an empty reason.
/// Firing examples (part-of): the system pointed at does not exist, the thing pointed at is not a defsystem.
/// Silent examples: a declaration + one typed foundation, a part-of pointing at another service's entry system, a reasoned exception (a service left on the old route, and
/// a part service with no process — the agent-catalog shape). A service without an entry layer is also counted (#2221): no :system fires, and
/// part-of and a reasoned exception do not fire.
#[test]
fn services_without_a_declared_system_are_red() {
    let job = |name: &str, ty: Option<&str>| match ty {
        Some(ty) => format!("(defk {} [foundation]\n  {{:pre [(: foundation {})] :post [(: % int)] :tags {{:context \"app\" :role \"entry\"}}}}\n  \"job。\"\n  1)\n", name, ty),
        None => format!("(defk {} [foundation]\n  {{:post [(: % int)] :tags {{:context \"app\" :role \"entry\"}}}}\n  \"job。\"\n  1)\n", name),
    };
    let files = [
        ("app/foundation/host.hy", tags("shared", "foundation") + "(defk with-host [body] body)\n"),
        (
            "app/billing/entry/system.hy",
            tags("billing", "entry")
                + &job("billing-job", Some("BillingFoundation"))
                + "(defsystem billing-system [foundation]\n  \"Billing system\"\n  (billing (billing-job foundation) :needs #{\"pg\"}))\n",
        ),
        ("app/ledger/entry/main.hy", tags("ledger", "entry") + "(defk start [] 2)\n"),
        (
            "app/orders/entry/system.hy",
            tags("orders", "entry")
                + &job("orders-job", Some("OrdersFoundation"))
                + &job("plain-job", Some("(of Callable [str] int)"))
                + &job("bare-job", None)
                + "(defsystem orders-system [foundation programs]\n  (orders (orders-job foundation)))\n\
                   (defsystem orders-plain [foundation]\n  (plain (plain-job foundation)))\n\
                   (defsystem orders-bare [foundation]\n  (bare (bare-job foundation)))\n\
                   (defsystem orders-typed [#^ OrdersFoundation foundation]\n  (typed (bare-job foundation)))\n\
                   (defsystem orders-typed-callable [#^ Callable foundation]\n  (callable (orders-job foundation)))\n\
                   (defsystem orders-typed-two [#^ OrdersFoundation foundation programs]\n  (two (orders-job foundation)))\n",
        ),
        ("app/orders/entry/main.hy", tags("orders", "entry") + "(defk take [] 3)\n"),
        ("app/stock/entry/main.hy", tags("stock", "entry") + "(defk count-all [] 4)\n"),
        (
            "app/sim/systems.hy",
            tags("sim", "entry") + &job("stock-job", Some("StockFoundation")) + "(defsystem stock-system [foundation]\n  (stock (stock-job foundation)))\n",
        ),
        ("app/archive/entry/main.hy", tags("archive", "entry") + "(defk keep [] 5)\n"),
        ("app/reports/entry/main.hy", tags("reports", "entry") + "(defk send [] 6)\n"),
        ("app/tasks/entry/main.hy", tags("tasks", "entry") + "(defk run-task [] 7)\n"),
        ("app/agents/entry/main.hy", tags("agents", "entry") + "(defk act [] 8)\n"),
        ("app/helpers/entry/main.hy", tags("helpers", "entry") + "(defk help [] 9)\n"),
        ("app/jobs/entry/main.hy", tags("jobs", "entry") + "(defk work [] 10)\n"),
        ("app/catalog/entry/main.hy", tags("catalog", "entry") + "(defk allowed [] 11)\n"),
    ];
    let dir = world_repo_with(&files, "", "[\"DOEFF173\"]");
    let arch_path = dir.path().join("architecture.hy");
    let text = std::fs::read_to_string(&arch_path)
        .unwrap()
        .replace("{:layers [core entry]})", "{:layers [core entry] :system \"app.billing.entry.system:billing-system\"})")
        + "(defservice ledger \"Ledger\" {:layers [core entry]})\n\
           (defservice orders \"Orders\" {:layers [core entry] :system [\"app.orders.entry.system:orders-system\" \"app.orders.entry.system:orders-plain\"\n\
             \"app.orders.entry.system:orders-bare\" \"app.orders.entry.main:take\" \"app.orders.entry.system:gone\"\n\
             \"app.orders.entry.system:orders-typed\" \"app.orders.entry.system:orders-typed-callable\" \"app.orders.entry.system:orders-typed-two\"]})\n\
           (defservice stock \"Stock\" {:layers [core entry] :system \"app.sim.systems:stock-system\"})\n\
           (defservice archive \"Archive\" {:layers [core entry] :system {:exempt \"\"}})\n\
           (defservice reports \"Reports\" {:layers [core entry] :system {:exempt \"left on the old route — started per machine, not placed in the cluster system\"}})\n\
           (defservice catalog \"Allow-list\" {:layers [core entry] :system {:exempt \"a part with no process — no main or deploy, only read and used by other services\"}})\n\
           (defservice tasks \"Tasks\" {:layers [core entry] :system \"app.billing.entry.system:billing-system\"})\n\
           (defservice agents \"Agents\" {:layers [core entry] :system {:part-of \"app.billing.entry.system:billing-system\"}})\n\
           (defservice helpers \"Helpers\" {:layers [core entry] :system {:part-of \"app.billing.entry.system:nowhere\"}})\n\
           (defservice jobs \"Jobs\" {:layers [core entry] :system {:part-of \"app.orders.entry.main:take\"}})\n\
           (defservice notes \"Notes\" {:layers [core]})\n\
           (defservice vault \"Vault\" {:layers [core] :system {:part-of \"app.billing.entry.system:billing-system\"}})\n\
           (defservice parts \"Parts\" {:layers [core] :system {:exempt \"a part with no process — only read by other services\"}})\n";
    std::fs::write(&arch_path, text).unwrap();
    let (_, report) = editor(dir.path());
    assert_eq!(
        keys(&report, "DOEFF173"),
        vec![
            "architecture.hy::DOEFF173::archive::exempt",
            "architecture.hy::DOEFF173::helpers::app.billing.entry.system:nowhere",
            "architecture.hy::DOEFF173::jobs::app.orders.entry.main:take",
            "architecture.hy::DOEFF173::ledger",
            // A service without an entry layer is also counted (the custody shape). vault (part-of) and parts (reasoned exception) do not fire.
            "architecture.hy::DOEFF173::notes",
            "architecture.hy::DOEFF173::orders::app.orders.entry.main:take",
            "architecture.hy::DOEFF173::orders::app.orders.entry.system:gone",
            "architecture.hy::DOEFF173::orders::app.orders.entry.system:orders-bare::bare-job",
            "architecture.hy::DOEFF173::orders::app.orders.entry.system:orders-plain::plain-job",
            "architecture.hy::DOEFF173::orders::app.orders.entry.system:orders-system::params",
            "architecture.hy::DOEFF173::orders::app.orders.entry.system:orders-typed-callable::orders-typed-callable",
            "architecture.hy::DOEFF173::orders::app.orders.entry.system:orders-typed-two::params",
            "architecture.hy::DOEFF173::stock::app.sim.systems:stock-system",
            "architecture.hy::DOEFF173::tasks::app.billing.entry.system:billing-system",
        ],
        "{}",
        report
    );
    // A declaration pointing at another service's entry system is also red (:system is the system in that service's own entry layer — the decision of cisco-c8 and #2188).
    let borrowed = violation(&report, "architecture.hy::DOEFF173::tasks::app.billing.entry.system:billing-system");
    assert!(borrowed["message"].as_str().unwrap().contains("not in the entry layer"), "{}", borrowed["message"]);
    // part-of (that service's code runs inside another service's system): it may point at another service's entry system (agents does not fire).
    // Red if the target does not exist or is not a defsystem.
    let nowhere = violation(&report, "architecture.hy::DOEFF173::helpers::app.billing.entry.system:nowhere");
    assert!(nowhere["message"].as_str().unwrap().contains("no definition found"), "{}", nowhere["message"]);
    let not_system = violation(&report, "architecture.hy::DOEFF173::jobs::app.orders.entry.main:take");
    assert!(not_system["message"].as_str().unwrap().contains("not a defsystem"), "{}", not_system["message"]);
    let missing = violation(&report, "architecture.hy::DOEFF173::ledger");
    assert!(missing["message"].as_str().unwrap().contains("service ledger did not declare :system"), "{}", missing["message"]);
    assert_eq!(missing["level"], "critical", "{}", missing);
    let two = violation(&report, "architecture.hy::DOEFF173::orders::app.orders.entry.system:orders-system::params");
    assert!(two["message"].as_str().unwrap().contains("arguments are not exactly one foundation ([foundation programs])"), "{}", two["message"]);
    let plain = violation(&report, "architecture.hy::DOEFF173::orders::app.orders.entry.system:orders-plain::plain-job");
    assert!(plain["message"].as_str().unwrap().contains("(of Callable [str] int)"), "{}", plain["message"]);
    let bare = violation(&report, "architecture.hy::DOEFF173::orders::app.orders.entry.system:orders-bare::bare-job");
    assert!(bare["message"].as_str().unwrap().contains("not written"), "{}", bare["message"]);
    let take = violation(&report, "architecture.hy::DOEFF173::orders::app.orders.entry.main:take");
    assert!(take["message"].as_str().unwrap().contains("not a defsystem"), "{}", take["message"]);
    let outside = violation(&report, "architecture.hy::DOEFF173::stock::app.sim.systems:stock-system");
    assert!(outside["message"].as_str().unwrap().contains("not in the entry layer"), "{}", outside["message"]);
}

/// The sample repo for DOEFF207: two production systems (billing, orders) and one simulation system that is not a production system. `outside` = the value of `:outside-writers`
/// written in architecture.hy (None = not written).
fn access_repo(outside: Option<&str>) -> tempfile::TempDir {
    let job = |name: &str| format!("(defk {} [foundation]\n  {{:post [(: % int)] :tags {{:context \"app\" :role \"entry\"}}}}\n  \"job。\"\n  1)\n", name);
    let files = [
        ("app/foundation/host.hy", tags("shared", "foundation") + "(defk with-host [body] body)\n"),
        (
            "app/billing/entry/system.hy",
            tags("billing", "entry")
                + &job("billing-job")
                + &job("audit-job")
                + &job("bare-job")
                + "(defsystem billing-system [foundation]\n  \"Billing system\"\n\
                   (billing (billing-job foundation) :needs #{\"pg\"} :reads #{\"store:orders\" \"store:audit\" \"ledger:items\"} :writes #{\"store:bills\"})\n\
                   (audit (audit-job foundation) :needs #{\"pg\"} :reads #{} :writes #{\"store:audit\"})\n\
                   (bare (bare-job foundation) :needs #{\"pg\"}))\n",
        ),
        (
            "app/orders/entry/system.hy",
            tags("orders", "entry")
                + &job("orders-job")
                + "(defsystem orders-system [foundation]\n  (orders (orders-job foundation) :needs #{\"pg\"} :reads #{\"store:bills\" \"record:turn\"} :writes #{\"store:orders\"}))\n",
        ),
        (
            "app/sim/systems.hy",
            // A simulation-system job's write is not counted as a writer (even if it writes record:turn, the production orders read stays red).
            tags("sim", "entry")
                + &job("stock-job")
                + "(defsystem stock-system [foundation]\n  (stock (stock-job foundation) :needs #{\"pg\"} :reads #{\"store:nothing\"} :writes #{\"record:turn\"}))\n",
        ),
    ];
    let dir = world_repo_with(&files, "", "[\"DOEFF207\"]");
    let arch_path = dir.path().join("architecture.hy");
    let declared = match outside {
        Some(table) => format!(":foundation foundation\n  :outside-writers {}", table),
        None => ":foundation foundation".to_string(),
    };
    let text = std::fs::read_to_string(&arch_path)
        .unwrap()
        .replace(":foundation foundation", &declared)
        .replace("{:layers [core entry]})", "{:layers [core entry] :system \"app.billing.entry.system:billing-system\"})")
        + "(defservice orders \"Orders\" {:layers [core entry] :system \"app.orders.entry.system:orders-system\"})\n";
    std::fs::write(&arch_path, text).unwrap();
    dir
}

/// doeff-linter finds this kind of violation — a production-system job
/// is red if the pair it reads has neither a production job's :writes nor an :outside-writers line (the shape where a new entry screen read a conversation record that had no writer in production).
/// It is red if a production-system job has no field. A simulation system that is not a production system is not counted.
#[test]
fn production_reads_without_a_writer_are_red() {
    let dir = access_repo(Some("{\"ledger:items\" \"a tool outside the ledger\"}"));
    let (_, report) = editor(dir.path());
    assert_eq!(
        keys(&report, "DOEFF207"),
        vec![
            "app/billing/entry/system.hy::DOEFF207::billing-system::bare::reads",
            "app/billing/entry/system.hy::DOEFF207::billing-system::bare::writes",
            // Tonight's shape: no production job writes the kind of conversation record that a production job reads (only a simulation-system job writes it).
            "app/orders/entry/system.hy::DOEFF207::orders-system::orders::record:turn",
        ]
    );
    let turn = violation(&report, "app/orders/entry/system.hy::DOEFF207::orders-system::orders::record:turn");
    assert!(turn["message"].as_str().unwrap().contains("has no writer"), "{}", turn["message"]);
    assert_eq!(turn["level"], "critical", "{}", turn);
    // If it is listed in the outside-writers table, the same read is green.
    let written = access_repo(Some("{\"ledger:items\" \"a tool outside the ledger\" \"record:turn\" \"the turn task\"}"));
    let (_, report) = editor(written.path());
    assert_eq!(
        keys(&report, "DOEFF207"),
        vec![
            "app/billing/entry/system.hy::DOEFF207::billing-system::bare::reads",
            "app/billing/entry/system.hy::DOEFF207::billing-system::bare::writes",
        ]
    );
}

/// The sample for a DOEFF207 writer that is not a job: a production-system orders job reads record:turn, and the task Program run-task
/// (app/orders/core/run.hy) claims to write via the contract's `:writes`. `reached` = whether the job calls run-task (whether it is reached from the production entry),
/// `declares` = whether run-task writes :writes. The production entry is decided by the :business-fakes declaration (same as DOEFF143).
fn task_writer_repo(reached: bool, declares: bool) -> tempfile::TempDir {
    let writes = if declares { " :writes #{\"record:turn\"}" } else { "" };
    let (import, call) = if reached { ("(import app.orders.core.run [run-task])\n", "(run-task 1)") } else { ("", "1") };
    let files = [
        ("app/foundation/host.hy", tags("shared", "foundation") + "(defk with-host [body] body)\n"),
        ("app/orders/core/run.hy", tags("orders", "judgment") + &format!("(defk run-task [x]\n  \"Program of the task.\"\n  {{:post [(: % int)]{}}}\n  x)\n", writes)),
        (
            "app/orders/entry/system.hy",
            tags("orders", "entry")
                + import
                + &format!("(defk orders-job [foundation]\n  {{:post [(: % int)] :tags {{:context \"app\" :role \"entry\"}}}}\n  \"job。\"\n  {})\n", call)
                + "(defsystem orders-system [foundation]\n  (orders (orders-job foundation) :needs #{\"pg\"} :reads #{\"record:turn\"} :writes #{}))\n",
        ),
    ];
    let dir = world_repo_with(&files, "", "[\"DOEFF207\"]");
    let arch_path = dir.path().join("architecture.hy");
    let declared = ":foundation foundation\n  :outside-writers {\"ledger:items\" \"a tool outside the ledger\"}\n  \
                    :business-fakes {:simulation [\"app/sim/**\"] :tests [\"tests/**\"] :production [\"app/**\"] :business-modules [\"app.orders\"]}";
    let text = std::fs::read_to_string(&arch_path).unwrap().replace(":foundation foundation", declared)
        + "(defservice orders \"Orders\" {:layers [core entry] :system \"app.orders.entry.system:orders-system\"})\n";
    std::fs::write(&arch_path, text).unwrap();
    dir
}

/// If a task Program reached from the production entry (a system job's Program) claims it in :writes, that pair's read is green. Removing the claim makes it red
/// (the shape where the write vanished from the task's code and the claim vanished too).
#[test]
fn a_reached_function_that_declares_its_writes_is_a_writer() {
    let (_, report) = editor(task_writer_repo(true, true).path());
    assert_eq!(report["errors"], serde_json::json!([]), "{}", report["errors"]);
    assert!(keys(&report, "DOEFF207").is_empty(), "{:?}", keys(&report, "DOEFF207"));
    let (_, report) = editor(task_writer_repo(true, false).path());
    assert_eq!(keys(&report, "DOEFF207"), vec!["app/orders/entry/system.hy::DOEFF207::orders-system::orders::record:turn"]);
}

/// A :writes of a definition not reached from the production entry is not counted as a writer (even if a simulation-only task or an unused definition claims it, the read stays red).
#[test]
fn an_unreached_function_that_declares_writes_is_not_a_writer() {
    let (_, report) = editor(task_writer_repo(false, true).path());
    assert_eq!(keys(&report, "DOEFF207"), vec!["app/orders/entry/system.hy::DOEFF207::orders-system::orders::record:turn"]);
}

/// DOEFF207 is not applied to a repo that does not write :outside-writers (the field is optional in doeff's defsystem — only the production systems of repos that declare it are required).
#[test]
fn reads_are_not_judged_without_outside_writers() {
    let dir = access_repo(None);
    let (_, report) = editor(dir.path());
    assert!(keys(&report, "DOEFF207").is_empty(), "{:?}", keys(&report, "DOEFF207"));
}

/// The sample repo for DOEFF208: in production code (:production of :business-fakes), lines the shape that uses waiting for a record change as the start mechanism, and shapes that do not hit.
/// `declared` = whether :business-fakes is written in architecture.hy (it is not applied to a repo that does not write it).
fn record_wait_repo(declared: bool) -> tempfile::TempDir {
    let files = [
        (
            // Hits: tying a record-change signal source into an entry handler list (read-signal-handler, and records-signal-handler with a module name).
            "app/billing/entry/turn_events.hy",
            tags("billing", "entry")
                + "(import doeff_records.event_source [read-signal-handler])\n(import doeff_records [event-source])\n\
                   (defk run-placer [body]\n  (with-handlers [(read-signal-handler BINDINGS on-moved)] body))\n\
                   (defk run-maker [body]\n  (with-handlers [(event-source.records-signal-handler BINDINGS on-moved)] body))\n",
        ),
        (
            // Hits: waiting for a record change (seconds as a variable, a literal 5.0, the third positional argument). Does not hit: seconds 0, 0.0, no seconds written (default 0),
            // and the spelling in a match pattern.
            "app/billing/core/memo_wait.hy",
            tags("billing", "judgment")
                + "(import doeff_records.effects [WatchChanges WatchEvents])\n\
                   (defk wait-for [cursor left]\n  (<- answer (WatchChanges #(\"message\") cursor :timeout left))\n  answer)\n\
                   (defk wait-literal [cursor]\n  (WatchChanges #(\"message\") cursor :timeout 5.0))\n\
                   (defk wait-stream [after]\n  (WatchEvents \"intake\" after 30))\n\
                   (defk catch-up [cursor]\n  (WatchChanges #(\"message\") cursor :timeout 0.0))\n\
                   (defk catch-up-int [cursor]\n  (WatchEvents \"intake\" 0 :timeout 0))\n\
                   (defk catch-up-default [cursor]\n  (WatchChanges #(\"message\") cursor))\n\
                   (defk waited [ask]\n  (match ask\n    (WatchChanges :timeout timeout) (float timeout)\n    (WatchEvents :timeout t) :if (> t 0) t\n    _ 0.0))\n",
        ),
        (
            // Does not hit: a wait re-emitted inside a handler that answers a record effect (a relay).
            "app/billing/foundation/relay.hy",
            tags("shared", "foundation")
                + "(defhandler records-relay\n  (WatchChanges [tables cursor timeout limit]\n    (<- answer (WatchChanges tables cursor :timeout timeout))\n    (resume answer))\n  \
                   (WatchEvents [stream after timeout]\n    (resume (WatchEvents stream after timeout))))\n",
        ),
        // Does not hit: inside the simulation environment, test files, and the doeff-records package (not users, but the owners of the effect and source).
        ("app/sim/world.hy", tags("sim", "entry") + "(defk emulated [body]\n  (with-handlers [(read-signal-handler BINDINGS on-moved)] body))\n"),
        ("app/billing/tests/test_wait.hy", tags("billing", "entry") + "(deftest waits\n  (WatchChanges #(\"message\") cursor :timeout 5.0))\n"),
        (
            "packages/doeff-records/src/doeff_records/event_source.hy",
            "(defk source-task [tables cursor]\n  (WatchChanges tables cursor :timeout WATCH-SECONDS))\n\
             (val SOURCE (records-signal-handler BINDINGS on-moved))\n"
                .to_string(),
        ),
    ];
    let dir = world_repo_with(&files, "", "[\"DOEFF208\"]");
    if declared {
        let arch_path = dir.path().join("architecture.hy");
        let declared = ":foundation foundation\n  \
                        :business-fakes {:simulation [\"app/sim/**\"] :tests [\"**/tests/**\"] :production [\"app/**\" \"packages/**\"] :business-modules [\"app.billing\"]}";
        let text = std::fs::read_to_string(&arch_path).unwrap().replace(":foundation foundation", declared);
        std::fs::write(&arch_path, text).unwrap();
    }
    dir
}

/// A design that writes a record and waits for the record is forbidden by the linter — record and start are separated:
/// the place where production code makes record changes an event source (tying a signal source), and the place where a wait for a record change
/// with non-zero seconds is emitted outside a record-effect handler are red. Reading once without waiting (seconds 0), simulation, tests, inside doeff-records, inside a handler answering record effects,
/// and match patterns do not hit.
#[test]
fn production_waits_on_record_changes_are_red() {
    let dir = record_wait_repo(true);
    let (_, report) = editor(dir.path());
    assert_eq!(report["errors"], serde_json::json!([]), "{}", report["errors"]);
    assert_eq!(
        keys(&report, "DOEFF208"),
        vec![
            "app/billing/core/memo_wait.hy::DOEFF208::wait-for::WatchChanges",
            "app/billing/core/memo_wait.hy::DOEFF208::wait-literal::WatchChanges",
            "app/billing/core/memo_wait.hy::DOEFF208::wait-stream::WatchEvents",
            "app/billing/entry/turn_events.hy::DOEFF208::run-maker::records-signal-handler",
            "app/billing/entry/turn_events.hy::DOEFF208::run-placer::read-signal-handler",
        ]
    );
    let source = violation(&report, "app/billing/entry/turn_events.hy::DOEFF208::run-placer::read-signal-handler");
    assert_eq!(source["level"], "critical", "{}", source);
    assert!(source["message"].as_str().unwrap().contains("makes record changes an event source"), "{}", source["message"]);
    let wait = violation(&report, "app/billing/core/memo_wait.hy::DOEFF208::wait-for::WatchChanges");
    assert!(wait["message"].as_str().unwrap().contains(":timeout left"), "{}", wait["message"]);
    assert!(!wait["explanation"]["reason"].as_str().unwrap().is_empty(), "{}", wait);
}

/// DOEFF208 is not applied to a repo that does not write :business-fakes (the range of production code, so the range of production code is unknown).
#[test]
fn record_waits_are_not_judged_without_business_fakes() {
    let dir = record_wait_repo(false);
    let (_, report) = editor(dir.path());
    assert!(keys(&report, "DOEFF208").is_empty(), "{:?}", keys(&report, "DOEFF208"));
}

/// The sample repo for DOEFF209: in production code (:production of :business-fakes), lines the shape that repeatedly fetches the same thing with a time wait in between, and shapes that do not hit.
/// `declared` = whether :business-fakes is written in architecture.hy (it is not applied to a repo that does not write it).
fn timed_refetch_repo(declared: bool) -> tempfile::TempDir {
    let files = [
        (
            // Helper: set a deadline s seconds from now and wait just once (since it is once, the helper itself does not hit, and the caller inside a repetition does).
            "app/billing/core/clock_help.hy",
            tags("billing", "judgment")
                + "(defk arm-next [s]\n  (<- now (GetTime))\n  (<- (ArmTimer TAG (+ now (timedelta :seconds s)))))\n",
        ),
        (
            // Hits: a loop that sets an ArmTimer of now + seconds and reads, a Delay loop, a shape wrapped in a helper defk, :poll-seconds,
            // a loop that also tries when there is no mark and has a "reconnect only while unreachable" written (the category does not fit), and a reason outside the vocabulary.
            "app/billing/core/polls.hy",
            tags("billing", "judgment")
                + "(import app.billing.core.clock_help [arm-next])\n\
                   (defk poll-arm []\n  (while True\n    (<- now (GetTime))\n    (<- (ArmTimer TAG (+ now (timedelta :seconds 5))))\n    (<- (WaitForEvent TimerFired))\n    (<- (ReadQueue))))\n\
                   (defk poll-sleep []\n  (while True\n    (<- (Delay 5.0))\n    (<- (ReadQueue))))\n\
                   (defk poll-helper []\n  (while True\n    (<- (arm-next 5.0))\n    (<- (WaitForEvent TimerFired))\n    (<- (ReadQueue))))\n\
                   (defk poll-lib [holder]\n  (SemaphoreSession holder :ttl-seconds 15.0 :poll-seconds 1.0))\n\
                   (defk reconnect-always []\n  (while True\n    ;; 時間で取り直す理由: 届かない間だけの繋ぎ直し\n    (<- (Delay INTERVAL))\n    (<- (Ping))))\n\
                   (defk poll-excuse []\n  (while True\n    (<- (Delay 5.0)) ; 時間で取り直す理由: no other way\n    (<- (ReadQueue))))\n\
                   (defk poll-kube []\n  (while True\n    (<- (Delay 5.0)) ; 時間で取り直す理由: 相手に変更の知らせが無い: Kubernetes — tried it\n    (<- (ReadPods))))\n\
                   (defk poll-unproven []\n  (while True\n    (<- (Delay 5.0)) ; 時間で取り直す理由: 相手に変更の知らせが無い: custody-store\n    (<- (ReadCustody))))\n",
        ),
        (
            // Does not hit: a deadline derived from a row, the upper-limit seconds for waiting for change (DOEFF208's side), a one-time deadline, a write-only loop (with a reason),
            // a counterpart with no change notification (a reason with the counterpart and the basis for the check), a reconnect that tries only while the mark is present (with a reason), a single wait handed to another task, the zero-second concession, a sleep for a deadline difference,
            // and a request timeout.
            "app/billing/core/fine.hy",
            tags("billing", "judgment")
                + "(import app.billing.core.clock_help [arm-next])\n\
                   (defk until-due [row]\n  (while True\n    (<- (ArmTimer TAG row.deadline))\n    (<- (WaitForEvent TimerFired))\n    (<- (ReadQueue))))\n\
                   (defk long-poll [c]\n  (while True\n    (<- (WatchChanges #(\"t\") c :timeout 30))\n    (<- (ReadQueue))))\n\
                   (defk once []\n  (<- now (GetTime))\n  (<- (ArmTimer TAG (+ now (timedelta :seconds 5))))\n  (<- (WaitForEvent TimerFired)))\n\
                   (defk beat []\n  (while True\n    ;; 時間で取り直す理由: 書くだけ: 生存の印\n    (<- (arm-next 5.0))\n    (<- (WaitForEvent TimerFired))\n    (<- (WriteBeat))))\n\
                   (defk custody []\n  (while True\n    (<- (Delay 60.0)) ; 時間で取り直す理由: 相手に変更の知らせが無い: custody-store — custody's API documentation has no section on change notifications\n    (<- (ReadCustody))))\n\
                   (defk reconnect [url]\n  (while True\n    (<- answer (Ping url))\n    (match answer\n      (Unreachable) (do\n        ;; 時間で取り直す理由: 届かない間だけの繋ぎ直し\n        (<- (Delay 2.0)))\n      _ (return answer))))\n\
                   (defk spawner []\n  (while True\n    (<- (Spawn (arm-next 5.0)))\n    (<- (WaitForEvent Moved))))\n\
                   (defk yields [due]\n  (while True\n    (<- now (GetTime))\n    (<- (Delay 0.0))\n    (<- (Delay (- due now)))\n    (<- (HttpRequest URL :timeout 5.0))))\n",
        ),
        // Hits: services/record leaked by the previous split, and doeff packages (including inside doeff-core-effects, doeff-traverse, and doeff-records).
        ("services/record/serving.hy", "(defk store-watch []\n  (while True\n    (<- (Delay 5.0))\n    (<- (ReadStore))))\n".to_string()),
        (
            "packages/doeff-core-effects/doeff_core_effects/os_process.hy",
            "(defk wait-exit [p]\n  (while (running? p)\n    (<- (Delay 0.02))))\n".to_string(),
        ),
        ("packages/doeff-traverse/doeff_traverse/walk.hy", "(defk walk-poll []\n  (while True\n    (<- (Delay 1.0))\n    (<- (Probe))))\n".to_string()),
        (
            "packages/doeff-records/src/doeff_records/maintenance.hy",
            "(defk maintain [s]\n  (while True\n    (<- (Delay s))\n    (<- (Compact))))\n".to_string(),
        ),
        // Does not hit: the simulation environment and test files (outside the population).
        ("app/sim/world.hy", tags("sim", "entry") + "(defk emulated []\n  (while True\n    (<- (Delay 5.0))\n    (<- (ReadQueue))))\n"),
        ("app/billing/tests/test_poll.hy", tags("billing", "entry") + "(deftest polls\n  (while True\n    (<- (Delay 5.0))))\n"),
    ];
    let dir = world_repo_with(&files, "", "[\"DOEFF209\"]");
    if declared {
        let arch_path = dir.path().join("architecture.hy");
        let declared = ":foundation foundation\n  \
                        :business-fakes {:simulation [\"app/sim/**\"] :tests [\"**/tests/**\"] :production [\"app/**\" \"services/**\" \"packages/**\"] :business-modules [\"app.billing\"]}";
        let text = std::fs::read_to_string(&arch_path).unwrap().replace(":foundation foundation", declared);
        std::fs::write(&arch_path, text).unwrap();
    }
    dir
}

/// Repeated fetches are all to be fixed, and limited to a last resort:
/// a place where a production-code Program fetches the same thing repeatedly with a time wait in between
/// is red — an ArmTimer of now + seconds, Delay, a shape wrapped in a helper definition, :poll-seconds. A deadline wait, the upper-limit seconds for waiting for change, a one-time deadline,
/// and a place with a reason in the closed vocabulary pass. The population also includes services/record and doeff packages (doeff-core-effects, doeff-traverse, doeff-records).
#[test]
fn production_polling_on_timers_is_red() {
    let dir = timed_refetch_repo(true);
    let (_, report) = editor(dir.path());
    assert_eq!(report["errors"], serde_json::json!([]), "{}", report["errors"]);
    assert_eq!(
        keys(&report, "DOEFF209"),
        vec![
            "app/billing/core/polls.hy::DOEFF209::poll-arm::ArmTimer::periodic",
            "app/billing/core/polls.hy::DOEFF209::poll-excuse::Delay::periodic",
            "app/billing/core/polls.hy::DOEFF209::poll-helper::arm-next::periodic",
            "app/billing/core/polls.hy::DOEFF209::poll-kube::Delay::periodic",
            "app/billing/core/polls.hy::DOEFF209::poll-lib::SemaphoreSession::periodic",
            "app/billing/core/polls.hy::DOEFF209::poll-sleep::Delay::periodic",
            "app/billing/core/polls.hy::DOEFF209::poll-unproven::Delay::periodic",
            "app/billing/core/polls.hy::DOEFF209::reconnect-always::Delay::periodic",
            "packages/doeff-core-effects/doeff_core_effects/os_process.hy::DOEFF209::wait-exit::Delay::periodic",
            "packages/doeff-records/src/doeff_records/maintenance.hy::DOEFF209::maintain::Delay::periodic",
            "packages/doeff-traverse/doeff_traverse/walk.hy::DOEFF209::walk-poll::Delay::periodic",
            "services/record/serving.hy::DOEFF209::store-watch::Delay::periodic",
        ]
    );
    let arm = violation(&report, "app/billing/core/polls.hy::DOEFF209::poll-arm::ArmTimer::periodic");
    assert_eq!(arm["level"], "critical", "{}", arm);
    assert!(!arm["explanation"]["reason"].as_str().unwrap().is_empty(), "{}", arm);
    let helper = violation(&report, "app/billing/core/polls.hy::DOEFF209::poll-helper::arm-next::periodic");
    assert!(helper["message"].as_str().unwrap().contains("clock_help.hy:"), "{}", helper["message"]);
    let always = violation(&report, "app/billing/core/polls.hy::DOEFF209::reconnect-always::Delay::periodic");
    assert!(always["message"].as_str().unwrap().contains("refetch after unreachable"), "{}", always["message"]);
    let excuse = violation(&report, "app/billing/core/polls.hy::DOEFF209::poll-excuse::Delay::periodic");
    assert!(excuse["message"].as_str().unwrap().contains("outside the closed vocabulary"), "{}", excuse["message"]);
    let kube = violation(&report, "app/billing/core/polls.hy::DOEFF209::poll-kube::Delay::periodic");
    assert!(kube["message"].as_str().unwrap().contains("this party has change notifications (Kubernetes)"), "{}", kube["message"]);
    let unproven = violation(&report, "app/billing/core/polls.hy::DOEFF209::poll-unproven::Delay::periodic");
    assert!(unproven["message"].as_str().unwrap().contains("how it was verified"), "{}", unproven["message"]);
}

/// DOEFF209 is not applied to a repo that does not write :business-fakes (the declaration of the range of production code).
#[test]
fn polling_on_timers_is_not_judged_without_business_fakes() {
    let dir = timed_refetch_repo(false);
    let (_, report) = editor(dir.path());
    assert!(keys(&report, "DOEFF209").is_empty(), "{:?}", keys(&report, "DOEFF209"));
}

/// Add a registry dir and write the key `key` into a file in it (try listing it as a known hit).
fn register_key(root: &Path, key: &str) {
    let pyproject = root.join("pyproject.toml");
    let settings = std::fs::read_to_string(&pyproject).unwrap() + "[tool.doeff-linter.registry]\ndirs = [\"registry/BREACHES\"]\n";
    std::fs::write(&pyproject, settings).unwrap();
    let registry = root.join("registry/BREACHES");
    std::fs::create_dir_all(&registry).unwrap();
    std::fs::write(registry.join("known.txt"), format!("{}\nTry listing it as a known hit (a sample showing it is not lowered)\n", key)).unwrap();
}

/// Even if the keys of DOEFF208 and 209 are listed in the registry, the hits stay error, critical, and outside the registry (not turned into passing by a known list —
/// the same shape as DOEFF206's intent_fakes_in_verification_are_not_lowered_by_the_registry).
#[test]
fn record_waits_and_polling_are_not_lowered_by_the_registry() {
    for (dir, rule, key) in [
        (record_wait_repo(true), "DOEFF208", "app/billing/core/memo_wait.hy::DOEFF208::wait-for::WatchChanges"),
        (timed_refetch_repo(true), "DOEFF209", "app/billing/core/polls.hy::DOEFF209::poll-sleep::Delay::periodic"),
    ] {
        register_key(dir.path(), key);
        let (_, report) = editor(dir.path());
        assert!(keys(&report, rule).contains(&key.to_string()), "{}", report);
        let found = violation(&report, key);
        assert_eq!(found["severity"], "error", "{}", found);
        assert_eq!(found["level"], "critical", "{}", found);
        assert_eq!(found["registered"], false, "{}", found);
    }
}

/// Run editor-json with the named paths and the baseline report, and return (exit code, the new critical identifiers in lexicographic order).
fn named_against_baseline(root: &Path, baseline: &Path, named: &[&str]) -> (i32, Vec<String>) {
    let mut args = vec!["--output-format", "editor-json", "--no-log", "--whole-repo-rules", "--baseline-report", baseline.to_str().unwrap()];
    args.extend_from_slice(named);
    let (code, stdout, stderr) = run(root, &args, None);
    let report: Value = serde_json::from_str(&stdout).unwrap_or_else(|e| panic!("not JSON ({}): {}\n{}", e, stdout, stderr));
    let mut fresh: Vec<String> =
        report["new_critical"].as_array().unwrap_or_else(|| panic!("new_critical is missing: {}", report)).iter().map(|v| v.as_str().unwrap().to_string()).collect();
    fresh.sort();
    (code, fresh)
}

/// cisco-c8's approval — the shape of Rule A's entry: the critical of a rule with no known list (a rule not lowered by the registry — DOEFF206 to 209)
/// enters new_critical if it is in a named path (a changed file), even if the baseline report has the same key (it is lowered neither by the baseline diff nor by the registry). A hit in a file
/// that is not named does not enter. A whole run with no named paths is only the baseline diff (the whole count is reported daily).
#[test]
fn rules_without_a_registry_block_their_hits_in_named_files_even_when_the_baseline_has_them() {
    let dir = record_wait_repo(true);
    let root = dir.path();
    let baseline = baseline_file(root);
    let (code, fresh) = named_against_baseline(root, &baseline, &["app/billing/core/memo_wait.hy"]);
    assert_eq!(
        fresh,
        vec![
            "app/billing/core/memo_wait.hy::DOEFF208::wait-for::WatchChanges",
            "app/billing/core/memo_wait.hy::DOEFF208::wait-literal::WatchChanges",
            "app/billing/core/memo_wait.hy::DOEFF208::wait-stream::WatchEvents",
        ]
    );
    assert_eq!(code, 4);
    // A hit in a file that is not named (turn_events.hy) does not enter.
    let (_, fresh) = named_against_baseline(root, &baseline, &["app/billing/foundation/relay.hy"]);
    assert!(fresh.is_empty(), "{:?}", fresh);
    // A run with no named paths is only the baseline diff.
    let (_, fresh) = named_against_baseline(root, &baseline, &[]);
    assert!(fresh.is_empty(), "{:?}", fresh);
    // DOEFF209 goes through the same entry (judge everything, then narrow by the named paths).
    let dir = timed_refetch_repo(true);
    let root = dir.path();
    let baseline = baseline_file(root);
    let (code, fresh) = named_against_baseline(root, &baseline, &["services/record/serving.hy"]);
    assert_eq!(fresh, vec!["services/record/serving.hy::DOEFF209::store-watch::Delay::periodic"]);
    assert_eq!(code, 4);
}

/// A repo with no layer dirs (`<root>/<dir>/entry/`) (a repo split by feature dirs, like merge-queue) declares where its code lives with the defservice
/// `:entry-modules`. A declared service enters the population of DOEFF163 — in the form without a declaration there is no entry dir, so
/// the population was 0 and it did not fire even when the clauses were removed.
fn entry_module_repo(queue: &str) -> tempfile::TempDir {
    let judged = "{:pre [(: writes tuple)] :post [(: % tuple)] :tags {:context \"lease\" :role \"judgment\"}}";
    let files = [
        ("app/foundation/host.hy", tags("shared", "foundation") + "(defk with-host [body] body)\n"),
        ("app/queue/main.hy", "(defk cycle [] 1)\n".to_string()),
        ("app/queue/lease_invariants.hy", format!("(defk fenced-writes [writes]\n  {}\n  \"Fence clause.\"\n  #())\n", judged)),
    ];
    let dir = world_repo_with(&files, "", "[\"DOEFF163\"]");
    let arch_path = dir.path().join("architecture.hy");
    let text = std::fs::read_to_string(&arch_path).unwrap() + &format!("(defservice queue \"Queue\" {{:layers [core] {}}})\n", queue);
    std::fs::write(&arch_path, text).unwrap();
    dir
}

/// Failure case 1: a service that declares `:entry-modules` and has no :invariants is DOEFF163 (critical) even without an entry layer dir.
#[test]
fn a_service_with_entry_modules_and_no_invariants_is_red() {
    let dir = entry_module_repo(":entry-modules [\"app.queue.main\"]");
    let (_, report) = editor(dir.path());
    assert_eq!(keys(&report, "DOEFF163"), vec!["architecture.hy::DOEFF163::queue"], "{}", report);
    let found = violation(&report, "architecture.hy::DOEFF163::queue");
    assert!(found["message"].as_str().unwrap().contains("service queue does not declare :invariants"), "{}", found["message"]);
    assert_eq!(found["level"], "critical", "{}", found);
}

/// Failure case 2: a service that declares `:entry-modules` and a judgment :invariants is green (removing the clause turns it red in the shape of failure case 1).
/// A service with no declaration (neither `:entry-modules` nor an entry layer) is not counted, as before.
#[test]
fn a_service_with_entry_modules_and_a_judgment_invariant_is_green() {
    let dir = entry_module_repo(":entry-modules [\"app.queue.main\"] :invariants [\"app.queue.lease_invariants:fenced-writes\"]");
    let (_, report) = editor(dir.path());
    assert!(keys(&report, "DOEFF163").is_empty(), "{}", report);
    let silent = entry_module_repo("");
    let (_, report) = editor(silent.path());
    assert!(keys(&report, "DOEFF163").is_empty(), "a service with no declaration was counted: {}", report);
}

/// Failure case 3: if the Hy file of an `:entry-modules` module is missing, DOEFF163 (`entry::<module>`) so that a spelling mistake does not silently drop it from the population.
#[test]
fn an_entry_module_without_a_file_is_red() {
    let dir = entry_module_repo(":entry-modules [\"app.queue.mian\"] :invariants [\"app.queue.lease_invariants:fenced-writes\"]");
    let (_, report) = editor(dir.path());
    assert_eq!(keys(&report, "DOEFF163"), vec!["architecture.hy::DOEFF163::queue::entry::app.queue.mian"], "{}", report);
    let found = violation(&report, "architecture.hy::DOEFF163::queue::entry::app.queue.mian");
    assert!(found["message"].as_str().unwrap().contains("Hy file (app/queue/mian.hy) not found"), "{}", found["message"]);
}

/// In a monorepo package (`pkg/pyproject.toml` and `pkg/src/cluster/…`), the config's `root = "src"` aligns module names
/// with import names (`cluster.coord`). architecture.hy is placed at the package root (outside the root), and named by the config's `architecture`.
/// Three variants are made by whether `invariants` is written and whether `root` is written.
fn package_repo(invariants: bool, root: bool) -> tempfile::TempDir {
    let dir = tempfile::TempDir::new().unwrap();
    let settings = format!(
        "[tool.doeff-linter]\n{}architecture = \"architecture.hy\"\ndisable = [\"DOEFF114\", \"DOEFF115\"]\n",
        if root { "root = \"src\"\n" } else { "" }
    );
    let judged = "{:pre [(: before dict) (: after dict)] :post [(: % tuple)] :tags {:context \"cluster\" :role \"judgment\"}}";
    let declared = if invariants { " :invariants [\"cluster.coord_invariants:writes-survive\"]" } else { "" };
    let files = [
        ("pyproject.toml", settings),
        (
            "architecture.hy",
            format!(
                "(defarchitecture pkg :root \"cluster\" :layers [(layer foundation :summary \"foundation\")] :foundation foundation)\n\
                 (defservice coord \"Coordination\" {{:entry-modules [\"cluster.coord\"]{}}})\n",
                declared
            ),
        ),
        ("src/cluster/coord.hy", "(defk run [] 1)\n".to_string()),
        ("src/cluster/coord_invariants.hy", format!("(defk writes-survive [before after]\n  {}\n  \"Clause.\"\n  #())\n", judged)),
    ];
    for (rel, text) in files {
        let path = dir.path().join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
    dir
}

/// Failure case 1: with the config's root = "src", the references in :entry-modules and :invariants resolve, and DOEFF163 is green.
#[test]
fn a_package_with_a_source_root_setting_resolves_its_declarations() {
    let dir = package_repo(true, true);
    let (_, report) = editor(dir.path());
    assert_eq!(report["errors"], serde_json::json!([]), "{}", report);
    assert!(keys(&report, "DOEFF163").is_empty(), "{}", report);
}

/// Failure case 2: removing the clause (:invariants) turns DOEFF163 red. The key names architecture.hy outside the root (src) with a relative `..` (the per-machine absolute path
/// is not put in the key).
#[test]
fn a_package_without_its_clause_is_red_with_a_relative_key() {
    let dir = package_repo(false, true);
    let (_, report) = editor(dir.path());
    assert_eq!(keys(&report, "DOEFF163"), vec!["../architecture.hy::DOEFF163::coord"], "{}", report);
    assert_eq!(violation(&report, "../architecture.hy::DOEFF163::coord")["level"], "critical", "{}", report);
}

/// Failure case 3: if root is not written, the root is the config file's dir and the module name becomes `src.cluster.coord`, so the :entry-modules module is not found
/// (evidence that the config's root is in effect).
#[test]
fn a_package_without_the_source_root_setting_cannot_find_its_modules() {
    let dir = package_repo(true, false);
    let (_, report) = editor(dir.path());
    assert!(
        keys(&report, "DOEFF163").contains(&"architecture.hy::DOEFF163::coord::entry::cluster.coord".to_string()),
        "{}",
        report
    );
}

/// K2: for each service with an entry layer, if there is no counterexample of a broken handler (a deftest that reaches a clause of the counterexample table and also reaches that service's entry),
/// DOEFF164 (critical) at the defservice position. billing runs a broken handler of its own business effect in its own test (present).
/// stock runs a broken handler of a foundation effect (an effect under no service's dir) in a simulation test (present — also counted as a table hit, so not stale).
/// ledger's simulation test reaches the entry but has no counterexample (red). notes has no entry layer (not counted).
#[test]
fn services_without_a_counterexample_are_red() {
    let files = [
        ("app/foundation/host.hy", tags("shared", "foundation") + "(defk with-host [body] body)\n"),
        ("app/foundation/clock_effects.hy", "(import doeff [EffectBase])\n(defclass Now [EffectBase])\n".to_string()),
        ("app/billing/intent/effects.hy", "(import doeff [EffectBase])\n(defclass Charge [EffectBase])\n".to_string()),
        ("app/billing/entry/main.hy", tags("billing", "entry") + "(import app.billing.intent.effects [Charge])\n(defk run [] (Charge))\n"),
        (
            "app/billing/tests/test_broken.hy",
            "(import app.billing.intent.effects [Charge])\n(import app.billing.entry.main [run])\n\
             (defhandler broken-charge (Charge [] (resume 0)))\n(deftest test-broken-charge (with-handlers [broken-charge] (run)))\n"
                .to_string(),
        ),
        ("app/ledger/entry/main.hy", tags("ledger", "entry") + "(defk start [] 2)\n"),
        ("app/sim/tests/test_ledger.hy", "(import app.ledger.entry.main [start])\n(deftest test-ledger-on-sim (start))\n".to_string()),
        ("app/stock/entry/main.hy", tags("stock", "entry") + "(import app.foundation.clock_effects [Now])\n(defk tick [] (Now))\n"),
        ("app/sim/broken_clock.hy", "(import app.foundation.clock_effects [Now])\n(defhandler stopped-clock (Now [] (resume 0)))\n".to_string()),
        (
            "app/sim/tests/test_stock.hy",
            "(import app.sim.broken_clock [stopped-clock])\n(import app.stock.entry.main [tick])\n\
             (deftest test-stopped-clock (with-handlers [stopped-clock] (tick)))\n"
                .to_string(),
        ),
        (
            "tables/COUNTEREXAMPLES/billing.txt",
            "app/billing/tests/test_broken.hy::broken-charge::app.billing.intent.effects.Charge\nA broken handler that returns 0 for billing\n".to_string(),
        ),
        ("tables/COUNTEREXAMPLES/stock.txt", "app/sim/broken_clock.hy::stopped-clock::app.foundation.clock_effects.Now\nA stopped clock\n".to_string()),
    ];
    let dir = world_repo_with(&files, "", "[\"DOEFF143\", \"DOEFF157\", \"DOEFF164\", \"DOEFF176\"]");
    let arch_path = dir.path().join("architecture.hy");
    let fakes = ":foundation foundation\n  :verification-environment \"sim\"\n  :business-fakes {:simulation [\"app/sim/**\"] :assembly [\"app/*/entry/**\"] \
                 :tests [\"**/tests/**\"] :production [\"app/**\"] :business-modules [\"app.billing\"] :counterexamples \"tables/COUNTEREXAMPLES\"}";
    let text = std::fs::read_to_string(&arch_path).unwrap().replace(":foundation foundation", fakes)
        + "(defservice ledger \"Ledger\" {:layers [core entry]})\n(defservice stock \"Stock\" {:layers [core entry]})\n(defservice notes \"Notes\" {:layers [core]})\n";
    std::fs::write(&arch_path, text).unwrap();
    let (_, report) = editor(dir.path());
    assert_eq!(keys(&report, "DOEFF164"), vec!["architecture.hy::DOEFF164::ledger"], "{}", report);
    let found = violation(&report, "architecture.hy::DOEFF164::ledger");
    assert!(found["message"].as_str().unwrap().contains("service ledger has no counterexample of a broken handler"), "{}", found["message"]);
    assert_eq!(found["severity"], "error", "{}", found);
    // A row of a broken handler that answers a foundation effect is a table hit (it does not become the old-row DOEFF176).
    assert!(keys(&report, "DOEFF176").iter().all(|k| !k.contains("stopped-clock")), "{}", report);
}

/// A dir with no :business-fakes :unserved (a table that fixes violations, in the shrinking direction) is read as an empty table (one notice line, not put in errors
/// — git does not keep an empty dir when the last row is removed). A dir with no declaration list (:counterexamples) is unreadable as before (errors).
#[test]
fn an_absent_unserved_table_is_empty_but_an_absent_declaration_list_is_unreadable() {
    let files = [("app/foundation/host.hy", tags("shared", "foundation") + "(defk with-host [body] body)\n")];
    let dir = world_repo_with(&files, "", "[\"DOEFF143\"]");
    let arch_path = dir.path().join("architecture.hy");
    let fakes = ":foundation foundation\n  :verification-environment \"sim\"\n  :business-fakes {:simulation [\"app/sim/**\"] :assembly [\"app/*/entry/**\"] \
                 :tests [\"**/tests/**\"] :production [\"app/**\"] :business-modules [\"app.billing\"] \
                 :counterexamples \"tables/COUNTEREXAMPLES\" :unserved \"tables/EXTERNAL-UNSERVED\"}";
    let text = std::fs::read_to_string(&arch_path).unwrap().replace(":foundation foundation", fakes);
    std::fs::write(&arch_path, text).unwrap();
    let (_, report) = editor(dir.path());
    let errors: Vec<&str> = report["errors"].as_array().unwrap().iter().filter_map(Value::as_str).collect();
    assert!(errors.iter().all(|e| !e.contains("EXTERNAL-UNSERVED")), "a missing :unserved table is not a read error: {:?}", errors);
    assert!(errors.iter().any(|e| e.contains("tables/COUNTEREXAMPLES") && e.contains("cannot read")), "a missing declaration list is unreadable: {:?}", errors);
    // The notice goes to stderr in text output (the same channel as the notice for a dir with no registry — #1732)
    let (_, _, stderr) = run(dir.path(), &["--output-format", "text", "--no-log"], None);
    assert!(stderr.contains("notice") && stderr.contains("tables/EXTERNAL-UNSERVED"), "the empty reading is announced: {}", stderr);
}

/// Check DOEFF143 (simulation fakes) and DOEFF157 (test-only fakes) by naming them by rule ID.
/// The simulation environment's fake-charge and the test file's test-charge answer the business effect Charge rather than tap (firing examples). In the same location, a tap handler that passes the received effect
/// straight on (watch-charge, which resumes the re-performed answer; watch-refund, which reperforms —
/// `(resume (Charge))` is read as a clause that answers the effect value itself), and a deliberately broken handler in the counterexample table (broken-refund, broken-charge) do not fire (silent examples).
#[test]
fn simulation_fakes_and_test_only_fakes_are_red_but_taps_and_counterexamples_are_not() {
    let files = [
        ("app/foundation/host.hy", tags("shared", "foundation") + "(defk with-host [body] body)\n"),
        ("app/billing/intent/effects.hy", "(import doeff [EffectBase])\n(defclass Charge [EffectBase])\n(defclass Refund [EffectBase])\n".to_string()),
        (
            "app/sim/fake_billing.hy",
            "(import app.billing.intent.effects [Charge Refund])\n\
             (defhandler fake-charge (Charge [] (resume 0)))\n\
             (defhandler watch-charge (Charge [] (<- charged effect) (resume charged)))\n\
             (defhandler broken-refund (Refund [] (resume 0)))\n"
                .to_string(),
        ),
        (
            "app/billing/tests/test_fakes.hy",
            "(import app.billing.intent.effects [Charge Refund])\n\
             (defhandler test-charge (Charge [] (resume 1)))\n\
             (defhandler watch-refund (Refund [] (reperform effect)))\n\
             (defhandler broken-charge (Charge [] (resume 0)))\n\
             (deftest test-with-handlers (with-handlers [test-charge watch-refund broken-charge] 1))\n"
                .to_string(),
        ),
        ("tables/COUNTEREXAMPLES/sim_refund.txt", "app/sim/fake_billing.hy::broken-refund::app.billing.intent.effects.Refund\nA broken handler that returns 0 for a refund\n".to_string()),
        (
            "tables/COUNTEREXAMPLES/test_charge.txt",
            "app/billing/tests/test_fakes.hy::broken-charge::app.billing.intent.effects.Charge\nA broken handler that returns 0 for billing\n".to_string(),
        ),
    ];
    let dir = world_repo_with(&files, "", "[\"DOEFF143\", \"DOEFF157\"]");
    let arch_path = dir.path().join("architecture.hy");
    let fakes = ":foundation foundation\n  :verification-environment \"sim\"\n  :business-fakes {:simulation [\"app/sim/**\"] :assembly [\"app/*/entry/**\"] \
                 :tests [\"**/tests/**\"] :production [\"app/**\"] :business-modules [\"app.billing\"] :counterexamples \"tables/COUNTEREXAMPLES\"}";
    let text = std::fs::read_to_string(&arch_path).unwrap().replace(":foundation foundation", fakes);
    std::fs::write(&arch_path, text).unwrap();
    let (_, report) = editor(dir.path());
    assert_eq!(report["errors"], serde_json::json!([]), "{}", report["errors"]);
    let fake = "app/sim/fake_billing.hy::DOEFF143::fake-charge::app.billing.intent.effects.Charge";
    assert_eq!(keys(&report, "DOEFF143"), vec![fake], "{}", report);
    assert!(violation(&report, fake)["message"].as_str().unwrap().contains("(reachable only from the simulation root)"), "{}", violation(&report, fake));
    let test_only = "app/billing/tests/test_fakes.hy::DOEFF157::test-charge::app.billing.intent.effects.Charge";
    assert_eq!(keys(&report, "DOEFF157"), vec![test_only], "{}", report);
    assert!(violation(&report, test_only)["message"].as_str().unwrap().contains("test-only fake"), "{}", violation(&report, test_only));
    assert_eq!(violation(&report, test_only)["severity"], "error");
}

/// Old rows of the counterexample table that no longer hit are emitted as DOEFF176 and not counted in DOEFF143 (fakes) (the count of fakes and the count of old rows are counted separately by rule number).
/// Of the table's 2 rows, broken-refund hits a broken handler that still exists (silent example), and gone-charge hits no clause (firing example).
/// Without enabling DOEFF176, old rows do not appear (they do not go back to DOEFF143).
#[test]
fn a_stale_counterexample_row_is_doeff176_not_a_doeff143_fake() {
    let files = [
        ("app/foundation/host.hy", tags("shared", "foundation") + "(defk with-host [body] body)\n"),
        ("app/billing/intent/effects.hy", "(import doeff [EffectBase])\n(defclass Charge [EffectBase])\n(defclass Refund [EffectBase])\n".to_string()),
        ("app/sim/fake_billing.hy", "(import app.billing.intent.effects [Refund])\n(defhandler broken-refund (Refund [] (resume 0)))\n".to_string()),
        ("tables/COUNTEREXAMPLES/sim_refund.txt", "app/sim/fake_billing.hy::broken-refund::app.billing.intent.effects.Refund\nA broken handler that returns 0 for a refund\n".to_string()),
        ("tables/COUNTEREXAMPLES/gone_charge.txt", "app/sim/fake_billing.hy::gone-charge::app.billing.intent.effects.Charge\nA removed broken handler\n".to_string()),
    ];
    let fakes = ":foundation foundation\n  :verification-environment \"sim\"\n  :business-fakes {:simulation [\"app/sim/**\"] :assembly [\"app/*/entry/**\"] \
                 :tests [\"**/tests/**\"] :production [\"app/**\"] :business-modules [\"app.billing\"] :counterexamples \"tables/COUNTEREXAMPLES\"}";
    let stale = "tables/COUNTEREXAMPLES::DOEFF176::counterexample-unused::app/sim/fake_billing.hy::gone-charge::app.billing.intent.effects.Charge";
    for (enable, expected) in [("[\"DOEFF143\", \"DOEFF176\"]", vec![stale]), ("[\"DOEFF143\"]", vec![])] {
        let dir = world_repo_with(&files, "", enable);
        let arch_path = dir.path().join("architecture.hy");
        let text = std::fs::read_to_string(&arch_path).unwrap().replace(":foundation foundation", fakes);
        std::fs::write(&arch_path, text).unwrap();
        let (_, report) = editor(dir.path());
        assert_eq!(report["errors"], serde_json::json!([]), "{}: {}", enable, report["errors"]);
        assert_eq!(keys(&report, "DOEFF143"), Vec::<String>::new(), "{}: {}", enable, report);
        assert_eq!(keys(&report, "DOEFF176"), expected, "{}: {}", enable, report);
        if let Some(key) = expected.first() {
            let found = violation(&report, key);
            assert!(found["message"].as_str().unwrap().contains("no longer matches"), "{}", found);
            assert_eq!(found["severity"], "error", "{}", found);
        }
    }
}

/// DOEFF164 is green if a service has at least one counterexample. For each clause in the defservice :clauses, DOEFF167 requires either a broken-handler counterexample claimed by the table row's
/// `breaks: <service>::<clause>` (a deftest reaching the clause also reaches the service's entry), or a :clause-exemptions reason.
/// billing: B1 has a counterexample, B2 has no claiming row (red), B3 is exempted with a reason. stock: the foundation effect's counterexample claims S1 (present — positive control).
/// ledger: does not write :clauses (red by the service name). notes has no entry layer (not counted). A row claiming B9 is a config error.
#[test]
fn clauses_without_a_counterexample_are_red() {
    let files = [
        ("app/foundation/host.hy", tags("shared", "foundation") + "(defk with-host [body] body)\n"),
        ("app/foundation/clock_effects.hy", "(import doeff [EffectBase])\n(defclass Now [EffectBase])\n".to_string()),
        ("app/billing/intent/effects.hy", "(import doeff [EffectBase])\n(defclass Charge [EffectBase])\n".to_string()),
        ("app/billing/entry/main.hy", tags("billing", "entry") + "(import app.billing.intent.effects [Charge])\n(defk run [] (Charge))\n"),
        (
            "app/billing/tests/test_broken.hy",
            "(import app.billing.intent.effects [Charge])\n(import app.billing.entry.main [run])\n\
             (defhandler broken-charge (Charge [] (resume 0)))\n(deftest test-broken-charge (with-handlers [broken-charge] (run)))\n"
                .to_string(),
        ),
        ("app/ledger/entry/main.hy", tags("ledger", "entry") + "(defk start [] 2)\n"),
        ("app/sim/tests/test_ledger.hy", "(import app.ledger.entry.main [start])\n(deftest test-ledger-on-sim (start))\n".to_string()),
        ("app/stock/entry/main.hy", tags("stock", "entry") + "(import app.foundation.clock_effects [Now])\n(defk tick [] (Now))\n"),
        ("app/sim/broken_clock.hy", "(import app.foundation.clock_effects [Now])\n(defhandler stopped-clock (Now [] (resume 0)))\n".to_string()),
        (
            "app/sim/tests/test_stock.hy",
            "(import app.sim.broken_clock [stopped-clock])\n(import app.stock.entry.main [tick])\n\
             (deftest test-stopped-clock (with-handlers [stopped-clock] (tick)))\n"
                .to_string(),
        ),
        (
            "tables/COUNTEREXAMPLES/billing.txt",
            "app/billing/tests/test_broken.hy::broken-charge::app.billing.intent.effects.Charge\nA broken handler that returns 0 for billing\nbreaks: billing::B1\n"
                .to_string(),
        ),
        (
            "tables/COUNTEREXAMPLES/stock.txt",
            "app/sim/broken_clock.hy::stopped-clock::app.foundation.clock_effects.Now\nA stopped clock\nbreaks: stock::S1\n".to_string(),
        ),
    ];
    let dir = world_repo_with(&files, "", "[\"DOEFF143\", \"DOEFF157\", \"DOEFF167\"]");
    let arch_path = dir.path().join("architecture.hy");
    let fakes = ":foundation foundation\n  :verification-environment \"sim\"\n  :business-fakes {:simulation [\"app/sim/**\"] :assembly [\"app/*/entry/**\"] \
                 :tests [\"**/tests/**\"] :production [\"app/**\"] :business-modules [\"app.billing\"] :counterexamples \"tables/COUNTEREXAMPLES\"}";
    let base = std::fs::read_to_string(&arch_path).unwrap().replace(":foundation foundation", fakes).replace(
        "(defservice billing \"Billing\" {:layers [core entry]})",
        "(defservice billing \"Billing\" {:layers [core entry] :clauses [\"B1\" \"B2\" \"B3\"] :clause-exemptions {\"B3\" \"cannot be broken by a broken handler (structural guarantee)\"}})",
    ) + "(defservice ledger \"Ledger\" {:layers [core entry]})\n(defservice stock \"Stock\" {:layers [core entry] :clauses [\"S1\"]})\n\
         (defservice notes \"Notes\" {:layers [core]})\n";
    assert!(base.contains(":clauses [\"B1\""), "billing's declaration cannot be replaced:\n{}", base);
    std::fs::write(&arch_path, &base).unwrap();
    let (_, report) = editor(dir.path());
    assert_eq!(keys(&report, "DOEFF167"), vec!["architecture.hy::DOEFF167::billing::B2", "architecture.hy::DOEFF167::ledger"], "{}", report);
    let gap = violation(&report, "architecture.hy::DOEFF167::billing::B2");
    assert!(gap["message"].as_str().unwrap().contains("service billing clause B2 has no counterexample with a broken handler"), "{}", gap["message"]);
    assert_eq!(gap["severity"], "error", "{}", gap);
    let undeclared = violation(&report, "architecture.hy::DOEFF167::ledger");
    assert!(undeclared["message"].as_str().unwrap().contains("clause names (:clauses)"), "{}", undeclared["message"]);
    assert_eq!(report["errors"], serde_json::json!([]), "{}", report["errors"]);

    // Counterexample: a row claiming a clause not in the declaration is a config error (not silently counted).
    std::fs::write(
        dir.path().join("tables/COUNTEREXAMPLES/billing.txt"),
        "app/billing/tests/test_broken.hy::broken-charge::app.billing.intent.effects.Charge\nA broken handler that returns 0 for billing\nbreaks: billing::B1 billing::B9\n",
    )
    .unwrap();
    let (_, report) = editor(dir.path());
    assert!(report["errors"].to_string().contains("clause B9 is not in service billing's :clauses"), "{}", report["errors"]);

    // Positive control: if it claims B2 (the same counterexample breaks B1 and B2) and ledger exempts all its clauses with reasons, DOEFF167 is 0.
    std::fs::write(
        dir.path().join("tables/COUNTEREXAMPLES/billing.txt"),
        "app/billing/tests/test_broken.hy::broken-charge::app.billing.intent.effects.Charge\nA broken handler that returns 0 for billing\nbreaks: billing::B1 billing::B2\n",
    )
    .unwrap();
    let covered = base.replace(
        "(defservice ledger \"Ledger\" {:layers [core entry]})",
        "(defservice ledger \"Ledger\" {:layers [core entry] :clauses [\"L1\"] :clause-exemptions {\"L1\" \"reason\"}})",
    );
    std::fs::write(&arch_path, covered).unwrap();
    let (_, report) = editor(dir.path());
    assert!(keys(&report, "DOEFF167").is_empty(), "{:?}", keys(&report, "DOEFF167"));
    assert_eq!(report["errors"], serde_json::json!([]), "{}", report["errors"]);
}

/// A service of a repo with no layer dirs (declaring the entry with `:entry-modules` — the merge-queue shape) also enters the population of DOEFF164 and 167,
/// and is present if a deftest reaching a counterexample clause reaches that entry module. Previously only entry layer dirs were the population, so a `:entry-modules`
/// service was not counted (it did not fire even when the counterexample row was removed), and the link between clauses and counterexamples could not be checked.
/// `row` = whether to place the counterexample table row.
fn entry_module_counterexample_repo(row: bool) -> tempfile::TempDir {
    let mut files = vec![
        ("app/foundation/host.hy", tags("shared", "foundation") + "(defk with-host [body] body)\n"),
        ("app/queue/effects.hy", "(import doeff [EffectBase])\n(defclass Put [EffectBase])\n".to_string()),
        ("app/queue/main.hy", "(import app.queue.effects [Put])\n(defk cycle [] (Put))\n".to_string()),
        ("app/queue/judge.hy", "(defk fenced [writes] {:pre [] :post [] :tags {:context \"queue\" :role \"judgment\"}} \"Clause.\" #())\n".to_string()),
        (
            "tests/test_fence.hy",
            "(import app.queue.effects [Put])\n(import app.queue.main [cycle])\n\
             (defhandler unfenced (Put [] (resume 0)))\n(deftest test-unfenced-breaks-the-fence (with-handlers [unfenced] (cycle)))\n"
                .to_string(),
        ),
    ];
    if row {
        files.push(("tables/COUNTEREXAMPLES/queue.txt", "tests/test_fence.hy::unfenced::app.queue.effects.Put\nA writer that bypasses the fence\nbreaks: queue::Q1\n".to_string()));
    }
    let dir = world_repo_with(&files, "", "[\"DOEFF143\", \"DOEFF163\", \"DOEFF164\", \"DOEFF167\"]");
    std::fs::create_dir_all(dir.path().join("tables/COUNTEREXAMPLES")).unwrap();
    let arch_path = dir.path().join("architecture.hy");
    let fakes = ":foundation foundation\n  :business-fakes {:simulation [\"app/sim/**\"] :tests [\"tests/**\"] :production [\"app/**\"] \
                 :business-modules [\"app.queue\"] :counterexamples \"tables/COUNTEREXAMPLES\"}";
    let text = std::fs::read_to_string(&arch_path).unwrap().replace(":foundation foundation", fakes)
        + "(defservice queue \"Queue\" {:layers [core] :entry-modules [\"app.queue.main\"] :invariants [\"app.queue.judge:fenced\"] :clauses [\"Q1\"]})\n";
    std::fs::write(&arch_path, text).unwrap();
    dir
}

/// Failure case 1: if a counterexample row claims clause Q1 and a deftest reaching that clause reaches the :entry-modules module (app/queue/main.hy), DOEFF164 and 167 are green.
#[test]
fn an_entry_module_service_with_a_counterexample_is_green() {
    let dir = entry_module_counterexample_repo(true);
    let (_, report) = editor(dir.path());
    assert_eq!(report["errors"], serde_json::json!([]), "{}", report["errors"]);
    assert!(keys(&report, "DOEFF164").is_empty(), "{}", report);
    assert!(keys(&report, "DOEFF167").is_empty(), "{}", report);
}

/// Failure case 2: removing the counterexample row turns the :entry-modules service red for DOEFF164 (no counterexample) and DOEFF167 (clause Q1 has no counterexample).
#[test]
fn an_entry_module_service_without_its_counterexample_is_red() {
    let dir = entry_module_counterexample_repo(false);
    let (_, report) = editor(dir.path());
    assert_eq!(keys(&report, "DOEFF164"), vec!["architecture.hy::DOEFF164::queue"], "{}", report);
    assert_eq!(keys(&report, "DOEFF167"), vec!["architecture.hy::DOEFF167::queue::Q1"], "{}", report);
}

/// One table-driven counterexample deftest per service (ADR R2 as revised on 2026-11-15): the broken handlers of every clause are rows of one `val`
/// table, and a single deftest walks the table either through `:params` or a `for` loop. `form` = the deftest's shape, `rows` = the table rows
/// (each is a broken handler that claims one clause). DOEFF164 and 167 follow the edges from the one deftest through the table to each broken handler,
/// so neither asks for a separate deftest per clause.
fn table_driven_counterexample_repo(form: &str, rows: &[&str]) -> tempfile::TempDir {
    let table = format!("(val BREAKS [{}])\n", rows.join(" "));
    let deftest = match form {
        "params" => "(deftest test-billing-breaks [broken] {:params {\"broken\" BREAKS}} (with-handlers [broken] (run)))\n",
        "for" => "(deftest test-billing-breaks [] (for [broken BREAKS] (with-handlers [broken] (run))))\n",
        other => panic!("unknown form {}", other),
    };
    let test_file = format!(
        "(import app.billing.intent.effects [Charge Refund])\n(import app.billing.entry.main [run])\n\
         (defhandler broken-charge (Charge [] (resume 0)))\n(defhandler broken-refund (Refund [] (resume 0)))\n{}{}",
        table, deftest
    );
    let files = [
        ("app/foundation/host.hy", tags("shared", "foundation") + "(defk with-host [body] body)\n"),
        ("app/billing/intent/effects.hy", "(import doeff [EffectBase])\n(defclass Charge [EffectBase])\n(defclass Refund [EffectBase])\n".to_string()),
        ("app/billing/entry/main.hy", tags("billing", "entry") + "(import app.billing.intent.effects [Charge Refund])\n(defk run [] (Charge) (Refund))\n"),
        ("app/billing/tests/test_breaks.hy", test_file),
        (
            "tables/COUNTEREXAMPLES/charge.txt",
            "app/billing/tests/test_breaks.hy::broken-charge::app.billing.intent.effects.Charge\nA charge that returns 0\nbreaks: billing::B1\n".to_string(),
        ),
        (
            "tables/COUNTEREXAMPLES/refund.txt",
            "app/billing/tests/test_breaks.hy::broken-refund::app.billing.intent.effects.Refund\nA refund that returns 0\nbreaks: billing::B2\n".to_string(),
        ),
    ];
    let dir = world_repo_with(&files, "", "[\"DOEFF143\", \"DOEFF164\", \"DOEFF167\"]");
    let arch_path = dir.path().join("architecture.hy");
    let fakes = ":foundation foundation\n  :verification-environment \"sim\"\n  :business-fakes {:simulation [\"app/sim/**\"] :assembly [\"app/*/entry/**\"] \
                 :tests [\"**/tests/**\"] :production [\"app/**\"] :business-modules [\"app.billing\"] :counterexamples \"tables/COUNTEREXAMPLES\"}";
    let text = std::fs::read_to_string(&arch_path).unwrap().replace(":foundation foundation", fakes).replace(
        "(defservice billing \"Billing\" {:layers [core entry]})",
        "(defservice billing \"Billing\" {:layers [core entry] :clauses [\"B1\" \"B2\"]})",
    );
    assert!(text.contains(":clauses [\"B1\" \"B2\"]"), "billing's declaration cannot be replaced:\n{}", text);
    std::fs::write(&arch_path, text).unwrap();
    dir
}

/// The one table-driven deftest covers every clause: green for DOEFF164 and 167 in both shapes (`:params` and `for`), with no deftest per clause.
#[test]
fn one_table_driven_counterexample_deftest_per_service_is_green() {
    for form in ["params", "for"] {
        let dir = table_driven_counterexample_repo(form, &["broken-charge", "broken-refund"]);
        let (_, report) = editor(dir.path());
        assert_eq!(report["errors"], serde_json::json!([]), "{}: {}", form, report["errors"]);
        assert!(keys(&report, "DOEFF164").is_empty(), "{}: {}", form, report);
        assert!(keys(&report, "DOEFF167").is_empty(), "{}: {}", form, report);
    }
}

/// Counterexample: dropping a row from the table leaves its clause without a reaching deftest — DOEFF167 is red for that clause only,
/// while DOEFF164 stays green (the service still has one counterexample).
#[test]
fn a_clause_whose_row_is_dropped_from_the_table_is_red() {
    for form in ["params", "for"] {
        let dir = table_driven_counterexample_repo(form, &["broken-charge"]);
        let (_, report) = editor(dir.path());
        assert!(keys(&report, "DOEFF164").is_empty(), "{}: {}", form, report);
        assert_eq!(keys(&report, "DOEFF167"), vec!["architecture.hy::DOEFF167::billing::B2"], "{}: {}", form, report);
    }
}
