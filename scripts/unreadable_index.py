"""Failure shared by registration checks that cannot read the Git index."""

from dataclasses import dataclass


@dataclass(frozen=True)
class UnreadableIndex:
    """The staged files could not be read, with the reason."""

    reason: str
