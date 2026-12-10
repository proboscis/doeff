"""Public API for generic doeff event effects and handlers."""

from importlib import import_module
from typing import TYPE_CHECKING

from ._effects import (
    AckAnnouncement,
    Announce,
    Announcement,
    ArmedTimer,
    ArmedTimers,
    ArmedTimersEffect,
    ArmTimer,
    ArmTimerEffect,
    AwaitBrokerBack,
    AwaitHandover,
    BrokerPatience,
    BrokerUnreachable,
    ChannelSubscription,
    CloseSubscription,
    CountQueued,
    CountQueuedEffect,
    DisarmTimer,
    DisarmTimerEffect,
    HandoverStillHeld,
    HoldSending,
    KeepSending,
    LeaveHandover,
    NextAnnouncement,
    ProbeBroker,
    Publish,
    PublishEffect,
    PublishGap,
    PublishGapEffect,
    ReadBrokerPatience,
    ReleaseSending,
    SourceFailed,
    SourceMissed,
    SourceResumed,
    SourceStalled,
    SourceStarted,
    StopArrived,
    SubscribeChannels,
    TakeHandover,
    TimerFired,
    WaitForEvent,
    WaitForEventEffect,
    WaitForEvents,
    WaitForEventsEffect,
    count_queued,
    publish,
    publish_gap,
    wait_for_event,
    wait_for_events,
)
from ._handlers import (
    BrokerConnectionsExhausted,
    Drop,
    EventBus,
    GapAnswer,
    MarkGap,
    MemoryBroker,
    NoticeDropped,
    NoticeGapMarked,
    NoticeGapTold,
    NoticeRoute,
    NoticeSent,
    NoticeSourceStopped,
    NoticeSourceUnreachable,
    PublishAnswer,
    UnroutedNotice,
    WhenUnsent,
    broker_back_by_retry,
    broker_patience_handler,
    cut_broker,
    event_handler,
    memory_notice_handler,
    notice_events_handler,
    redis_notice_handler,
    restore_broker,
    subscribed_event_handler,
    timer_handler,
)

__all__ = [
    "AckAnnouncement",
    "Announce",
    "Announcement",
    "ArmTimer",
    "ArmTimerEffect",
    "ArmedTimer",
    "ArmedTimers",
    "ArmedTimersEffect",
    "AwaitBrokerBack",
    "AwaitHandover",
    "BrokerAnswerMalformed",
    "BrokerConnectionsExhausted",
    "BrokerPatience",
    "BrokerUnreachable",
    "ChannelSubscription",
    "CloseFileWatch",
    "CloseSubscription",
    "CountQueued",
    "CountQueuedEffect",
    "DisarmTimer",
    "DisarmTimerEffect",
    "Drop",
    "EventBus",
    "FileWatch",
    "FilesChanged",
    "GapAnswer",
    "HandoverStillHeld",
    "HoldSending",
    "KeepSending",
    "LeaveHandover",
    "MarkGap",
    "MemoryBroker",
    "MemoryFiles",
    "NextAnnouncement",
    "NextFileChanges",
    "NoticeDropped",
    "NoticeGapMarked",
    "NoticeGapTold",
    "NoticeRoute",
    "NoticeSent",
    "NoticeSourceStopped",
    "NoticeSourceUnreachable",
    "ProbeBroker",
    "Publish",
    "PublishAnswer",
    "PublishEffect",
    "PublishGap",
    "PublishGapEffect",
    "ReadBrokerPatience",
    "ReleaseSending",
    "SourceFailed",
    "SourceMissed",
    "SourceResumed",
    "SourceStalled",
    "SourceStarted",
    "StopArrived",
    "SubscribeChannels",
    "TakeHandover",
    "TimerFired",
    "UnroutedNotice",
    "WaitForEvent",
    "WaitForEventEffect",
    "WaitForEvents",
    "WaitForEventsEffect",
    "WatchFiles",
    "WatchRefused",
    "WhenUnsent",
    "announce_file_change",
    "begin_watch",
    "broker_back_by_retry",
    "broker_patience_handler",
    "count_queued",
    "cut_broker",
    "end_watch",
    "event_handler",
    "memory_file_watch_handler",
    "memory_notice_handler",
    "next_event",
    "notice_events_handler",
    "os_file_watch_handler",
    "publish",
    "publish_gap",
    "redis_notice_handler",
    "restore_broker",
    "subscribed_event_handler",
    "timer_handler",
    "wait_for_event",
    "wait_for_events",
]


# Names of the submodules behind `_` (ADR-DOE-API-001 R5), read on first use: the root does not import
# them while it loads. `X as X` shows each name to type checkers; `__all__` is not used (DOEFF021).
if TYPE_CHECKING:
    from doeff_events._effects.files import CloseFileWatch as CloseFileWatch
    from doeff_events._effects.files import FilesChanged as FilesChanged
    from doeff_events._effects.files import FileWatch as FileWatch
    from doeff_events._effects.files import NextFileChanges as NextFileChanges
    from doeff_events._effects.files import WatchFiles as WatchFiles
    from doeff_events._effects.files import WatchRefused as WatchRefused
    from doeff_events._event_loop import begin_watch as begin_watch
    from doeff_events._event_loop import end_watch as end_watch
    from doeff_events._event_loop import next_event as next_event
    from doeff_events._handlers.memory_files import MemoryFiles as MemoryFiles
    from doeff_events._handlers.memory_files import announce_file_change as announce_file_change
    from doeff_events._handlers.memory_files import (
        memory_file_watch_handler as memory_file_watch_handler,
    )
    from doeff_events._handlers.os_files import os_file_watch_handler as os_file_watch_handler
    from doeff_events._handlers.redis_notices import BrokerAnswerMalformed as BrokerAnswerMalformed

_LAZY_EXPORTS: dict[str, str] = {
    "CloseFileWatch": "doeff_events._effects.files",
    "FileWatch": "doeff_events._effects.files",
    "FilesChanged": "doeff_events._effects.files",
    "NextFileChanges": "doeff_events._effects.files",
    "WatchFiles": "doeff_events._effects.files",
    "WatchRefused": "doeff_events._effects.files",
    "BrokerAnswerMalformed": "doeff_events._handlers.redis_notices",
    "MemoryFiles": "doeff_events._handlers.memory_files",
    "memory_file_watch_handler": "doeff_events._handlers.memory_files",
    "os_file_watch_handler": "doeff_events._handlers.os_files",
    # Program helpers used by outside repos (ADR-DOE-API-001 R18, R25)
    "begin_watch": "doeff_events._event_loop",
    "end_watch": "doeff_events._event_loop",
    "next_event": "doeff_events._event_loop",
    "announce_file_change": "doeff_events._handlers.memory_files",
}


def __getattr__(name: str) -> object:
    module_name = _LAZY_EXPORTS.get(name)
    if module_name is None:
        raise AttributeError(f"module {__name__!r} has no attribute {name!r}")
    value = getattr(import_module(module_name), name)
    globals()[name] = value
    return value


def __dir__() -> list[str]:
    return sorted({*globals(), *_LAZY_EXPORTS})
