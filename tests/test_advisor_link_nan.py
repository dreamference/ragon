"""A link reading that is not a number is no good link: the advisor refuses it."""

import pytest

from dreamference.advisor.link import LinkMeasure
from dreamference.advisor.link_reading import LinkReading


@pytest.mark.parametrize(
    "reading",
    [
        LinkReading(float("nan"), 900.0),
        LinkReading(5.0, float("nan")),
        LinkReading(float("nan"), float("nan")),
    ],
)
def test_a_nan_reading_is_refused(reading):
    assert LinkMeasure.refusal(reading) is not None


def test_a_good_reading_is_still_accepted():
    assert LinkMeasure.refusal(LinkReading(5.0, 900.0)) is None
