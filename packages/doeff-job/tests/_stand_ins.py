"""Stand-ins for the Hy types doeff_job reads (doeff_cluster's HandoverState and JobHandover, the BodyInvalid a refused row raises, and the RuntimeEnvInvalid with its InvalidKind a refused runtime env raises), registered once per process."""
import enum
from dataclasses import dataclass

import doeff_job


class HandoverState(enum.Enum):
    OWNED = "owned"
    HANDED = "handed"
    SUCCEEDED = "succeeded"
    ABANDONED = "abandoned"


@dataclass(frozen=True)
class JobHandover:
    state: HandoverState = HandoverState.OWNED
    by: str | None = None


DEFAULT = JobHandover()
doeff_job.set_default_handover(DEFAULT)


class BodyInvalid(ValueError):
    """Stands in for doeff_cluster's BodyInvalid."""


doeff_job.set_body_invalid(BodyInvalid)


class InvalidKind(enum.StrEnum):
    """Stands in for doeff_cluster's InvalidKind (the kinds a runtime env is refused for; the values are the names, lower-cased)."""

    INVALID_NAME = "invalid-name"
    DUPLICATE_REPO = "duplicate-repo"
    BAD_COMMIT = "bad-commit"
    BAD_URL = "bad-url"
    BAD_SHA256 = "bad-sha256"
    UNKNOWN_REPO = "unknown-repo"
    BAD_PATH = "bad-path"
    RESERVED_ENV_VAR = "reserved-env-var"
    SECRET_ENV_VAR = "secret-env-var"
    EMPTY = "empty"
    BAD_JSON = "bad-json"


class RuntimeEnvInvalid(ValueError):
    """Stands in for doeff_cluster's RuntimeEnvInvalid: the kind and the detail, spelled `<kind>: <detail>`."""

    def __init__(self, kind: InvalidKind, detail: str) -> None:
        super().__init__(f"{kind.value}: {detail}")
        self.kind = kind
        self.detail = detail


doeff_job.set_runtime_env_invalid(RuntimeEnvInvalid, InvalidKind)


def _register_model_module() -> None:
    """The record codec and pickle find the runtime env types by `module:qualname`; the module is Hy's, so a stand-in carries the names for them."""
    import sys
    import types

    for name in ("doeff_cluster", "doeff_cluster._shared", "doeff_cluster._shared.intent", "doeff_cluster._worker", "doeff_cluster._worker.protocol"):
        sys.modules.setdefault(name, types.ModuleType(name))
    model = types.ModuleType("doeff_cluster._shared.intent.runtime_env_model")
    for cls in ("RepoCheckout", "NativeWheel", "PythonProject", "ToolRequirement", "EnvVar", "RuntimeEnv", "LocalPath", "RemoteRepo"):
        setattr(model, cls, getattr(doeff_job, cls))
    sys.modules["doeff_cluster._shared.intent.runtime_env_model"] = model


_register_model_module()
