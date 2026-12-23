"""``MarkedGaps`` keeps a channel only while it has a gap to tell, so a long-lived sender holds nothing of the channels it
once missed (ADR-DOE-EVENTS-002 R5). What a sender does with the gaps is checked in ``test_notice_sends_at_once.py``."""

from doeff_events._handlers._notice_sends import MarkedGaps


def test_a_channel_is_forgotten_once_every_mark_of_it_was_told() -> None:
    """A channel is kept while a mark of it is untold, also one made while its gap notice was on its way."""
    gaps = MarkedGaps()
    gaps.mark("one", kept=False)
    gap = gaps.gap_of("one")
    assert gap is not None
    notice = gap.untold()
    # Marked again while the notice is on its way: that notice does not tell this mark.
    gaps.mark("one", kept=False)
    gap.told(notice)
    gaps.settle("one", gap)
    assert gaps.gap_of("one") is gap
    gap.told(gap.untold())
    gaps.settle("one", gap)
    assert gaps.gap_of("one") is None
