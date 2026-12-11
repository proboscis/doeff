"""Type declarations of the native module `doeff_job` (the Rust source is src/)."""

from collections.abc import Sequence
from dataclasses import Field
from typing import Any, ClassVar, Final, Protocol

CHILD_ENTRY_PLACES: Final[tuple[str, ...]]
LEGACY_ENTRY_PLACE: Final[str]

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

def spec_hash(spec: JobSpec) -> str: ...
def spec_json(spec: JobSpec, handover_state: bool = False) -> dict[str, Any]: ...
def declared_job_spec(job: dict[str, Any], draining: bool, placed: _Placement | None = None) -> JobSpec: ...
def cpu_share_refusal(value: object) -> str | None: ...
def warm_floor_refusal(value: object, cold_start: object = None) -> str | None: ...
def set_default_handover(handover: object) -> None: ...
def version() -> str: ...
