"""Stand-ins for the two Hy types doeff_job reads off a job's handover (doeff_cluster's HandoverState and JobHandover), registered once per process."""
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
