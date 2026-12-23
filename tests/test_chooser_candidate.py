"""Unit tests for the ChooserCandidate dataclass's `breaks` regression flag."""

from dreamference.night_shift import ChooserCandidate


def test_an_applied_candidate_with_no_known_test_failures_does_not_break() -> None:
    """Default applied=True and p2p_failed=None leaves the candidate in the pool."""
    candidate: ChooserCandidate = ChooserCandidate(id="a", patch="p", runs=["r1"])
    assert candidate.breaks is False


def test_an_applied_candidate_that_broke_no_tests_does_not_break() -> None:
    """p2p_failed=0 is a known, clean test run, so the candidate survives."""
    candidate: ChooserCandidate = ChooserCandidate(id="a", patch="p", runs=["r1"], p2p_failed=0)
    assert candidate.breaks is False


def test_a_candidate_that_never_applied_breaks_even_with_no_failed_tests() -> None:
    """applied=False drops the candidate even when p2p_failed=0."""
    candidate: ChooserCandidate = ChooserCandidate(
        id="a", patch="p", runs=["r1"], applied=False, p2p_failed=0
    )
    assert candidate.breaks is True


def test_a_candidate_that_broke_tests_breaks() -> None:
    """Any positive p2p_failed count marks the candidate as breaking."""
    candidate: ChooserCandidate = ChooserCandidate(id="a", patch="p", runs=["r1"], p2p_failed=3)
    assert candidate.breaks is True
