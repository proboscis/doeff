"""Type declarations of the native module `doeff_job` (the Rust source is src/)."""

from collections.abc import Callable, Mapping, Sequence
from dataclasses import Field
from typing import Any, ClassVar, Final, Protocol, TypedDict, final

CHILD_ENTRY_PLACES: Final[tuple[str, ...]]
LEGACY_ENTRY_PLACE: Final[str]
TASK_SHAPE_MAX_LENGTH: Final[int]
TASK_LIMIT_SCOPES: Final[frozenset[str]]
GROUP_LIMIT_KEYS: Final[frozenset[str]]
LINE_CAP_BYTES: Final[int]
GRACE_SECONDS: Final[float]

@final
class CutLine:
    """A line over the cap: its first bytes as text (empty when none are kept) and its size in bytes with its newline."""

    def __init__(self, *, head: str, size: int) -> None: ...
    @property
    def head(self) -> str: ...
    @property
    def size(self) -> int: ...

def process_waits(pid: int) -> str:
    """The state, the pending signals and the wchan of the first 64 threads of a process, as one line for a log. What cannot be read says why."""

def capped_line(line: str, *, cap: int, kept_head: int = 0) -> str | CutLine: ...

@final
class LineProcess:
    """A child process that takes a line on stdin and writes lines on stdout, read by threads of its own.

    `env` is the child's whole environment. Every callback is called from a thread of the child:
    - `on_line(line)` for each line of stdout: a `str` with its newline, or a `CutLine` for a line longer than `line_cap` bytes, of which the first
      `kept_head` bytes are kept. When it raises, the child is taken down and the reason is the last line of `stderr_tail()`.
    - `on_exit(code, stderr_tail)` once, after stdout ended and the child went down (`None` when it did not go down).
    - `on_down()` when the child went down, without waiting for the end of stdout, and again when the ladder is over.
    """

    def __init__(
        self,
        argv: Sequence[str],
        cwd: str,
        env: Mapping[str, str],
        on_line: Callable[[str | CutLine], object],
        on_exit: Callable[[int | None, str], object],
        on_down: Callable[[], object],
        *,
        name: str,
        line_cap: int = ...,
        kept_head: int = 0,
        grace_seconds: float = ...,
    ) -> None: ...
    @property
    def pid(self) -> int: ...
    @property
    def cut_lines(self) -> int:
        """How many lines were longer than `line_cap`."""
    @property
    def signal_answers(self) -> list[str]:
        """Each signal sent and what the operating system answered, oldest first."""
    def alive(self) -> bool: ...
    def exit_code(self) -> int | None:
        """The exit code, `-n` for a child ended by signal n, `None` while it runs."""
    def exit_told(self) -> bool:
        """Whether `on_exit` was called or is being called: the exit code and `stderr_tail()` are complete."""
    def cpu_ms(self) -> int | None:
        """The CPU time so far in milliseconds, `None` where it cannot be read."""
    def stderr_tail(self) -> str:
        """The last 20 lines of stderr."""
    def send(self, line: str) -> None:
        """Queue one line for stdin (a newline is added when it lacks one); dropped after `close_stdin`.

        Raises `BufferError` when the child is not reading and 64 MiB or 16384 lines wait already.
        """
    def close_stdin(self) -> None:
        """Give the child the end of file once the queued lines are written."""
    def interrupt(self) -> bool:
        """Send SIGINT; `False` when the child is down."""
    def drop(self) -> bool:
        """Send SIGKILL; `False` when the child is down."""
    def retire(self) -> None:
        """Start taking the child down and return: end of file, SIGTERM, SIGKILL, with `grace_seconds` after each. Nothing the second time."""
    def retire_finished(self) -> bool:
        """Whether the ladder of `retire` is over."""

class BinarySpec:
    """The Rust executable a job declares: where it comes from (`source`, only "oci"), the reference to fetch and the sha256 the worker checks."""

    __dataclass_fields__: ClassVar[dict[str, Field[Any]]]

    def __init__(self, source: str, ref: str, sha256: str) -> None: ...
    @property
    def source(self) -> str: ...
    @property
    def ref(self) -> str: ...
    @property
    def sha256(self) -> str: ...

class JobSpec:
    """One job's declaration. Frozen; equal and hashed by the fingerprint `spec_hash`."""

    __dataclass_fields__: ClassVar[dict[str, Field[Any]]]

    def __init__(
        self,
        name: str,
        entry: str,
        args: Sequence[str],
        revision: str,
        once: bool = False,
        placement: int | None = None,
        handoff: bool = False,
        ready_instance: str | None = None,
        handover: Any = None,
        retired_ms: int | None = None,
        retired_limit: int | None = None,
        retired_held: Sequence[str] = (),
        elder_runs: bool = False,
        detached: bool = False,
        runtime_env: str | None = None,
        env_key: str | None = None,
        program: str | None = None,
        environ: Sequence[tuple[str, str]] = (),
        keep_when_cut_off: bool = False,
        hold_version: bool = False,
        versions: Sequence[tuple[str, str]] | None = None,
        content: str | None = None,
        peak_mib: int | None = None,
        cpu_share: str | None = None,
        priority: int = 0,
        task_name: str | None = None,
        memory_mib: int | None = None,
        cold_start: bool = False,
        warm_floor: Sequence[str] = (),
        binary: BinarySpec | None = None,
    ) -> None: ...
    @property
    def name(self) -> str: ...
    @property
    def entry(self) -> str: ...
    @property
    def args(self) -> tuple[str, ...]: ...
    @property
    def revision(self) -> str: ...
    @property
    def once(self) -> bool: ...
    @property
    def placement(self) -> int | None: ...
    @property
    def handoff(self) -> bool: ...
    @property
    def ready_instance(self) -> str | None: ...
    @property
    def handover(self) -> Any: ...
    @property
    def retired_ms(self) -> int | None: ...
    @property
    def retired_limit(self) -> int | None: ...
    @property
    def retired_held(self) -> tuple[str, ...]: ...
    @property
    def elder_runs(self) -> bool: ...
    @property
    def detached(self) -> bool: ...
    @property
    def runtime_env(self) -> str | None: ...
    @property
    def env_key(self) -> str | None: ...
    @property
    def program(self) -> str | None: ...
    @property
    def environ(self) -> tuple[tuple[str, str], ...]: ...
    @property
    def keep_when_cut_off(self) -> bool: ...
    @property
    def hold_version(self) -> bool: ...
    @property
    def versions(self) -> tuple[tuple[str, str], ...] | None: ...
    @property
    def content(self) -> str | None: ...
    @property
    def peak_mib(self) -> int | None: ...
    @property
    def cpu_share(self) -> str | None: ...
    @property
    def priority(self) -> int: ...
    @property
    def task_name(self) -> str | None: ...
    @property
    def memory_mib(self) -> int | None: ...
    @property
    def cold_start(self) -> bool: ...
    @property
    def warm_floor(self) -> tuple[str, ...]: ...
    @property
    def binary(self) -> BinarySpec | None: ...
    @property
    def fingerprint(self) -> str: ...
    def entry_at(self, place: str | None) -> str: ...
    def replace(
        self,
        *,
        name: str = ...,
        entry: str = ...,
        args: Sequence[str] = ...,
        revision: str = ...,
        once: bool = ...,
        placement: int | None = ...,
        handoff: bool = ...,
        ready_instance: str | None = ...,
        handover: Any = ...,
        retired_ms: int | None = ...,
        retired_limit: int | None = ...,
        retired_held: Sequence[str] = ...,
        elder_runs: bool = ...,
        detached: bool = ...,
        runtime_env: str | None = ...,
        env_key: str | None = ...,
        program: str | None = ...,
        environ: Sequence[tuple[str, str]] = ...,
        keep_when_cut_off: bool = ...,
        hold_version: bool = ...,
        versions: Sequence[tuple[str, str]] | None = ...,
        content: str | None = ...,
        peak_mib: int | None = ...,
        cpu_share: str | None = ...,
        priority: int = ...,
        task_name: str | None = ...,
        memory_mib: int | None = ...,
        cold_start: bool = ...,
        warm_floor: Sequence[str] = ...,
        binary: BinarySpec | None = ...,
    ) -> JobSpec: ...

class DeclaredReplyMalformed(ValueError):
    """A heartbeat reply's job row cannot be read as a declaration."""

class _Placement(Protocol):
    @property
    def revision(self) -> str: ...
    @property
    def runtime_env(self) -> str | None: ...
    @property
    def env_key(self) -> str | None: ...

def hy_import_forms(text: str) -> list[tuple[int, str, tuple[str, ...]]] | None:
    """The modules the `import` and `require` forms of a Hy source name, in source order: `(dots, raw name, (raw taken names, …))`.

    Read by doeff-indexer's Rust Hy reader with the rules of doeff-cluster's closure walk. Nothing is mangled — apply `hy.mangle` to each `.`-separated part of a name and to each taken name.
    `None` when the source cannot be read to its end (an unclosed bracket or string, a stray closer).
    """
    ...

def spec_hash(spec: JobSpec) -> str: ...
def spec_json(spec: JobSpec, handover_state: bool = False) -> dict[str, Any]: ...
def declared_job_spec(job: dict[str, Any], draining: bool, placed: _Placement | None = None) -> JobSpec: ...
def cpu_share_refusal(value: object) -> str | None: ...
def warm_floor_refusal(value: object, cold_start: object = None) -> str | None: ...
def set_default_handover(handover: object) -> None: ...
def version() -> str: ...

# The environment roots a worker keeps (src/root_info.rs, root_sweep.rs, root_hold.rs, root_estimate.rs). `roots` are the worker's `RootInfo`, read by attribute.
DEFAULT_ROOT_BYTES: Final[int]
DEFAULT_BUILD_MEMORY_BYTES: Final[int]

class RootHold:
    """A root a sweep may not remove, with the names of the reasons."""

    @property
    def key(self) -> str: ...
    @property
    def bytes(self) -> int: ...
    @property
    def reasons(self) -> list[str]: ...

def roots_bytes(roots: Sequence[Any]) -> int: ...
def kept_bytes(known: Sequence[Any], key: str, made_ms: int) -> int | None: ...
def sweep_target(cap: int) -> int: ...
def sweep_candidates(roots: Sequence[Any], pinned: frozenset[str]) -> tuple[str, ...]: ...
def sweep_choice(roots: Sequence[Any], pinned: frozenset[str], cap: int, free: int, min_free: int) -> tuple[str, ...]: ...
def reclaimable_bytes(roots: Sequence[Any], pinned: frozenset[str]) -> int: ...
def held_roots(
    roots: Sequence[Any],
    pinned: frozenset[str],
    sources: Any | None = None,
    others: frozenset[str] = ...,
    users: frozenset[str] = ...,
    preparing: frozenset[str] = ...,
) -> list[RootHold]: ...
def held_roots_summary(holds: Sequence[RootHold], limit: int = 8) -> str: ...
def root_estimate(roots: Sequence[Any], project: str) -> int: ...
def build_memory_estimate(roots: Sequence[Any], project: str) -> int: ...

# The room a worker has to prepare an environment (src/disk_capacity.rs, cgroup_memory.rs, layer_sample.rs, warm_room.rs). Sizes are bytes; a text is the
# content of a cgroup file, None when the worker could not read it.
NEAR_MARGIN_BYTES: Final[int]
NEAR_RETURN_BYTES: Final[int]

def env_capacity(free: int, min_free: int, named: str | None) -> str: ...

@final
class MemoryUse:
    def __new__(cls, current: int, limit: int) -> MemoryUse: ...
    @property
    def current(self) -> int: ...
    @property
    def limit(self) -> int: ...

@final
class LayerMemoryUse:
    def __new__(cls, unreclaimable: int, limit: int) -> LayerMemoryUse: ...
    @property
    def unreclaimable(self) -> int: ...
    @property
    def limit(self) -> int: ...

@final
class MemoryUnread:
    """Memory that could not be measured: it has a reason and no size."""

    def __new__(cls, reason: str) -> MemoryUnread: ...
    @property
    def reason(self) -> str: ...

def memory_use_of(current: str | None, limit: str | None) -> MemoryUse | MemoryUnread: ...
def layer_memory_use_of(current: str | None, limit: str | None, stat: str | None) -> LayerMemoryUse | MemoryUnread: ...
def layer_held(current: str | None, stat: str | None) -> int | None: ...

@final
class LayerSample:
    def __new__(cls, base: int, peak: int) -> LayerSample: ...
    @property
    def base(self) -> int: ...
    @property
    def peak(self) -> int: ...
    def raised(self, now: int | None) -> LayerSample: ...
    def to_json(self) -> str: ...
    @staticmethod
    def of_json(text: str) -> LayerSample | None: ...

@final
class DiskRoom:
    def __new__(cls, free: int, min_free: int) -> DiskRoom: ...

@final
class RootsRoom:
    def __new__(cls, total: int, reclaimable: int, cap: int, held: str = "") -> RootsRoom: ...

@final
class RoomRefusal:
    @property
    def kind(self) -> str: ...
    @property
    def detail(self) -> str: ...

def layer_need(peak: int, limit: int | None) -> int: ...
def warm_refusal(
    disk: DiskRoom, roots: RootsRoom | None, root_bytes: int, memory: MemoryUse | LayerMemoryUse | MemoryUnread, peak: int
) -> RoomRefusal | None: ...

# The reading of a declaration row (src/declaration.rs). A row is the JSON a sender writes (`dict`, `list`, `str`, `int`, `float`, `bool`, `None`).
def set_body_invalid(error_class: type[ValueError]) -> None: ...
def spec_of_declaration(item: Mapping[str, object]) -> JobSpec: ...
def program_row_refusal(item: Mapping[str, object], run: dict[str, object]) -> str | None: ...
def binary_row_refusal(item: Mapping[str, object], run: dict[str, object]) -> str | None: ...
def sim_start_refusal(spec: JobSpec) -> str | None: ...
def sim_program_path(sha: str | None) -> str: ...

# Which jobs get the entry probe and when the probe refuses one (src/entry_probe.rs). A job that declares a `binary` is never probed.
def probed_job(spec: JobSpec) -> bool: ...
def probe_refusal(spec: JobSpec) -> str | None: ...
PROBE_ARGS: Final[tuple[str, ...]]
def raw_entry_refusal(item: Mapping[str, object]) -> str: ...
def identity_hash(run: Mapping[str, object]) -> str: ...
def declared_runtime_env(item: Mapping[str, object]) -> str | None: ...
def optional_text_field(value: object, field: str) -> str | None: ...
def environ_refusal(environ: object, declared: Sequence[object]) -> str | None: ...
def task_environ_refusal(environ: object, runtime: object) -> str | None: ...
def child_environ_refusal(environ: object) -> str | None: ...
def env_var_name_problem(name: object) -> tuple[str, str] | None: ...
def environ_pairs(environ: Mapping[str, str]) -> tuple[tuple[str, str], ...]: ...
def content_refusal(value: object) -> str | None: ...
def is_text_map(value: object) -> bool: ...
def retired_lifetime_ms(readiness: Mapping[str, object] | None) -> int | None: ...
def retired_limit_of(readiness: Mapping[str, object] | None) -> int | None: ...

class SweepStats:
    """The measure of one shard's sweep, for the log."""

    @property
    def entries(self) -> int: ...
    @property
    def walked(self) -> int: ...
    @property
    def before(self) -> int: ...
    @property
    def after(self) -> int: ...
    @property
    def short(self) -> bool: ...

class StoreSweep:
    """The sweep of one shard of the bytecode store: the names that go, by why they go, with its measure."""

    @property
    def unused(self) -> list[str]: ...
    @property
    def trimmed(self) -> list[str]: ...
    @property
    def stats(self) -> SweepStats: ...

def store_shards_due(names: Sequence[str], last: tuple[str, int] | None, now_ms: int) -> list[str]: ...
def store_sweep_choice(entries: Sequence[Any], cap: int | None, now_ms: int, unused_seconds: int, floor_seconds: int) -> StoreSweep: ...
def store_sweep_sums(sweeps: Sequence[StoreSweep]) -> dict[str, int]: ...

# How a job's child process is started (src/launch.rs).
CHILD_ENV_ALLOWED: Final[frozenset[str]]
CHILD_ENV_PREFIXES: Final[tuple[str, ...]]
WITHHELD_ENV_NAMES: Final[frozenset[str]]
WORKER_ENTRY_PLACE: Final[str]
TASK_MEMORY_MIB_VAR: Final[str]
NOTICE_ENV: Final[str]
RETIREMENT_HOLD: Final[str]
RETIREMENT_HOLD_PERMITS: Final[int]
STOP_GRACE_MS: Final[int]

class JobLaunch:
    """How a job's child process is started: the command, the working directory and the child's environment as `StartProcess` takes them."""

    def __init__(
        self,
        argv: tuple[str, ...],
        cwd: str,
        env: tuple[Any, ...],
        env_mode: Any,
        work_dir: str | None,
        last_used: str | None,
        entry_args: tuple[str, ...] = ...,
        entry_env: tuple[Any, ...] = ...,
    ) -> None: ...
    @property
    def argv(self) -> tuple[str, ...]: ...
    @property
    def cwd(self) -> str: ...
    @property
    def env(self) -> tuple[Any, ...]: ...
    @property
    def env_mode(self) -> Any: ...
    @property
    def work_dir(self) -> str | None: ...
    @property
    def last_used(self) -> str | None: ...
    @property
    def entry_args(self) -> tuple[str, ...]: ...
    @property
    def entry_env(self) -> tuple[Any, ...]: ...

class _CodeLayout(Protocol):
    def pythonpath(self, tree: str) -> str: ...

def entry_place_of_marker(text: str | None) -> str | None: ...
def child_entry_place(runtime_env: str | None, root_place: str | None) -> str | None: ...
def env_project_dir(root: str, declared: dict[str, Any]) -> str: ...
def venv_of_marker(root: str, text: str | None) -> str: ...
def project_hy(venv: str) -> str: ...
def uv_run_environ(venv: str, env: dict[str, str]) -> dict[str, str]: ...
def child_environment(base: dict[str, str], extra: dict[str, str], declared: dict[str, str], worker: dict[str, str]) -> dict[str, str]: ...
def child_environ_names(base: dict[str, str], extra: dict[str, str]) -> tuple[str, ...]: ...
def program_file(program_dir: Any, sha: str) -> Any: ...
def program_file_text(blob: str, versions: Any) -> str: ...
def spec_program_name(spec: JobSpec) -> str: ...
def spec_program_file(program_dir: Any, spec: JobSpec) -> Any: ...
def outlives_worker(spec: JobSpec) -> bool: ...
def orphan_seconds_of(spec: JobSpec) -> float | None: ...
def process_context_environ(spec: JobSpec, instance: str, attempt: int) -> dict[str, str]: ...

class WorkerContextDict(TypedDict):
    """What a child of a worker reads from its environment (the typed reader of `DOEFF_WORKER_*`)."""

    coordinator: str
    worker: str
    job: str
    revision: str
    attempt: int
    instance: str
    spec_hash: str
    placement: int | None
    worker_pid: int
    program: str | None
    runtime_env: str | None
    runtime_env_key: str | None
    task_memory_mib: int | None

def worker_context_of_environ(environ: Mapping[str, str]) -> WorkerContextDict: ...
def shim_argv(
    python: str,
    grace_ms: int,
    *,
    stamp_lines: bool,
    notice_env: str | None,
    orphan_seconds: float | None = None,
    owner_socket: str | None = None,
    exit_path: str | None = None,
    native: str | None = None,
) -> tuple[str, ...]: ...
def job_launch(
    spec: JobSpec,
    code_path: str,
    instance: str,
    attempt: int,
    *,
    entry: str,
    venv: str | None,
    python: str,
    hy_command: str,
    extra_env: dict[str, str],
    layout: _CodeLayout,
    allowed_env: dict[str, str],
    worker_pid: int,
    program_path: str | None,
    program_env: str,
    work_dir: str,
    shim_grace_ms: int,
    notice_env: str,
    owner_socket: str | None = None,
    exit_path: str | None = None,
    native_watch: str | None = None,
    binaries_dir: str | None = None,
) -> JobLaunch: ...
def launch_refusal(spec: JobSpec, native_watch: str | None = None, binaries_dir: str | None = None) -> str | None: ...

# How a job written in a system is checked and turned into a row (src/service_build.rs).
REPLICAS_VALUES: tuple[int, ...]
UPDATE_FORMS: tuple[str, ...]
READINESS_KEYS: tuple[str, ...]
def memory_refusal(peak: object, settle: object) -> str | None: ...
def single_host_refusal(value: object) -> str | None: ...
def idle_budget_refusal(value: object) -> str | None: ...
def environ_number(text: str) -> int | float | None: ...
def readiness_environ_refusal(readiness: object, environ: Mapping[str, str]) -> str | None: ...
def readiness_from_environ(readiness: object, environ: Mapping[str, str]) -> object: ...
def readiness_refusal(readiness: object, update: object) -> str | None: ...
def capability_refusal(name: str) -> str | None: ...
def capabilities_of(value: object, what: str) -> tuple[str, ...]: ...
def job_check(
    name: str,
    replicas: object,
    update: object,
    peak_mib: object,
    settle_mib: object,
    single_host: object,
    idle_budget: object,
    cpu_share: object,
    cold_start: object,
    warm_floor: object,
    schedule_problem: str | None,
    needs: object,
    environ: object,
    filled: object,
    readiness: object,
) -> tuple[tuple[str, ...], dict[str, str], frozenset[str]]: ...
def declaration_rows(
    system_name: str,
    jobs: Sequence[Mapping[str, object]],
    revision: object,
    versions: Mapping[str, str],
    overlay: Mapping[str, Mapping[str, str]],
    contents: Mapping[str, str],
    runtime_env: str | None,
    declared_vars: Sequence[str],
) -> list[dict[str, object]]: ...
def binary_declaration_row(
    name: str,
    revision: object,
    needs: Sequence[str],
    replicas: int,
    reference: str | None,
    sha256: str | None,
    args: Sequence[str] | None,
    environ: Mapping[str, str],
    peak_mib: int,
    settle_mib: int,
    single_host: str | None = None,
    update: str | None = None,
    readiness: Mapping[str, object] | None = None,
    cpu_share: str | None = None,
    cold_start: bool = False,
    warm_floor: Sequence[str] | None = None,
) -> dict[str, object]: ...

# The runtime environment a task or a job declares (src/runtime_env.rs): the types take their fields by keyword only and refuse a wrong value with
# the RuntimeEnvInvalid the Hy model module hands over.
def set_runtime_env_invalid(error: type[ValueError], kind: type) -> None: ...

RUNTIME_ENV_FORMAT: Final[int]
ENV_KEY_LENGTH: Final[int]
ENV_KEY_PREFIX: Final[str]

class RepoCheckout:
    __dataclass_fields__: ClassVar[dict[str, Field[Any]]]
    name: str
    url: str
    commit: str
    def __init__(self, *, name: str, url: str, commit: str) -> None: ...

class NativeWheel:
    __dataclass_fields__: ClassVar[dict[str, Field[Any]]]
    package: str
    repo: str
    paths: tuple[str, ...]
    source_key: str | None
    def __init__(self, *, package: str, repo: str, paths: tuple[str, ...], source_key: str | None = None) -> None: ...

class PythonProject:
    __dataclass_fields__: ClassVar[dict[str, Field[Any]]]
    repo: str
    path: str
    lock_sha256: str
    python: str
    groups: tuple[str, ...]
    native: tuple[NativeWheel, ...]
    def __init__(
        self, *, repo: str, path: str, lock_sha256: str, python: str, groups: tuple[str, ...] = (), native: tuple[NativeWheel, ...] = ()
    ) -> None: ...

class ToolRequirement:
    __dataclass_fields__: ClassVar[dict[str, Field[Any]]]
    name: str
    version: str
    def __init__(self, *, name: str, version: str = "") -> None: ...

class EnvVar:
    __dataclass_fields__: ClassVar[dict[str, Field[Any]]]
    name: str
    value: str
    def __init__(self, *, name: str, value: str) -> None: ...

class RuntimeEnv:
    __dataclass_fields__: ClassVar[dict[str, Field[Any]]]
    repos: tuple[RepoCheckout, ...]
    project: PythonProject
    import_roots: tuple[str, ...]
    env_vars: tuple[EnvVar, ...]
    tools: tuple[ToolRequirement, ...]
    format: int
    bytecode_entries: tuple[str, ...]
    def __init__(
        self,
        *,
        repos: tuple[RepoCheckout, ...],
        project: PythonProject,
        import_roots: tuple[str, ...],
        env_vars: tuple[EnvVar, ...] = (),
        tools: tuple[ToolRequirement, ...] = (),
        format: int = 1,
        bytecode_entries: tuple[str, ...] = (),
    ) -> None: ...

class LocalPath:
    __dataclass_fields__: ClassVar[dict[str, Field[Any]]]
    path: str
    def __init__(self, *, path: str) -> None: ...

class RemoteRepo:
    __dataclass_fields__: ClassVar[dict[str, Field[Any]]]
    host: str
    owner: str
    name: str
    def __init__(self, *, host: str, owner: str, name: str) -> None: ...

class EnvPlacement:
    __dataclass_fields__: ClassVar[dict[str, Field[Any]]]
    revision: str
    runtime_env: str | None
    env_key: str | None
    def __init__(self, *, revision: str, runtime_env: str | None, env_key: str | None) -> None: ...

def env_key(env: RuntimeEnv, platform: str) -> str: ...
def dependency_key(env: RuntimeEnv, platform: str) -> str: ...
def runtime_env_to_json(env: RuntimeEnv) -> dict[str, object]: ...
def runtime_env_of_json(value: Mapping[str, object]) -> RuntimeEnv: ...
def url_location(url: str) -> LocalPath | RemoteRepo: ...
def repo_source_material(repo: RepoCheckout) -> dict[str, object]: ...
def declared_project(declared: Mapping[str, object]) -> str: ...
def root_split(root: str) -> tuple[str, str]: ...
def current_platform() -> str: ...
def env_placement(declared: Mapping[str, object] | None, revision: str | None) -> EnvPlacement: ...

class TaskLimitClaim(Protocol):
    """One claimed group: its name and the part of it (empty = none)."""

    @property
    def group(self) -> str: ...
    @property
    def part(self) -> str: ...

class DeclaredGroupLimit(Protocol):
    """The limit a system declares for a group."""

    @property
    def scope(self) -> str: ...
    @property
    def limit(self) -> int: ...
    @property
    def per_part(self) -> bool: ...
    @property
    def system(self) -> str: ...
    @property
    def cpu_millis(self) -> int | None: ...

class TaskClaims:
    """What a detached task claims about how it is run. `limits` is the list of the request; a claim that is left out is `None`."""

    def __init__(
        self,
        *,
        priority: object,
        limits: object,
        notify: object,
        rerun: object,
        ungated: object,
        preemptible: object,
        memory_mib: object,
        shape: object,
        family: object,
        queue_limit_seconds: object,
    ) -> None: ...
    def refusal(self) -> str | None: ...
    def fields(self) -> dict[str, object]: ...

def task_priority_refusal(value: object) -> str | None: ...
def task_memory_refusal(value: object) -> str | None: ...
def task_limits_refusal(value: object) -> str | None: ...
def task_limits_json(limits: Sequence[TaskLimitClaim]) -> list[dict[str, str]]: ...
def group_limit_refusal(name: object, spec: object) -> str | None: ...
def group_limit_spec(limit: DeclaredGroupLimit) -> dict[str, object]: ...
