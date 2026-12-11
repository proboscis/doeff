"""Stand-ins for the Hy types doeff_job reads (doeff_cluster's HandoverState and JobHandover, and the BodyInvalid a refused row raises), registered once per process."""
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
