# Changelog

## Unreleased

### Added

- **doeff-time:** `Doorbell`, `threading.Condition` for doeff tasks: whoever changes a state calls `ring()` from any
  thread, and `doorbell.wait_for(ready, seconds)` answers whether `ready()` became true in time without polling.
- **doeff-core-effects, doeff-vm:** a limit on how deep programs may nest. `with run_limits():` takes `recursion_depth`
  (default 100,000): a program that keeps calling itself now ends the run with `RecursionDepthExceeded` — the depth,
  the limit and the innermost call in the message — instead of growing until the process is out of memory. Outside
  such a block (production) nothing is limited.
- **doeff-core-effects, doeff-vm:** `run_limits` also takes `live_fibers` (default 200,000), a limit on how many
  fibers a run may hold at a time. It ends, with `LiveFibersExceeded`, the runaways that never nest deep on one fiber:
  a program that calls itself under a handler of its own, and tasks that are started and never end.
- **doeff-hy-pytest:** both run limits hold around every test, Hy or Python, in every repo and without a setting.
  A doeff too old to carry them is named at the end of the run.
- **doeff-hy-pytest:** the end of a run counts the tests that ran without a step cap, by reason (not a Hy test, judged by
  a marker's seconds, a doeff too old to carry it). A run in which every test had one says nothing.
- **doeff-core-effects:** `program_qualname(program)` answers the name of what a program runs (the function of a `@do`
  call, else the program's type) — the rule the never-retrieved warning names a task by. Pass it as
  `Spawn(..., site=...)` where many kinds of work are spawned from one line.
- **doeff-events:** the tasks of `notice_events_handler` have spawn sites of their own in the step tally:
  `<body or task name>  notice:<source>` instead of one shared `spawn_held  _claimed_tasks.py:<line>`.
- **doeff-core-effects:** `SqlIndex` takes `where`, the condition of a partial index (default `None`: every row).
  sqlite and PostgreSQL create the partial index; ClickHouse refuses it with `SqlFailed` (`0A000`).
- **doeff-core-effects:** `ReadTexts(paths)` reads the text of many files in one effect. The answer is a tuple of the
  same length and order as `paths`; each item is what `ReadText` answers for that path (`str`, or `FileFailed` — a
  refused file does not stop the others). `offloaded_file_handler` makes one thread call for all the paths.
- **doeff-core-effects:** `run_apart_scheduled()` makes a handler that runs a program on another thread under a
  scheduler of its own. `run_apart` sends every effect back, so the tasks a program spawns run in the firing run; here
  the program's tasks and everything its own handlers answer stay on the other thread, and only an effect that gets
  past them is answered at the site where the handler is applied — each by a task of its own, so a long answer holds up
  only the task that asked. Cancelling the firing task cancels the program and keeps answering until it has unwound.
  The effect `RunOutside(program)` runs a program at that site on purpose (to wait for or complete a promise of the
  firing run). `holds_virtual_clock=True` keeps a virtual clock still while the program can take a step.
- **doeff-hy, doeff-hy-pytest:** test tiers. `deftest` takes `:tier` (`"small"`, `"medium"` or `"large"`) and marks the
  test `tier_<tier>`; any other value is refused at expansion. The plugin gives every test a tier: its own tier mark,
  else the tier its marks map to in the ini setting `doeff_tier_by_marker` (e.g. `real_world=medium`), else
  `doeff_tier_default` (`small`), so a repo whose tests already carry marks gets every tier without rewriting a test.
  `pytest --doeff-tier small` runs only the small tests. A small test whose call phase starts a child process, uses a
  network socket or runs over `doeff_tier_small_seconds` (60) is listed at the end of the run; the list is report only.
- **doeff-core-effects:** `shielded(program)` runs `program` without being cancelled — the cleanup of a cancelled
  task that has to wait (see the cancellation entry under Changed). With no scheduler in scope nothing can cancel the
  program, so it just runs. It is a program helper exported from the import root (ADR-DOE-API-001 R18).
- **doeff-core-effects:** the two effects `shielded` performs are public as `ShieldEnter` and `ShieldExit` (they were
  `_ShieldEnter` and `_ShieldExit`). The packages' own cleanup performs them without the program writing them, so a
  handler that admits only the effects it names can now name them. The old private names are gone.
- **doeff-core-effects:** `cache` (the decorator that memoizes a `@do` function through `MemoExists`, `MemoGet` and
  `MemoPut`) and `content_address` (the default key function of `make_memo_rewriter` and `memo_rewriters`) are
  exported from the import root: `from doeff_core_effects import cache, content_address`. Release 0.8.0 read them
  from `doeff_core_effects.cache` and `doeff_core_effects.memo_handlers`, which are no longer modules.
- **doeff-run:** a new package for running an image with a given command, environment variables, volumes and resource
  limits. Five effects (`RunStart`, `RunStop`, `RunRemove`, `RunStatus`, `RunReadEvents`) answer with values, not
  exceptions: a handle, a state (`RunPending`, `RunLive`, `RunStopped`, `RunGone`) and a numbered list of state events.
  The package has the value types (they refuse a malformed setting when built), a fake handler that answers in memory
  on the virtual clock, and a contract test every handler must pass.
- **doeff-run:** a docker handler (`docker_run_handler` with its `DockerRunHost`) that runs each run as one container
  through the docker CLI and reads states and events from `docker container inspect`; a read waits on `docker events`
  instead of polling. The contract test runs under it when `DOEFF_RUN_DOCKER=1` is set on a machine with docker.
- **doeff-run:** a process handler (`process_run_handler` with its `ProcessRunHost`) for local development without
  docker: each run is one child process in its own process group, an image is a directory of executables put first on
  the child's `PATH` (the host's `images` table maps an image name to it), and a read waits for the child to exit instead
  of polling. A process has no file system of its own and no way to cap a child, so volumes and resource limits are
  refused as `UNSUPPORTED` rather than ignored. The contract test runs under it with no switch; the memory-limit scenario
  splits in two: handlers that keep a limit end the run as `OUT_OF_MEMORY`, handlers that cannot keep it refuse it.
- **doeff-run:** two volume effects. `VolumeEnsure(name)` creates a named volume if it is absent and leaves it as it is
  if present, answering `VolumeCreated`, `VolumeExisted` or `VolumeRefused` (with a reason); only one of several
  concurrent creators of the same name is told `VolumeCreated`. `VolumeStatus(name)` asks whether a volume exists
  (`VolumePresent`, `VolumeAbsent`) and never creates one. A name that is not a docker named-volume name is refused as
  `UNSUPPORTED` before the backend is called, and a handler without volumes (the process handler) refuses both effects
  as `UNSUPPORTED`. There is no effect that deletes a volume. The fake handler now keeps the set of volumes, so a
  `RunStart` that points at a volume that was never made stops as `NEVER_BEGAN`, as it does under docker.
- doeff-vm builds musllinux wheels (x86_64 and aarch64, CPython 3.11–3.15 and 3.14t/3.15t), so the next release
  installs on Alpine Linux without a Rust toolchain. A daily workflow builds the musllinux and the manylinux aarch64
  wheels and runs `python -m doeff demo` from each in a fresh venv of an Alpine or arm64 container.
- **doeff-events:** the gap notice is made and told apart through the types: `Announce.gap(channel, source)` sends
  it, and `Announce.is_gap` / `Announcement.is_gap` tell it from a routed notice (in Hy, `(Announce.gap channel
  source)` and `(Announcement :is-gap True)` in a `match`).
- **doeff-time:** `epoch_ms_of` stays exported from the import root: ADR-DOE-API-001 R35 allows, name by name, a
  conversion function — one that turns an effect's answer into another scale and makes no effect, handler or program
  and reads no clock, environment, file or process — and the public API inventory checks that shape. Before, the
  known-violations table listed it to move inward. Callers need no change.
- The effect value types the subpackages export (108 names) are counted as allowed: ADR-DOE-API-001 R2 lets an effect
  show the types of the values it carries, and the public API inventory now lists, per package, the classes and type
  aliases written in the field annotations of the effect classes it shows (type arguments included, followed through
  the fields of the value types the package defines) and checks each allowed name against that list. A field typed
  `object` or a bare `tuple` names no type, so 158 names whose effect fields say nothing about them are listed as
  outliers to type or move inward. Callers need no change.
- The exception types the subpackages export (129 names in 16 packages) are counted as allowed: ADR-DOE-API-001 R2
  lets an effect or a handler show the exception classes it raises, and the public API inventory now checks that each
  allowed one is a `BaseException` subclass its own package defines (an exception re-exported from another package or
  the standard library, or a class that is not an exception, is refused). Before, the known-violations table listed
  them as a boundary. Callers need no change.
- **doeff-conductor:** the workflow builders (`agent`, `gate`, `loop`, `parallel`, `prompt`, `ref` and the rest — 28
  names) and the types they return (`AgentSpec`, `WorkflowSpec` and the rest — 19 names) stay exported from the import
  root: ADR-DOE-API-001 R37 allows a builder — a function that builds a value of a program's shape, returns a class its
  own package shows, and emits no effect and reads no clock, environment, file or process — and the class it returns.
  The public API inventory now reads such a function as a builder and checks both. Before, the known-violations table
  listed them as a boundary. Workflows keep their current form.
- The handler setting types the subpackages export (65 names in 18 packages) are counted as allowed: ADR-DOE-API-001
  R2 lets a handler show the types it is built with, and the public API inventory now lists, per package, the classes
  and type aliases written in the parameter annotations of the handlers, handler classes and factories it shows (type
  arguments included, followed through the fields of the setting types the package defines) and allows a name only
  when it is on that list and its own package defines it. A parameter written without a type (a Hy `defn` parameter,
  `backend=None`) names no type, so 45 names no public handler's parameters name are listed as outliers to type or
  move inward. Callers need no change.

### Changed

- **doeff-core-effects:** `HttpResponse.text` is decoded the first time it is read, so an HTTP answer with a binary body
  no longer also holds the body as a `str`. The constructor takes `text=None` (decode `content` when read) and `encoding`
  (default `"utf-8"`); passing a `str` works as before.
- **doeff-linter, doeff-design-gate:** the module cohesion (`k_mod*`, the finding `module-islands`) counts a type together
  with its parts: the types and values without a function that only the type's field declarations read. Gathering the
  fields of a wide record into record types of the same file no longer makes a Bag Hub of the record or raises `k_mod*`.
  The parts are named in the island of their type, and in `island_shift.unplaced` when that type is a Bag Hub.
- **doeff-design-gate:** `cohesion --include-meso` no longer reports `meso-depth-degraded` for a change that only deletes
  code from a shallow module: the module exposes no more definitions than at the base, and no changed non-test `.rs` file
  outside it and the modules under it has more code lines. A move of the lines to another file is still reported.
- **doeff-linter, doeff-design-gate:** `DOEFF215` (a type is at most 5 fields wide) no longer refuses a change that only
  moves fields of an existing wide record into new part types of the same file. It passes when the record ends with fewer
  fields, every field it gained is exactly one new part type of at least two fields, and the parts together hold exactly
  the fields the record lost, with the same names and types. A wide type can now be narrowed one part at a time. A new
  part is still limited to 5 fields, and the review that `width-or-cohesion` asks for is unchanged.
- **doeff-core-effects:** the `timeout` of `RunProcess` counts from the moment the handler receives the call. It used to
  start only after the child had started, so a call whose child could not be started never answered. The wait for the
  child now gets what the start left of the limit, and `offloaded_subprocess_handler` gives the timeout answer at the
  limit even when the child has not started; a child that starts after that is stopped and reaped. The deadline is
  watched by one Rust thread of doeff-vm, so it does not need a Python thread to start.
- **doeff-core-effects:** on PostgreSQL, `SqlEnsureTables` no longer sends `CREATE INDEX IF NOT EXISTS` for an index
  the table already has. PostgreSQL takes the lock that stops the writes of the table before it looks for the index, so
  every preparation of an existing table waited for, and held back, its writers. `SqlSchemaApplied.statements` lists
  only the statements that were sent.
- **doeff-events:** the sends of one `notice_events_handler` go to the broker beside each other, at most `sends_at_once`
  at a time (a new argument, 16 to 32, default 16). Before, every send of a body went through one exit, one at a time.
  Notices published by different tasks are no longer promised to arrive in the order they were published; what one
  task publishes in turn still is. A gap holds up only its own channel, and still arrives before any send of that
  channel that had not begun when the gap was marked (ADR-DOE-EVENTS-002 R5, R7).
- **Breaking (doeff-hy):** `<-` and `!` also refuse, at expansion time, a literal value (or a plain-value name in a
  `defk`) as the last form of a `do` or `let` in the value position of the bound expression — e.g.
  `(<- x (if c (f) (do (<- y (g)) (if (is y None) None (h y)))))`. The last form of a multi-line `do` is the value
  the bind yields, so a bare `None` there failed at runtime with `TypeError (yield got None)` (a failure example: the
  branch that handled a refused `git merge --ff-only` crashed and a finished operation was recorded as failed). Wrap
  the value with `(Pure …)`.
- **Breaking (doeff-core-effects, behaviour change):** a cancelled task stays cancelled. Before, one `Cancel` threw
  `TaskCancelledError` into the task once; a task that caught it (an `except`, or a `Try` that turned it into `Err`)
  went on running — borrowing credentials, calling services — while its waiters were already told it was cancelled
  and its result was thrown away. Now every `Wait`, `Gather`, `Race` and `AcquireSemaphore` the task reaches after
  the cancellation raises `TaskCancelledError` again, also when performed by a handler answering another effect in
  the task (an `Await`, an HTTP or SQL call, a `Delay`), and the external promise it was about to wait on is stopped
  (its `on_cancel` callbacks run). Code before the next wait still runs; non-waiting effects (`Spawn`, `Cancel`,
  `ReleaseSemaphore`, `CompletePromise`, state, logging) still work. `Try` is unchanged: it turns every exception of
  its program into a `Result`, the cancellation included, and a `Try(Wait(t))` of a cancelled task `t` in a task
  that is not itself cancelled answers `Err(TaskCancelledError)` and keeps working. Both scheduler implementations
  behave the same. What callers do: cleanup that has to wait — giving a lease or connection back, closing a client,
  waiting for a stopped child to unwind — goes inside the new `shielded(program)`; cleanup outside it stops at its
  first wait. A `Cancel` that arrives inside `shielded` lands at the first wait after the region. Keep shielded
  regions bounded: a shielded wait that never ends keeps the cancelled task alive. The packages' own cleanup is
  shielded: the Postgres transaction's lease return and `ROLLBACK`, the scoped HTTP client close, the websocket
  close-all, doeff-cluster's lease-claim withdrawal, remote task `DELETE` and last record send, and the stop-and-wait
  helpers of doeff-records, doeff-events, doeff-cluster and doeff-traverse.
- **Breaking:** the task priorities are the `IntEnum` `TaskPriority` (`IDLE` = 0, `NORMAL` = 10, `HIGH` = 20),
  exported from `doeff` and `doeff_core_effects`; the constants `PRIORITY_IDLE`, `PRIORITY_NORMAL` and
  `PRIORITY_HIGH` are gone. Write `Spawn(p, priority=TaskPriority.HIGH)` and `Wait(t, priority=TaskPriority.IDLE)`
  (in Hy, `TaskPriority.IDLE`). The fields are annotated `TaskPriority | int` (`Spawn`, `Wait`) and
  `TaskPriority | None` (`Race`), so a priority between the named ones is still an `int`, and the values are the same.
- **Breaking (doeff-core-effects):** `Resumption`, the vocabulary an effect class declares in
  `__doeff_resumption__`, is no longer exported from the import root or `doeff_core_effects.effects`; it lives in
  `doeff_core_effects._effects` beside `resumption_of` (ADR-DOE-CORE-EFFECTS-003 R15). It is neither a value an
  effect carries nor an answer (ADR-DOE-API-001 R1).
- **Breaking (doeff-system-one):** the import root no longer exports `choice`, `noul` and `score` (ADR-DOE-API-001 R1
  — they build a `Question`, which is neither an effect nor its answer). Build the question with the type itself:
  `Question(kind="noul", instructions=…)`, `Question(kind="choice", instructions=…, options=(("id", "description"),
  …))` and `Question(kind="score", instructions=…, levels=(…))`. The callers in agent-commons and agora-controllers
  were rewritten first.
- **Breaking (doeff-core-effects):** the import root no longer exports `SqlText`, `SqlPlaceholder`, `DriverValue`,
  `WsCloseFrame`, `VmWork` and `TraceSink` (ADR-DOE-API-001 R1 — parts the package's own handlers use, not an effect's
  value or answer). No caller outside the package imports them; `set_scheduler_trace` still takes any
  `Callable[[dict[str, object]], None]`.
- Effects of the smaller packages declare the types their values and answers carry (ADR-DOE-API-001 R2):
  `AgenticGetMessages` answers `list[AgenticMessage]`, `BorrowJudgeCredential` answers `JudgeCredential |
  NoJudgeCredential`, `ArmedTimers` answers `tuple[ArmedTimer, ...]`, `GeminiCalculateCost` answers
  `GeminiCostEstimate`, the `messages` of the doeff-llm effects are `list[Message]`, and `Notify.urgency` is an
  `Urgency` (now a `StrEnum` — each level still equals its lower-case string; `Urgency.ALL` is gone, use
  `list(Urgency)`).
- **Breaking:** names that no effect carries are no longer exported by their import roots (ADR-DOE-API-001 R1):
  doeff-agentic `WatchEventType`, `WatchUpdate`; doeff-gemini `APICallMetadata` and the `*ContentPart` types
  (`structured_llm__gemini` still takes the same dicts); doeff-notify `Channel`; doeff-openai `APICallMetadata`,
  `CompletionRequest`, `EmbeddingRequest`, `OpenAIModel`; doeff-openrouter `APICallMetadata`; doeff-seedream
  `CostEstimate`; doeff-validation `CheckArgument`, `CheckError`, `CheckFailure`, `EvaluatedArgument` (the
  failures a `ValidationException` holds — the Hy `check` expansion reads them from `doeff_validation._failures`).
- More effects of the smaller packages declare their answer types (ADR-DOE-API-001 R2), so a type checker reads the
  value a `yield` gives: the doeff-agentic workflow, session, environment, message and status effects (for example
  `AgenticCreateSession` answers `AgenticSessionHandle`, `AgenticNextEvent` answers `AgenticEvent |
  AgenticEndOfEvents`), doeff-time `RaceWithin` and `WaitTicks` (`RaceOutcome[T]`, `TicksOutcome[T]`), doeff-git
  `CreatePR` (`PRHandle`), doeff-notify `Notify` (`NotificationResult`), doeff-openai `CalculateCost` (`CostInfo`),
  doeff-image `ImageGenerate` and `ImageEdit` (`ImageResult`), doeff-seedream `SeedreamGenerate`
  (`SeedreamImageEditResult`), doeff-docker `ShellRun` (`ShellRunResult`) and doeff-system-one `Judge` (`Verdict`).
  doeff-claude-code `ClaudeAnswerPermission.answer` is typed `PermissionAnswer`.
- **Breaking:** more names that no effect answers or carries are no longer exported by their import roots
  (ADR-DOE-API-001 R1): doeff-git `BranchRef`; doeff-llm `CostInfo`, `TokenUsage`; doeff-openai `StreamChunk`;
  doeff-openrouter `CostInfo`, `TokenUsage`; doeff-gemini `TokenUsage`, `GeminiImageEditResult` (what
  `edit_image__gemini` returns); doeff-claude-judge `MalformedAnswer`; doeff-seedream `ImageResult` (import it from
  doeff-image). No other repository imports them from the roots; they stay in each package's `_types` (`_wire` for
  `MalformedAnswer`). doeff-claude-code `AutocompactWindow`, an alias of `AutocompactAuto | AutocompactTokens` that
  nothing used, is removed.
- **Breaking (doeff-events):** the import root no longer exports `GAP_NOTICE`, the wire name of the gap notice
  (ADR-DOE-API-001 R1 — a constant is not an effect or a handler). Write `Announce.gap(channel, source)` where you
  passed it to `Announce`, and `notice.is_gap` (or `effect.is_gap` on an `Announce`) where you compared a name with
  it.
- **doeff-indexer 0.2.0:** the Python API reads the index with the effect `FindSymbols`, answered by the handler
  `rust_indexer` (the Rust indexer): write `run(rust_indexer(FindSymbols(module, ("interpreter", "default"),
  "function")))` — or yield `FindSymbols` in a program — where you wrote
  `Indexer.for_module(module).find_symbols(tags=[...], symbol_type=...)`. `Indexer` is gone from the package (the
  extension is the internal `doeff_indexer._native`), and the answer's rows are `SymbolInfo` values a test handler can
  build. doeff-indexer now depends on doeff and needs Python 3.11. The `doeff-indexer` command is unchanged. `doeff
  run`'s discovery of the default interpreter and envs is a program yielding `FindSymbols` (`doeff.cli.discovery`).
- **doeff-core-effects:** `await_handler` is a handler, not a handler factory: it has no settings, so write
  `await_handler(prog)` and `[await_handler, lazy_ask(strict=True), try_handler, state(), writer]` (in Hy,
  `await-handler`) where you wrote `await_handler()(prog)` and `[await_handler(), …]`. The former call
  `await_handler()` still answers the same handler for one release, with a `DeprecationWarning` (pyright's
  `reportDeprecated` marks it too — `doeff.program.FormerFactoryHandler`). The rule behind it (ADR-DOE-API-002): a
  handler with neither settings nor per-call state is a value; a factory without parameters is kept only when each call
  builds a handler over its own new state (`in_memory_cache_handler()`). `tools/handler_factory_census.py` lists the
  factories without parameters, and a test compares the list with `tests/data/zero_parameter_handler_factories.json`.
  `examples/testing_without_mocks` and `publications/zenn-use-cases-v0` (now in the separate doeff-publications repo) keep `await_handler()`, since they run daily
  against the doeff on PyPI.
- **doeff-traverse:** `sequential` is a handler, not a handler factory, for the same reason (ADR-DOE-API-002): write
  `sequential(prog)` and `[fail_handler, sequential]` (in Hy, `(sequential prog)` and `[fail-handler sequential]`)
  where you wrote `sequential()(prog)` and `(sequential)`. The former call `sequential()` still answers the same
  handler for one release, with a `DeprecationWarning`. The rewrite script that edited the former calls of a repository was
  deleted after the move (it stays in git history).
- **doeff-git, doeff-openai, doeff-openrouter, doeff-conductor:** `production_handlers` (of the first three) and
  doeff-conductor's `agent_handler` and `git_handler` are handlers, not handler factories (ADR-DOE-API-002): write
  `production_handlers(prog)` and `[production_handlers, …, agent_handler, git_handler]` where you wrote
  `production_handlers()(prog)` and `[production_handlers(), …, agent_handler(), git_handler()]`. The former calls
  still answer the same handler for one release, with a `DeprecationWarning`. doeff-git's `production_handlers` is
  still `github_handler` outside `git_local_handler`, as one handler (`doeff.program._former_factory_stack`).
  `publications/zenn-use-cases-v0` (now in the separate doeff-publications repo) keeps the calls, since it runs against the packages on PyPI.
- **doeff-core-effects:** `maybe` and `result` are handlers, not handler factories, for the same reason
  (ADR-DOE-API-002 — they have neither settings nor per-call state): write `maybe(prog)`, `result(prog)` and
  `result(maybe(prog))` (in Hy, `(maybe body)` and `(result body)`) where you wrote `maybe()(prog)` and
  `((maybe) body)`. The former calls `maybe()` and `result()` still answer the same handler for one release, with a
  `DeprecationWarning`. `on_raise` and `absent_as` take settings and stay handler factories.
- **doeff-core-effects:** `scheduled` is a handler applied straight to the program, `scheduled(prog)` (and
  `scheduled(prog, implementation="python")`), for the same reason (ADR-DOE-API-001 R6, ADR-DOE-API-002): it carries
  the handler marker, so it also stands in `with_handlers` and `stacked_handlers`. It is not a handler factory —
  `scheduled()` without a program is a `TypeError`.
- `examples/testing_without_mocks` and `publications/zenn-use-cases-v0` (now in the separate doeff-publications repo) write each handler as `@handler` alone on its
  `def`, now that 0.8.0 is on PyPI, and the semgrep rule that refuses `@handler @do` covers them too.
- **Breaking (doeff-hy):** the import root `doeff_hy_bytecode_guard` exports only `install` (what the
  `doeff_hy_bytecode_guard.pth` startup line calls) and the types `MacroRecord` and `HyMacroUseWarning`
  (ADR-DOE-API-001 R1, R14). The 15 other names — `bytecode_is_current`, `source_to_code_as_import`,
  `record_is_current_here`, `macro_recording`, `loaded_record`, `record_fingerprint`, `record_to_json`,
  `record_from_json`, `value_reference`, `gensym_renaming`, `file_sha256`, `installed`, `SharedScope`,
  `TYPE_CHECK_EXPANSION` and `TYPE_CHECKING` — are internal to doeff: its packages read them from
  `doeff_hy_bytecode_guard._loader_hooks`, `._import_scope` and `._expansion`. No other repository read them.
- **Breaking (doeff-openai, doeff-gemini, doeff-openrouter, doeff-conductor, doeff-events, doeff-seedream,
  doeff-google-secret-manager, doeff-system-one):** the import roots no longer export 50 program helpers that no
  other repository reads, since a subpackage's public API is its effects and handlers (ADR-DOE-API-001). doeff-openai
  drops `chat_completion`, `chat_completion_async`, `simple_chat`, `process_stream_chunks`, `create_embedding`,
  `create_embedding_async`, `get_single_embedding`, `batch_embeddings`, `cosine_similarity`, `semantic_search`,
  `process_stream`, `stream_to_chunks`, `stream_with_accumulator`, `stream_with_metadata`, `buffered_stream`,
  `gpt4o_structured`, `gpt5_structured`, `gpt5_nano_structured`, `get_openai_client`, `track_api_call`,
  `get_api_calls`, `get_model_cost`, `get_total_cost` and `reset_cost_tracking`; doeff-gemini drops
  `build_contents`, `build_generation_config`, `process_structured_response`, `process_unstructured_response`,
  `process_image_edit_response`, `image_edit__gemini` (the alias of `edit_image__gemini`, which stays),
  `gemini_cost_calculator__default`, `get_gemini_client` and `track_api_call`; doeff-openrouter drops
  `chat_completion`, `get_openrouter_client`, `get_model_cost`, `get_total_cost` and `reset_cost_tracking`;
  doeff-conductor drops the templates `basic_pr`, `enforced_pr`, `multi_agent` and `reviewed_pr` (run one by name
  with `RunWorkflow`, or read its function with the effect `GetTemplate`); doeff-events drops `hold_broker` and `release_broker`; doeff-seedream drops
  `edit_image__seedream4`, `get_seedream_client` and `track_api_call`; doeff-google-secret-manager drops
  `access_secret` and `get_secret_manager_client`; doeff-system-one drops `judge` (yield the effect `Judge`). The
  helpers the other repositories read stay: `structured_llm__openai`, `structured_llm__gemini`, `edit_image__gemini`,
  doeff-openrouter's `structured_llm`, `cut_broker`, `restore_broker` and `judge_many`.
- **Breaking (doeff-conductor):** the import root no longer exports 20 names that are neither effects nor handlers
  (ADR-DOE-API-001 R1), and no other repository reads them. The template functions became effects answered by
  `conductor_state_handler`: yield `ListTemplates()` where you called `get_available_templates()`,
  `GetTemplate(name=…)` (new — it answers the template's function, and raises `KeyError` for an unknown name) where you
  called `get_template(name)`, and `GetTemplateSource(name=…)` where you called `get_template_source(name)`.
  `is_template`, the review routing constants and functions (`BLOCKER_FINDING`, `CALIBRATION_SAMPLE_BUDGET_KEY`,
  `DEFAULT_REVIEW_ROUTE_TABLE`, `REVIEW_VERDICT_RESULT_SCHEMA`, `TIER1_REVIEW_BUDGET_KEY`,
  `TIER2_ESCALATION_BUDGET_KEY`, `route_review_item`, `run_review_routing_demo`), the replay keying helpers
  (`ResolvedIdentity`, `agent_cache_key`, `longest_valid_prefix`, `node_identity_fingerprint`,
  `resolved_identity_fingerprint`, `workflow_effect_cache_key`) and `make_scheduled_handler_with_store` /
  `make_blocking_scheduled_handler_with_store` stay in the internal modules `doeff_conductor._templates`,
  `doeff_conductor._effects`, `doeff_conductor._replay_keying` and `doeff_conductor._handlers`.
- **doeff-conductor:** each effect declares its answer type: `ConductorEffectBase` is generic in its answer, and
  `Exec` answers `ExecResult`, `CreatePR` answers `PRHandle`, `MergeWorkspaces` answers `MergeWorkspacesResult`, the
  issue effects answer `Issue` (`ListIssues` a list of them), `ListWorkflows`, `GetWorkflow`, `RunWorkflow`,
  `ResumeWorkflow` and `AnswerGate` answer `WorkflowHandle` (35 effects in all), so a type checker reads the value a
  `yield` gives and the public API inventory counts those answer types as allowed (ADR-DOE-API-001 R2). `Push` and
  `MergePR` declare `None`, the value their handlers always gave (their docstrings said `bool`). The DSL node
  descriptions `AgentCall`, `GateCall`, `WorkspaceCall` and `MergeCall` are never performed and declare none.
- **Breaking (doeff-conductor):** the import root no longer exports `AgentRef` and nine review routing types
  (`RemainingReviewBudget`, `ReviewItem`, `ReviewRoutingResult`, `ReviewVerdict`, `ReviewerAgentLost`,
  `BudgetCounterEntry`, `CalibrationEscapeRecord`, `ReviewBudgetStatus`, `Tier1ReviewResult`): no effect carries or
  answers them, and `route_review_item`, the function they belong to, was already internal (ADR-DOE-API-001 R1). No
  other repository reads them; they stay in `doeff_conductor._types` and `doeff_conductor._effects`.
- **Breaking (doeff-agentic, doeff-flow, doeff-events, doeff-notify):** the import roots no longer export 15 names
  that are neither effects nor handlers and that no other repository reads (ADR-DOE-API-001 R1). doeff-agentic drops
  `AgenticAPI`, `EventLogReader`, `EventLogWriter`, `WorkflowIndex`, `StateManager`, `generate_workflow_id`,
  `get_default_state_dir` and `with_visual_logging` — read and drive the recorded workflows with the effects
  `AgenticListWorkflows`, `AgenticFindWorkflow`, `AgenticSendToAgent`, `AgenticStopWorkflow` and the others that
  `recorded_workflows_handler()` answers. doeff-flow drops `run_workflow`, `run_result`, `trace_observer`,
  `get_default_trace_dir` and `validate_workflow_id` — a program records its trace by yielding `TracePush`,
  `TraceAnnotate` and `TraceSnapshot` under `production_handlers(workflow_id, trace_dir)`; the runner the examples use
  is `doeff_flow._run.run_workflow`, inside the package. doeff-events drops `SubscriberQueue` (the queue
  `EventBus.subscribe` returns, a part of the handler). doeff-notify drops `collected_notifications` — read
  `capture.notifications` of the `NotificationCapture` that `build_testing_handler()` returns.
- **Breaking (doeff-openai):** the import root no longer exports the client class, the pricing table or the token
  counters (`OpenAIClient`, `ClientHolder`, `MODEL_PRICING`, `ModelPricing`, `calculate_cost`, `estimate_cost`,
  `estimate_max_cost`, `get_model_pricing`, `count_tokens`, `count_message_tokens`, `count_embedding_tokens`,
  `get_encoding`, `extract_token_usage`, `extract_request_id`, `is_gpt5_model`, `requires_max_completion_tokens`),
  since a subpackage's public API is its effects and handlers (ADR-DOE-API-001 R1). The handlers build the OpenAI
  client from the Reader keys `openai_api_key`, `openai_organization`, `openai_base_url`, `openai_timeout_seconds`
  and `openai_max_retries`: put the settings in the environment where you built an `OpenAIClient` and gave it as
  `openai_client`. Ask for the cost of a call with the effect `CalculateCost`, and answer the models the package's
  pricing table does not know with an outer handler. The old path `doeff_openai.client` still reads `OpenAIClient`
  until the moved-module layer is removed.
- **Breaking (doeff-openai, doeff-gemini, doeff-seedream, doeff-git, doeff-image):** the packages no longer export
  `__version__`, since a subpackage's public API is its effects and handlers. Read the installed version with
  `importlib.metadata.version("doeff-openai")` (and likewise for the other four).
- **Breaking (doeff-core-effects):** the writer log is read with the effect `ReadWriterLog`, which `writer` answers
  with a copy of the messages `Tell` has logged (`[]` before the first `Tell`); the program function `writer_log` is
  gone. Write `log = yield ReadWriterLog()` (`from doeff_core_effects import ReadWriterLog`) where you wrote
  `log = yield writer_log()`. Without `writer`, `ReadWriterLog` is an unhandled effect whose hint names
  `state()(writer(prog))`.
- **Breaking (doeff-core-effects):** `maybe`, `result`, `on_raise` and `absent_as` are handler factories, like
  `state`: call one to get the handler, then apply that to the program. Write `maybe()(prog)` where you wrote
  `maybe(prog)`, `result()(prog)` for `result(prog)`, `on_raise(case, …)(prog)` for `on_raise(prog, case, …)` and
  `absent_as(default)(prog)` for `absent_as(default, prog)`; in Hy, `((maybe) body)` and `((result) body)`. The
  handlers carry the handler marker, so they also go in `with_handlers` and `stacked_handlers`. The `on-raise` and
  `absent-as` macros of doeff-hy expand to the new form, so code written with them does not change. The old forms,
  which pass the program to the function, are gone: `maybe(prog)`, `result(prog)`, `on_raise(prog, case, …)` and
  `absent_as(default, prog)` raise `TypeError`. Hy bytecode compiled from an older expansion of `absent-as` is
  compiled again on import, since the doeff-hy bytecode guard sees that the macro changed.

### Fixed

- **doeff-hy, doeff-core-effects:** an editable install no longer writes into the source tree, so `uv sync` works on a
  checkout mounted read-only. The `.pyi` of the Hy modules (and the hand-written ones) are installed into the venv as
  `<package>-stubs` packages (PEP 561, partial). A `.pyi` left next to a `.hy` by an earlier build is overridden by the
  one in the stubs package. Tools that read a generated `.pyi` next to the source must read it from the venv instead;
  a wheel build is unchanged.
- **doeff-core-effects, doeff-vm:** `promise.future` read, or `ExternalPromise.on_cancel` called, on another thread no
  longer stops the run for good. The scheduler kept its lock while it waited for an external completion; when the
  thread it waited for did either, each waited for the other (`run_apart` around `await_handler` stopped at the first
  `Await`). The scheduler now lets go of the lock for the wait, and both may be called on any thread.
- **doeff-hy, doeff-vm:** on Python 3.13 and earlier, a `Table` row holding a dict of plain values stays in the cycle
  collector. It was taken out while the dict was still untracked by CPython, so a cycle made later through that dict was
  never collected.
- **doeff-core-effects, doeff-vm:** a promise that nobody completes, waits for or holds any more is deleted while the
  run goes on. Its row, its wake and the weakrefs of its handles stayed until the run ended, so a host that ran
  conversations for 17 hours held 8 million of them. Its `on_cancel` callbacks are dropped uncalled.
- **doeff-core-effects, doeff-vm:** the stall warning of a blocked scheduler no longer looks at such promises. An ended
  thread behind one raises no false warning; the deadline of one no longer hides a real stall, so a warning that was
  silent before may appear.
- **doeff-hy:** importing a standard-library module no longer fails with "partially initialized module" on a machine whose
  Python has no `.pyc` of it, when the bytecode store is in use. Looking a module up in the store loaded `hashlib` and
  `tempfile` (which needs `random` and `bisect`), in the middle of their own import. A lookup now loads no other module.
- **doeff-events:** a Redis subscription no longer counts its own event loop's standstill as the server's silence.
  When the loop stood still past the end of the silence, the server's answer and the timer were due in the same turn of
  the loop and the timer won, so a healthy connection was dropped and every Pub/Sub notice until the next subscription
  was lost. What has already come is now taken before the connection is counted lost, for the subscription's `PING` and
  for `XREAD BLOCK` alike; a server that really answers nothing is still lost within `silence_seconds`.
- **doeff-cluster:** the sim cluster's fence lets `ShieldEnter` and `ShieldExit` through (`SIM_PASSABLE`). It sent
  them back as `UnhandledEffect`, so `shielded` read that as "no scheduler" and ran its program unshielded: under
  `sim_cluster`, the cleanup a cancelled task waits for inside `shielded` (a lease given back, a subscription closed,
  a stop source waited on) was cut by the cancellation, while in production it runs to the end.

## 0.8.0 — 2026-10-27

### Changed

- **Breaking (doeff-hy):** `<-` and `!` refuse, when they expand, an expression whose value can be a plain literal —
  `None`, `True`, `False`, a number, a string, a keyword, or a list / tuple / dict / set literal — written as the
  expression itself, as a branch of `if`, as a value of `cond` (nested too), or as a `when` / `unless` (its value is
  `None` when the test fails). Such a bind yields the literal whenever that branch is taken, and the VM stops the run
  with `TypeError: yield got None …`. The refusal is a `SyntaxError` that names the literal and the fix: wrap the
  value in `Pure` (`(<- x (if c (Pure None) (f)))`), or bind it without `<-` (`val`). A literal elsewhere, such as an
  argument of a call (`(<- x (f (if c None 1)))`), is not refused.
- **Breaking:** a handler is a `def (effect, k)` marked with `@handler`, which makes it a `@do` function, and nothing
  else (ADR-DOE-CORE-003). Write `@handler` alone on the `def`: `@handler @do` is deprecated — it still runs, and the
  repository's semgrep refuses it outside the tests. `handler(f)` makes a `def` a `@do` function, takes a `@do`
  function, or a `functools.partial` or bound method of one, as it is, and raises `TypeError` ("… is not a handler
  body") for a lambda, a `functools.partial` or bound method of a plain function, a callable instance or a builtin. A
  handler body yields what it hands to the VM and returns what that gives back: `return (yield Resume(k, v))`. A `def`
  without `yield` still answers the handled block with what it returns, but when it returns `Resume`, `Transfer`,
  `Pass` or another control expression without yielding it, the run raises `TypeError` ("… returned Resume(...)
  without yielding it") rather than end the block with the unrun expression as its value. 0.7.0 refused a generator
  `def` under `@handler` ("handler must return DoExpr … got: <class 'generator'>") and ran a returned `Resume` for
  you; under 0.7.0 write `@handler @do`. `with_handlers` and `stacked_handlers` no longer pass an unmarked callable
  through `handler()`: anything that is not a handler (made with `@handler` or `defhandler`) raises `TypeError` ("… is
  not a handler") where the stack is built. A handler that reinstalls the inner handlers it read with `GetHandlers(k)`
  uses `doeff.handler_utils.reinstaller(h)` instead of `handler(h)`. Four semgrep rules in `.semgrep.yaml` refuse the
  same shapes outside the tests: `@handler` over `@do`, a `return Resume(...)` (or another control expression) under
  `@handler` without `yield`, a lambda given to `handler` or `with_handlers`, and a function of the same file without
  `@handler` given to `with_handlers` or `stacked_handlers`. `examples/testing_without_mocks` and
  `publications/zenn-use-cases-v0` (now in the separate doeff-publications repo) keep `@handler @do`, since they run daily against the doeff on PyPI; they move to
  `@handler` alone with the next release. The README's cost table drops its plain-function row.
  `doeff_gemini.default_gemini_cost_handler` is now a handler, so `handlers=[default_gemini_cost_handler, ...]` keeps
  working; the raw dispatcher behind it is private, and `production_handlers(cost_handler=...)` still takes a raw
  `(effect, k)` dispatcher.
- The messages that name how to write a handler say `@handler` on the `def`: an `(effect, k)` `@do` function applied
  to a program (`fetch_handler(prog())`) raises "… it is a handler body, not a function that builds a program … Mark
  its def with @handler in place of @do", and the hint of an `UnhandledEffect` reads "install a handler for Fetch:
  run(fn(prog)), where fn is a def (effect: Fetch, k) marked with @handler …". The README and the docs write every
  handler as `@handler` on its `def`, and call the reference handlers of `doeff_core_effects` reference handlers,
  not built-in ones.
- `python -m doeff demo` runs its `digest` program under four handlers instead of two, to show that a handler decides
  what an effect means, not only where I/O goes: `canned` resumes the continuation `k` with made-up values,
  `trace` sees every effect and passes it on, `budget(1)` lets one effect through and then drops `k`, so `digest` stops
  midway (`'over budget at Summarize'`), and `live_world` fetches the page over real HTTP. It closes with one line for
  what stayed the same (`digest`) and one line per handler for what it did with `k` and the answer it gave. The
  recording at the top of the README shows the same four handlers.
- `doeff`, `doeff-vm`, `doeff-core-effects`, `doeff-hy`, `doeff-hy-pytest`: the PyPI metadata reads on the README's
  axis. Each one-line summary starts with "Algebraic effects for Python:", the keywords are `algebraic-effects`,
  `effects`, `effect-handlers`, `handlers` and `continuations` instead of `monad` and `free-monad`, each package links
  its Documentation, Changelog and Issues, and every package gives a Development Status, an Intended Audience and a
  Topic (`tests/test_core_packages_metadata.py`).
- Python 3.15 is supported: `doeff-vm` builds with PyO3 0.29 and ships cp315 wheels for Linux, macOS and Windows,
  and the five core packages declare 3.15 in their classifiers. Supported versions are now 3.11 to 3.15
  (3.14t, the free-threaded build, included).
- `doeff-vm`: `state()` answers `Get` and `Put` inside the VM (`doeff_vm.StateHandler`) instead of through a
  Python handler. The answers are the same — a missing key reads `None`, other effects pass on — and the handler
  keeps its name `state.<locals>.handler` in tracebacks and in `UnhandledEffect`.
- `doeff-vm`: a `perform` or `Pass` skips the handlers whose type annotation does not accept the effect in one
  search, and each handler remembers per effect type whether it accepts it, so a handler that an effect passes over
  costs about 0.1–0.2 µs instead of 0.3–0.4 µs.
- The Rust scheduler waits for an outside completion in 50 ms slices and runs Python's signal handlers between
  them, so a `SIGTERM` or `Ctrl-C` handler runs at once instead of up to 30 seconds later.
- A `defhandler` with arguments (a handler factory) and the factories that return handlers
  (`doeff_core_effects.http_handlers.http_production_handler` and `http_fixture_handler`) are annotated to return
  `doeff.program.ProgramHandler`, so type checkers and `inspect.signature` read them as handlers.
- Every public name of `doeff` has a docstring, and the API reference has an index of them (`DoeffRunContext`
  included).
- `doeff-time` 0.1.0 is the first release of `doeff-time` on PyPI (`pip install doeff-time`). It needs
  `doeff>=0.8.0,<0.9` and `doeff-core-effects>=0.8.0,<0.9`, and is released on its own tag `doeff-time/v0.1.0`,
  not with the core packages.
- **Breaking (doeff-agents, in this repository):** the public API of `doeff-agents` is its effects and its handlers.
  `from doeff_agents import …` gives the effects (`doeff_agents.effects`), the values they carry and the handler
  factories (`doeff_agents.handlers`), 151 names in all; the 69 names that drove a session directly, such as
  `launch_session` and `monitor_session`, are no longer exported. `doeff_agents.session` and `doeff_agents.monitor`
  are internal (`_session`, `_monitor`), and `doeff_agents.programs` and `doeff_agents.v2` are removed.
  `production_handlers`, `mock_handlers`, `default_agent_handler` and `headless_claude_agent_handlers` are gone:
  install `claude_agent_runtime_handlers(...)` (or `fake_claude_agent_runtime_handlers(...)`),
  `mock_agent_handlers(sessions=...)` or `scenario_agent_handler(scripts=...)` instead. The mock handlers keep no
  module-level state. `doeff-agents` on PyPI (0.1.1 and 0.1.2, built for doeff 0.4) does not change.

## 0.7.0 — 2026-10-18

### Added

- `python -m doeff demo` (also `doeff demo`): right after `pip install doeff`, it prints the README's `digest` program
  and its handlers, then runs `digest` under a fake handler (`'14 chars'`) and again with a live handler stacked in front
  that fetches the page over real HTTP. The program does not change; the answer does. `--url` picks the page (default
  `https://example.com`; `file://` URLs are read the same way). It exits 1, naming the URL, when the page cannot be
  fetched, and 2 for a URL without a scheme. It imports only the core packages, which `tools/verify_core_install.py`
  checks in a fresh core-only venv.
- `examples/github_repo`: a program that reads a repository and its latest release from the GitHub API and summarizes
  them, with its pytest tests. The program yields `HttpRequest`; run as a script it installs `http_production_handler`
  from `doeff[http]`, and the tests install a fake handler instead, so `pytest examples/github_repo` needs no network.
  The README links it from its handler-swap example and from Next steps.
- `examples/testing_without_mocks`: the complete files of the introductory post "Testing Python code without mocks":
  one small function tested with `mock.patch` and then with doeff handlers, a production handler on SQLite, and
  handlers that trace, retry, record and replay, and run three fetches concurrently. `pytest` in the directory needs
  only `pip install doeff pytest`. `tools/verify_core_install.py` runs every file in a fresh core-only venv, built from
  the checkout and, every day, from PyPI on Linux, macOS and Windows, and checks that each script prints the lines the
  post shows.

### Changed

- `doeff-core-effects`: `scheduled()` runs the Rust scheduler by default (it was the Python one). Both implementations
  handle the same effects with the same semantics, and the Rust one uses 6 to 8 times less CPU per task
  (`benchmarks/compare_libraries.py`, free-threaded Python 3.14: 1,000 spawned and gathered tasks 153 → 19 µs per task,
  1,000 tasks woken by one promise 200 → 33 µs; asyncio 12 and 17). The Python scheduler stays selectable:
  `DOEFF_SCHEDULER=python` for a process, `scheduled(..., implementation="python")` for one call. What changes with the
  default (docs/25-rust-scheduler.md):
  - Both schedulers emit the `set_scheduler_trace` events, which the step tally (`step-tally-handler`'s
    `OpenStepTally` and `OpenTaskTally`) counts: the same kinds with the same fields in the same order — only the clock
    values, the doeff-vm counts (`step_vm_steps`, `step_handler_calls`) and the run numbers differ — including the
    `task-leave` of an effect the scheduler passes on to an outer handler, and a sink installed after the scheduler was
    built or in the middle of a run. A process that counts steps no longer has to name the Python scheduler. With no
    sink, each event site of the Rust scheduler reads one flag (no measurable cost in `benchmarks/compare_libraries.py`);
    with a no-op sink, 1,000 spawned and gathered tasks cost 105 µs per task under the Rust scheduler and 294 under the
    Python one. An Exception the sink raises inside the Rust scheduler goes to `sys.unraisablehook` and the run goes on;
    a `KeyboardInterrupt` is thrown at the next resumed task. `set_scheduler_trace` needs a `doeff_vm` extension with
    the trace switch (`ImportError` naming the rebuild otherwise).
  - A checkout whose `doeff_vm` extension was built before the Rust scheduler existed (Python sources updated without
    rebuilding the extension) gets an `ImportError` from a plain `scheduled()` that names both remedies: rebuild the
    extension (`make sync`), or set `DOEFF_SCHEDULER=python`. The doeff-vm 0.5.0 and 0.6.0 wheels on PyPI have the
    Rust scheduler.
  - The scheduler's own decisions run in Rust, so a debugger cannot step through them; select the Python scheduler to
    debug the scheduler itself.
  - Both schedulers read the step budget (`arm_step_budget`, which doeff-hy-pytest's runaway guard arms): a run that
    keeps waking tasks past the budget fails while it runs with the same `StepBudgetExceeded` and the same message
    under either (`tests/test_scheduler_step_budget.py`). The check is the Python scheduler's one function; the Rust
    scheduler calls it at each wake only while a budget is armed, and with no budget each wake reads one flag. Arming a
    budget needs a `doeff_vm` extension with the budget switch (`ImportError` naming the rebuild otherwise).
- `doeff-cluster`: `sim-cluster` and `wall-sim-cluster` take `:implementation` (`"python"` / `"rust"`; default `None`,
  the same choice as `scheduled()`) for the scheduler they build.
- `benchmarks/compare_libraries.py` also measures a plain `scheduled()`, labelled with the implementation it resolved to
  (`doeff: scheduled (default = rust scheduler)`).
- `handler(raw)` is typed to take a raw handler `(effect, k: K)` whose effect annotation is an `EffectBase` class, a
  union of them, or open (no annotation, `Any`, `object`); an installer is still taken as it is. `handler(f)` for
  `f(effect: str, k)`, `f(effect: int, k)` or a function that does not take `(effect, k)` is now an error in pyright
  and mypy — before, any callable passed the type check and `handler()` raised `TypeError` at run time. A marker base
  annotation must derive from `EffectBase` for the type checker; one that does not (or a runtime-checkable
  `Protocol`) still filters at run time, but is now a type error in `handler()`.
- `doeff`, `doeff-vm`: `Some`, `Maybe` and `Err` carry their type. `Some(1).value` is `int` (was Unknown in pyright and
  `Any` in mypy), `Maybe[int]` (`Some[int] | Nothing`) is accepted (was an error in both), `Err(ValueError("x")).error`
  is `ValueError` (was `Any`), and `Try` answers `Ok[T] | Err[Exception]`. `case Ok(value):` and `case Err(error):`
  type-check (`Ok` and `Err` declare `__match_args__`). Bare `Some`, `Maybe` and `Err` mean `...[Any]`, so code
  written before stays clean under strict checking. `Maybe[int]`, `Some[int]`, `Ok[int]` and `Err[ValueError]` can
  also be evaluated at runtime (in annotations `typing.get_type_hints` reads, and in function annotations on Python
  3.11–3.13); `isinstance(value, Maybe)` raises `TypeError` like any parameterised alias — use
  `isinstance(value, Some)` or `value is Nothing`.
- `doeff`: the 17 removed names that `doeff` still defines so that using one names its replacement (`Delegate`,
  `WithIntercept`, `KleisliProgram`, `Modify`, `AllocVar`, `Discontinued`, `Discontinue`, `graph_snapshot`, `ReadVar`,
  `CacheGet`, `CacheExists`, `cache`, `presets`, `rust_vm`, `default_handlers`, `async_run`,
  `default_async_handlers`) are hidden from type checkers. `from doeff import KleisliProgram` is now an error on the
  import line under pyright and mypy, as for any name `doeff` does not have; before, the type check passed and the
  first use failed at run time. At run time nothing changes: the import works and using the name raises
  `RuntimeError: KleisliProgram was removed: use @do instead`.

### Fixed

- `doeff-core-effects`: on macOS, `ReadDiskFree` and `ReadDiskUsage` (`os-file-handler`) answer the volume's
  opportunistic-usage capacity (`kCFURLVolumeAvailableCapacityForOpportunisticUsageKey`), with the statvfs free space
  as the floor. statvfs leaves out the space macOS frees on its own (APFS local snapshots, purgeable caches), so a Mac
  with tens of GB of such space was measured as nearly full. Linux still answers the statvfs free space.
- `doeff-core-effects`: `Gather` and `Race` take tasks and futures of different result types.
  `Gather(Task[int], Task[str])` was a type error under pyright and mypy (it ran) because `Task` and `Future` were
  invariant in their result type. They are now covariant (a `Task[int]` is a `Task[object]`), and
  `Gather(Task[int], Task[str])` answers `list[int | str]`, `Race(Task[int], Task[str])` `int | str`. mypy joins the
  result types instead of taking their union, so `Gather` and `Race` also declare overloads for 2 to 6 handles (as
  `asyncio.gather` does); past 6 handles of different types, mypy answers `list[object]` (pyright still the union).

### Documentation

- "Why Effects?" (`docs/20-why-effects-over-di.md`) is rewritten so that its 16 examples run as written with
  `pip install doeff` (0.6.0 or later); before, they were sketches that needed components not on PyPI and the old API.
  It compares effects with dependency injection and with plain `async` (one handler per concern, a budget across
  providers, retries under one-shot continuations, dry runs, routing, secrets per environment, record and replay,
  virtual time for concurrent tasks) and says when DI or plain Python is simpler. `tests/test_docs_page_examples.py`
  runs its examples. The table of contents lists it under Getting Started, and the README's "Why doeff?" links to it.

## 0.6.0 — 2026-10-17

### Changed

- `doeff`, `doeff-core-effects`: `pip install doeff` installs only the four core distributions — `doeff`, `doeff-vm`,
  `doeff-core-effects` and `frozendict` (4 distributions and 3.5 MB, from 19 and 19.5 MB in 0.5.0). `doeff-hy` (with
  `doeff-hy-pytest`, `hy` and `pydantic`) and `httpx` move to extras: `hy` for the effects and handlers written in Hy,
  the cache, `doeff run --hy` and `.hy` programs; `http` for the HTTP client handler (Hy and httpx); `all` for both, the
  set 0.5.0 installed by default. `doeff-core-effects` has the same three extras, and its `http-server` and `postgres`
  extras now include `doeff-hy`. Workspace packages that import a Hy module of `doeff_core_effects` declare the extra
  (`doeff-flow` and `doeff-agentic`: `doeff[hy]`; `doeff-jev`: `doeff-core-effects[http]`; `doeff-domain[dogfood]`: `http`).
- `doeff-core-effects`, `doeff` CLI: when Hy or httpx is missing, importing a Hy module, the HTTP handlers and effects,
  `doeff run --hy` and a `.hy` program raise `MissingExtraError` — a `ModuleNotFoundError` whose `name` is still the
  missing module — ending with the install line (`pip install "doeff[hy]"` or `pip install "doeff[http]"`). Before,
  `doeff run --hy` said `pip install hy`, and a `.hy` program failed with `module 'x' has no attribute 'y'`.
- `doeff`: `@do` refuses an `async def` function (a coroutine or async generator function) with a `TypeError` where it
  decorates it, saying to write a plain `def` with `value = yield Await(coro)` under `await_handler()` and `scheduled`.
  0.5.0 decorated it, and `run` returned a coroutine nothing awaited, with exit code 0.
- `doeff-vm`: a `@do` body that yields a value that is neither an effect nor a program gets a `TypeError` at that
  `yield` (the body can catch it; the traceback ends on the yield line) saying what to yield. A yielded `@do` function
  that was not called, and a generator without `@do`, get their own messages. 0.5.0 raised
  `RuntimeError: VM error (non-exception value in Raise)`.
- `doeff`: `run(main)` with a `@do` function that was not called raises
  `TypeError: run() got a @do function itself, not a program … run(main())`, and `doeff run --program mod.main` says to
  add `main_program = main()` next to `main`. `run(prog, env=...)`, or any argument besides the program, raises a
  `TypeError` before the run that names `run(reader(env={...})(prog))`.
- `doeff-core-effects`, `doeff`: three wrong ways to apply a handler raise a `TypeError` that shows the right one —
  `state(prog())` (also `reader`, `lazy_ask`) → `state()(prog())`; `writer()(prog())` (any installer `handler()`
  builds) → `writer(prog)`; `my_handler(prog())` for an `(effect, k)` handler → `handler(my_handler)(prog())`. 0.5.0
  said `ValueError: dictionary update sequence element #0 …` or `missing 1 required positional argument`.
- `doeff`: `from doeff import state` (any name `doeff_core_effects` exports from `handlers` or `scheduler`) raises an
  `ImportError` naming the module and the import line. `hasattr(doeff, "state")` stays `False`.
- `doeff-vm`, `doeff-core-effects`: `UnhandledEffect` ends with a `hint:` line — the handler that answers the effect
  and how to install it — from one table, `doeff_core_effects.unhandled_hints`, that matches the README's handler table.
- `doeff-core-effects`: `Gather`, `Wait`, `Race`, `Cancel` and `Discard` given a program, a promise or another value
  that is not a task raise a `TypeError` at the user's `yield` (`Spawn each program first and pass the tasks: …`;
  `Wait(p.future)` for a promise). Under the Python scheduler these errors escaped `run` before (`Cancel`:
  `AttributeError: 'Call' object has no attribute 'task_id'`), and a `Wait` on a promise no one completes now raises
  `SchedulerDeadlockError` at that `Wait` in the root program.
- `doeff` CLI: a misspelled name in `--program` (also `--interpreter`, `--apply`, `--transform`, `--set`) adds
  `Did you mean …?` with up to three close names. `--hy` given Python code says to pass it with `-c` and shows the same
  program in Hy; the JSON error for a `--hy` source that cannot be read is `HyRunnerError`.
- `doeff` CLI: a `--program` module whose own import fails reports that error (`No module named 'dep'`) instead of
  `module 'myapp' has no attribute 'main'`, and the failing module runs once instead of once per tried path. `--env`
  paths use the same loader.
- `doeff`, `doeff-vm`, `doeff-core-effects`, `doeff-hy`, `doeff-hy-pytest`: the five core packages are released as
  `0.6.0`, and each one's dependencies on the others, extras included, are limited to `>=0.6.0,<0.7`.
- `doeff`: type checkers now report an import of a name `doeff` does not have at the import line —
  `from doeff import state` (the handler lives in `doeff_core_effects.handlers`) or a misspelling such as
  `from doeff import reeder` (pyright: `"state" is unknown import symbol`, mypy: `Module "doeff" has no attribute
  "state"`). The module `__getattr__` that loads names on first use is hidden from type checkers, so such names no
  longer resolve to `object`. Nothing changes at run time.
- `doeff-core-effects`: `doeff_core_effects/__init__.py` now re-exports the effects and handlers it imports
  (`Ask`, `Get`, `Put`, `Tell`, `reader`, `state`, `writer`, `Spawn`, `Gather`, `scheduled`, … — 58 names) as
  `from … import X as X`, so they are public to type checkers. The package ships `py.typed`, and a name that
  `__init__.py` only imports is not public there: the README's `from doeff_core_effects import Ask, Get, Put, Tell`
  was flagged `reportPrivateImportUsage` by pyright (basic and up) and `attr-defined` by `mypy --strict`. Nothing
  changes at run time. The HTTP names (`HttpRequest`, `http_production_handler`, …) still load on first use through
  `__getattr__` and are not re-exported this way, because that would import the Hy modules and httpx with the
  package.
- `doeff`: a handler keeps the result type of the program it wraps. `doeff.program.ProgramHandler` was
  `Callable[[object], Program[Any]]`, so `reader(env)(prog())`, `state()(p)`, `writer(p)`, `handler(h)(p)` and
  `stacked_handlers(...)(p)` were all `Program[Any, Any]` and `run(...)` of them `Any`: a wrong result type passed
  pyright and mypy unseen, and so did `writer(prog)` (the `@do` function, not called) and `state()(42)`, which fail
  at run time. `ProgramHandler` is now a Protocol whose `__call__` takes a `Program[T, E]` and gives a
  `Program[T, Any]` (Python types cannot take the effects the handler answers out of `E`). Every installer — the core
  handlers, `handler()`, `stacked_handlers()`, a `defhandler` handler — keeps `T`, and a value that is not a program
  is a type error. Code that installs a handler on a value typed `object` now names it a `Program`, or passes it to
  `with_handlers(handlers, value)`, which still takes any value.
- `doeff-hy`: a Hy module that uses a doeff-hy macro it never required, or brings a macro in with `import`, now
  warns when it is loaded and names the line to add. Hy compiles an unrequired `(do! …)` as a call to an undefined
  function, so the module died at run time with `NameError: name 'hyx_doXexclamation_markX' is not defined` (and
  `(import doeff-hy.handle [defhandler])` with `ImportError: cannot import name 'defhandler'`) and said nothing
  about the fix. The loader hook (`doeff_hy_bytecode_guard`, which `hy file.hy`, `hy -m`, `import`, pytest and
  `doeff run --program` all pass through) now emits a `HyMacroUseWarning` before the traceback:
  `Add (require doeff-hy.macros [do! <-]) to this module: …` / `Require, do not import: (require doeff-hy.handle
  [defhandler]). …`. Names the module defines or imports itself (a function of its own called `check`) and modules
  with `import *` are never reported; the warning is a `UserWarning`, so `-W error` turns it into an error. The
  README's Hy section and `docs/01-getting-started.md` now show the extra (`pip install "doeff[hy]"`), `hy file.hy`,
  and the `import hy` that Python needs before it can import a `.hy` module (without it: `ModuleNotFoundError: No
  module named 'greet'`) — doeff adds no code for that one, since Python's import fails before any doeff code runs.
- `doeff run` starts without Hy: its entry point read `DOEFF_PROFILE` through Hy's process effects
  (`doeff_core_effects.os_process` / `process_effects`, since 6ceb0db53), so with only the four core packages
  installed (`doeff`, `doeff-vm`, `doeff-core-effects`, `frozendict`) every call — `--help` included — died with
  `No module named 'doeff_hy'`. It now asks `env_var_ask` (Python) for `DOEFF_PROFILE`, so `doeff run --help`,
  `--program` (a Python program), `-c`, `--profile` and `DOEFF_PROFILE` work without Hy. Hy is still needed for `--hy`
  and for a `.hy` program. `doeff.cli.profiling.profiling_config_from_env(env)` is replaced by
  `profiling_config_from_environment()`.
- `doeff-core-effects`: an `Ask` whose key the env does not hold (`reader`, `lazy_ask(strict=True)`) raises
  `MissingEnvKeyError`, now its own subclass of `KeyError` (`except KeyError` still catches it; `args` is `(key,)`;
  `.key` and `.env_keys` name the key and the env's keys). Its message names the env's keys (the first 8 of a large
  env) and the difflib close names of the key, keeps its newlines in `str()` (in 0.5.0 they were folded into `\n`), and
  no longer recommends the legacy CLI flags `--set` / `--env` / `--interpreter` to a program run from Python.
  `doeff run` adds the README's `--hy` form (`((lazy-ask :env {"key" VALUE}) p)`) when the error reaches it. Before,
  `doeff.MissingEnvKeyError` was `KeyError` itself.
- `run()`: a `TypeError` from using an effect, a program or the result of `Try` as a value ends with a note that
  names the variable and the fix — `count = Get("counter")` then `count + 1` adds "count is the effect
  Get('counter'), not its result. Yield the effect to get its result: count = yield Get('counter')", `x = child()`
  then `x + 1` adds "x is the program child() builds, …: x = yield child()", and `r = yield Try(child())` then
  `r + 1` says to take the value out with `match r: case Ok(value) / case Err(error)` or to yield the program
  without `Try`. The note is found from the expression that failed and the values its variables hold, and only for
  an error that reaches `run()`; the doeff traceback prints notes after the message, as Python does.
- `doeff-vm`: messages name its classes without the module — `'Call'`, `'Ok'`, `'Err'` instead of
  `'doeff_vm.doeff_vm.Call'` (and `'K'` instead of `'builtins.K'`). `__module__` and `__qualname__` are unchanged,
  so pickles and stored type names (cache keys, memo) read the same.
- `doeff` / `doeff-vm`: a handler whose effect annotation no effect can match (`effect: str`, `int`, `dict`,
  `list[...]`, `None`, an `Exception` subclass) is refused with a `TypeError` where `handler(fn)` or `with_handlers`
  makes it, naming the handler and how to annotate it; a raw `WithHandler` is refused when it is installed. In 0.5.0
  the VM skipped such a handler for every effect and the run ended in an `UnhandledEffect` that did not name the
  annotation. Marker base classes that are not an `EffectBase` stay filters, and an annotation that cannot be
  evaluated keeps its `RuntimeWarning` and its fallback to every effect. When an effect falls off and no handler in
  scope is annotated for it, the `UnhandledEffect` message names the handlers whose annotation skipped it
  (`skipped by annotation: store_handler (effect: Store)`), and an effect no package registered a hint for (an effect
  class of the user's own) ends with `hint: install a handler for Fetch: run(handler(fn)(prog)), …` (first-look error
  table rows 9 and the appendix).
- `doeff-core-effects`: `Semaphore(...)` raises `TypeError` again, as docs 09, 13 and 21 and SPEC-EFF-014 say; the
  2026-03 scheduler rewrite had made the base class buildable by hand. Create a semaphore with
  `sem = yield CreateSemaphore(permits)`. A hand-made handle never worked: it named no semaphore of the run
  (`AcquireSemaphore` failed with `KeyError`) or silently shared the permits of the run's semaphore with the same
  number. Handles from `CreateSemaphore`, `isinstance` checks and subclasses whose `__init__` calls
  `super().__init__(sem_id)` (doeff-cluster's `ClusterSemaphore` and `ReplaySemaphore`) are unchanged.
- `doeff-core-effects`: a `Listen` inside another `Listen`'s sub-program is handled. In 0.5.0 `listen_handler` did not
  install itself again around the sub-program (as `try_handler` and `local_handler` do), so the inner `Listen` failed
  with `UnhandledEffect: no handler found for effect: Listen` unless `listen_handler` was installed once more per
  nesting level. One `listen_handler` now serves every level: the inner `Listen` captures only its own scope, and the
  outer `Listen` captures its whole scope, including the inner scope's entries. `docs/03-basic-effects.md` (Listen
  Composition Rules) runs the nested example; `specs/effects/SPEC-EFF-003-writer.md` is rewritten for the current
  `(value, collected)` result and the handler's mechanism (it described `ListenResult`, `ListenFrame` and a `__log__`
  store key that no longer exist) (found while checking chapter 03).
- `doeff-hy`: `defmcp-tool` refuses, when it expands, a body that calls the tool's own name
  (`(defmcp-tool submit-order … (submit-order …))`, spelled `submit-order` or `submit_order`, at any depth outside a
  quote). The expansion binds that name to the `McpToolDef`, so the call reached the tool instead of a `defk` of the
  same name — even one defined first — and the handler failed with `TypeError: 'McpToolDef' object is not callable`
  when it ran. The example in `docs/12-mcp-tools.md` and the docstrings of `defmcp-tool` and `doeff.mcp` named the
  tool after the `defk` it called; the example now names the tool `submit-order-tool`, defines the `defk`, and runs
  the handler. `tests/test_docs_page_examples.py` runs that example and the From Python one and compares what they
  print; the page's other fences, which need Claude Code or names the page does not define, are marked `excerpt`
  (or `text` for the diagrams).
- `doeff-vm`: `EffectBase` (`doeff.Effect`) raises `TypeError` for constructor arguments that no `__init__` keeps —
  `Effect("fetch", url=...)`, or a subclass without an `__init__` called with arguments. 0.5.0 dropped them without a
  word, so the handler got an effect with neither the name nor the arguments (docs/MARKERS.md's examples did this).
  Subclasses with an `__init__` (`@dataclass` effects) and calls without arguments are unchanged, and the stub's
  `EffectBase.__init__` takes no arguments, so pyright flags the same call.
- `doeff` CLI: `doeff run` no longer prints `[DOEFF][PROFILE]` timing lines unless asked. `doeff run --profile` or
  `DOEFF_PROFILE=1` prints them on stderr as before (`DOEFF_PROFILE` empty or `0` leaves them off).
  `DOEFF_DISABLE_PROFILE` is no longer read, since profiling is off by default, and `doeff-ml-nexus`'s docker handler
  no longer passes it to the container.
- `doeff-core-effects`: a spawned task's exception that nothing retrieved is no longer lost silently. When a task ends
  with an exception and no `Wait`, `Gather`, `Race`, `Cancel` or `Discard` was ever given the task, the run still
  returns its value, and at the end of the run one `RuntimeWarning` ("spawned task exception was never retrieved", like
  asyncio's) names each such task: its program, where it was spawned, the exception and where it was raised. Both
  scheduler implementations; daemon tasks included; a task ending with `TaskCancelledError` is not named
  (docs/04-async-effects.md "Task Exceptions Nothing Retrieved").

### Added

- `doeff-hy`: `doeff-hy-check --carry <file>` keeps the diagnostics and input digests of the previous run and does not
  check a `.hy` file again when its inputs (source, expansion, the declarations it uses, import targets, environment)
  did not change.

### Documentation

- The entry path (`docs/index.md`, chapters 01–05) and chapters 07, 09, 11, 12, 14 and 18 run as written on this
  release, and `tests/test_docs_entry_path_examples.py` and `tests/test_docs_page_examples.py` run their examples. The
  files in `examples/` use the current API. SPEC-EFF-002 and chapter 09 say that `Get` of a missing key returns `None`
  under `state()` (behavior unchanged).

## 0.5.0 — 2026-10-16

### Added

- `doeff-traverse`: added `ItemOutcome(traverse, label, total, outcome, item)` — `sequential`, `parallel` and
  `parallel_fail_fast` report each item's outcome (`ok` / `failed` / `skipped` / `carried`) under the handlers between
  the Traverse and themselves, while one of those handlers names `ItemOutcome`; and `progress_bars(make_bar)`, which
  counts them into one bar per Traverse (`tqdm.tqdm` fits) — the bar now reaches its total and closes when items fail.
  Consumers pass each report on (only the Traverse handler answers it), so several compose in
  any order; one that answers a report or throws into it fails the Traverse with `ItemOutcomeNotPassedError`.

- `doeff-linter`: added the critical rule `DOEFF210` (Program Sleeps On The Wall Clock) — a Hy program (`defk` / `defp`)
  must not call `time.sleep` / `asyncio.sleep`; it waits by yielding doeff-time's `Delay`. Handler
  implementations may sleep: a `defhandler` clause, a definition taking `[effect k]`, and a helper that declares
  `:role "foundation"` in its contract's `:tags`. A literal `0` (yield once) is not counted; `deff` / `defn` are plain
  callables and are not judged. The rule runs only where a repo declares its program places in the new section
  `[tool.doeff-linter.program_sleep]` (`paths`, `exclude`, `exclude_parts`); doeff declares `doeff` and `packages`
  without `tests` / `examples`.
- `doeff-linter`: added the critical rule `DOEFF212` (Design Evidence) — a `defrecord` of the files in
  architecture.hy's `:design-evidence` changes shape only together with its design evidence in the sibling
  `<stem>.evidence.toml` (the field names and types it was judged at and the answers to the required design questions).
  Existing types pass while their fingerprint matches the `:existing` ledger, written once with
  `doeff-linter --print-existing-shapes`. The model and the file form are in `docs/design/design-evidence`.
- `doeff-linter`: added the critical rule `DOEFF211` (Test Sleeps On The Wall Clock) — a Hy test file must not call
  `time.sleep` / `asyncio.sleep` (nor reword it as `(.wait (threading.Event) seconds)` or `(.sleep time seconds)`)
  unless it declares that real time is its subject. The declaration is the pytest mark
  `realtime` in one of three forms: a deftest's meta map `{:marks ["realtime"]}`, a plain test function's decorator
  `(defn [pytest.mark.realtime] name [] …)`, or a top-level `(val pytestmark pytest.mark.realtime)` for a whole file.
  The rule runs only where a repo declares its test places in the new section `[tool.doeff-linter.test_sleep]`
  (`parts`, `names`, `exclude`); doeff declares every Hy file under a `tests` dir and lists each declared test with
  its reason in `tests/realtime_tests.toml`. The rule's hits are not lowered by the known-violation registry.
- `.semgrep.yaml`: the new ERROR rule `doeff-agents-no-sleep-effect-hy` rejects a wait effect defined again in
  doeff-agents' Hy source (a `defclass` / `defeffect` whose name contains `Sleep` / `Delay`, or a constructor named
  `sleep` / `…-sleep`).

- Added `HttpRequest`, `HttpResponse`, and `HttpError` to `doeff-core-effects`.
- Added Hy `defhandler`-backed `http_production_handler` with owned `httpx.AsyncClient` lifecycle
  cleanup, JSON body serialization, retry/backoff, timeout/redirect forwarding, and `slog` request
  events.
- Added Hy `defhandler`-backed `http_fixture_handler` for record/replay HTTP fixtures keyed by
  request identity. Record mode now composes the fixture recorder with the production HTTP handler,
  so callers do not need to install a separate transport handler to capture fixtures.
- Added doeff-hy HTTP verb wrappers: `http-get`, `http-post`, `http-put`, `http-delete`,
  and `http-head`.
- Added new workspace package `doeff-llm` with unified effects:
  - `LLMChat`
  - `LLMStreamingChat`
  - `LLMStructuredOutput`
  - `LLMEmbedding`
- Added cross-provider example `examples/llm_multi_provider_stacking.py`.
- Added docs page `docs/llm_unified_effects.md` for model-routed handler composition.
- `doeff-claude-code`: added `ClaudeReplaceSessionCredential(session_id, credential)` — replaces the lent credential of a
  session's live Claude CLI process (answers `CredentialReplaced` | `NoSuchSession` | `SessionProcessDown` |
  `HomeCredentialSession`). The CLI uses the new access token from its next API call, also in the middle of a turn.
- `doeff-agents`: added `ReplaceSessionCredentialEffect(handle, credential_ref)` (and `ReplaceSessionCredential`). The
  headless Claude handler redeems the reference with `RedeemTurnCredentialEffect` and replaces the live process's
  credential (answers `SessionCredentialReplaced` | `SessionProcessNotLive` | `SessionOnHomeCredential` |
  `ReplacementCredentialUnavailable`); the headless Codex handler refuses it with `AgentCapabilityUnsupportedError`.

### Changed

- `doeff`, `doeff-vm`, `doeff-core-effects`, `doeff-hy`, `doeff-hy-pytest`: the five core packages share one version
  number, `0.5.0` (from `doeff` 0.4.1, `doeff-vm` 0.2.0 and 0.1.0 for the other three), and each one's dependencies on
  the others are limited to that minor series (`>=0.5.0,<0.6`), so one number tells which releases go together. The
  workspace sources still resolve them to the working tree. `tests/test_core_packages_version.py` fails when any of the
  eight places holding the number (the five `pyproject.toml` files, `doeff.__version__`, and `doeff-vm`'s `Cargo.toml`
  and `Cargo.lock`) or any core-to-core dependency drifts.
- `doeff`, `doeff-vm`, `doeff-core-effects`, `doeff-hy`, `doeff-hy-pytest`: each declares its license as the PEP 639
  SPDX expression `license = "MIT"` with `license-files = ["LICENSE"]` and carries a copy of the root MIT `LICENSE`, so
  every wheel and sdist ships it (`.dist-info/licenses/LICENSE`, core metadata `License-Expression: MIT`); the
  deprecated `License ::` classifier is gone. The build backends now require `hatchling>=1.27` / `maturin>=1.9.3`
  (the first releases that write these fields). The `doeff` sdist's include patterns are anchored to the repository
  root, so it no longer picks up other packages' `LICENSE`, `README.md` and `doeff/` directories.
- `doeff-openai`, `doeff-gemini`, `doeff-openrouter`, `doeff-seedream`: the wait between retries (and Gemini's wait for an
  uploaded file to become ACTIVE) yields doeff-time's `Delay` instead of `Await(asyncio.sleep(...))`, and the four
  packages now depend on `doeff-time`. **Callers must install a time handler**:
  `async_time_handler()` inside `await_handler()` waits on the wall clock; `sim_time_handler()` lets a test run the
  retry path without sleeping. Without one, the first retry fails with an unhandled `DelayEffect`.
- `doeff-flow`: `run_result` and `run_workflow` now install `doeff_time.async_time_handler()` inside `await_handler()`,
  so a workflow that yields `Delay` / `GetTime` (or any doeff-time effect) is answered on the wall clock; before, it failed
  with an unhandled effect. The examples wait with `yield Delay(...)` instead of `time.sleep`.
  Examples `01`, `02`, `03`, `04`, `05` and `06` run to the end again: their `slog` calls now carry the `msg` that
  `slog` requires (`02`, `03`, `04` ended with `Err` before), `01` and `06` use `run_result` in place of the removed
  `default_handlers` / `run_sync`, and `05` uses an `@do` cache handler that yields `Pass` (not the removed
  `Delegate`) and yields the `Await` that `SQLiteStorage.get` / `put` return.
- `.semgrep.yaml`: `doeff-no-sleep-in-programs` covers `packages/*/examples/` and `examples/` as well as the source.
- `doeff-agents`: programs wait by yielding doeff-time's `Delay`; the package's own wait effects are removed.
  `doeff_agents.io_effects.Sleep` / `sleep` and `doeff_agents.sessionhost.effects.ClockSleep` /
  `clock-sleep` no longer exist — yield `Delay(seconds)` from `doeff_time`. `driver-io-handler` and `real-substrate` do
  not answer waits: the roots install doeff-time's `sync_time_handler()` (`run_driver_io`, the session host's
  `run-hosted`), and **a caller that builds its own stack around `driver-io-handler` must add a time handler**. The
  fakes (`fake-driver-io-handler`, `recorded-spawn-handler`) answer `DelayEffect` on their own clock / ledger.
- `.semgrep.yaml`: the new ERROR rule `doeff-no-sleep-in-programs` rejects `time.sleep` / `asyncio.sleep` inside a
  `@do` program under `doeff/` and the packages' source (a handler taking `(effect, k)` may sleep). The rule
  `doeff-no-sleep-in-tests` is now ERROR and also catches an un-awaited `asyncio.sleep(...)` such as
  `yield Await(asyncio.sleep(1.5))`; tests that declare `realtime` are listed with a reason in
  `tests/realtime_tests.toml`.
- `.semgrep.yaml`: `doeff-no-sleep-in-tests` now also reaches test-named files outside a `tests/` directory
  (`test_*.py`, `*_test.py`, `conftest.py`) and catches the `threading.Event().wait(seconds)` spelling of a sleep.
  The only ways out are the two tables of `tests/realtime_tests.toml`: `[tests]` (the `realtime`
  marks) and `[suites]` (the directories in the rule's `paths.exclude` — today the black-box `doeff-agents`
  conformance suite). A `nosemgrep` comment on the rule now fails `tests/semgrep/test_realtime_tests_registry.py`.
- `doeff-traverse`: a Traverse handler now stops the items it started when it stops. When `Gather`
  raises, `parallel` and `parallel_fail_fast` cancel the item tasks left, wait for them to unwind, and raise the
  original exception. Before, items kept running after a `parallel_fail_fast` failure that the caller caught, and new
  ones even started; cancelling the task that runs a Traverse stopped only that task, not its items. The stopped items
  are reported with the new `ItemOutcomeKind` `cancelled`, so a Traverse that runs an item reports exactly `total`
  outcomes however it ends. `progress_bars` counts a cancelled item without advancing the bar, so the bar of a stopped
  Traverse closes at n < total; before, it stayed open and pushed later bars one line down.
  **Behaviour change**: `TaskCancelledError` out of an item is no longer that item's failure — it stops the Traverse
  and propagates (all three handlers). That includes an item that `Wait`s on another, cancelled task: wrap that `Wait`
  in `Try` to keep the item going. Before, `sequential` caught the cancellation of its own task as one failed item and
  ran the rest.
- `doeff-claude-code`: a lent credential now reaches the Claude CLI as the `.credentials.json` (mode 0600) of a config
  dir of the process's own (`<CLAUDE_CONFIG_DIR>/.credential-homes/<random>/`, mode 0700, whose other entries are
  symlinks to the shared config dir), not as `CLAUDE_CODE_OAUTH_TOKEN` in the child env; the dir is removed when the
  process goes down. `ClaudeSessionSpec.credential_expires_at` is replaced by `ClaudeSessionSpec.credential`
  (`LentCredential` — access token, expiry, plan kind and rate limit tier); the launch key no longer includes the token
  or its expiry, so a turn whose credential alone changed reuses the live process and writes the new credential into
  its file. A spec without a credential still launches on the shared config dir's own credentials.
  `argv.process-env` takes the process's config dir as a second argument.
- `doeff-agents`: the headless Claude handler passes the redeemed `TurnCredential` as the spec's `LentCredential`
  (plan kind and rate limit tier go into the same file) instead of `CLAUDE_CODE_OAUTH_TOKEN` /
  `CLAUDE_CODE_SUBSCRIPTION_TYPE` / `CLAUDE_CODE_RATE_LIMIT_TIER` in the child env. `GH_TOKEN` is unchanged.

- `http_fixture_handler` now keys a fixture by every request field that can change the answer (headers, timeout,
  `max_retries`, `follow_redirects`, `failures_as_values` in addition to method / url / params / body), and records and
  replays failures too (an `HttpFailed` value, or the transport error raised again). Fixture files recorded before this
  change no longer match and must be recorded again.
- `Cancel(task)` now throws `TaskCancelledError` into a started task at its suspension point, so
  its `except` / `finally` blocks run (and may perform effects) before waiters observe the
  cancellation. Previously the task's continuation was dropped and its cleanup never ran.
- Updated `doeff-openai`, `doeff-gemini`, and `doeff-openrouter` handlers to support unified effects.
- Added model-based delegation behavior for stacked handlers.
- Added single-protocol handler entrypoints for Gemini and OpenRouter:
  - `gemini_production_handler` / `gemini_mock_handler`
  - `openrouter_production_handler` / `openrouter_mock_handler`

### Deprecated

- Provider-specific effect classes are now deprecated aliases of `doeff-llm` effects and emit
  `DeprecationWarning` on instantiation.
