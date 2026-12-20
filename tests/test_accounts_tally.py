"""One row of the limiter's tables (enterprise auth spec §6.1)."""

from dreamference.accounts.accounts_tally import Tally


def test_a_new_row_is_empty():
    row = Tally()
    assert list(row.times) == []
    assert (row.until, row.failures, row.level, row.unlocked) == (0.0, 0, 0, 0)


def test_rows_do_not_share_their_window():
    first, second = Tally(), Tally()
    first.times.append(1.0)
    assert list(second.times) == []


def test_window_is_a_queue_that_drops_the_oldest_first():
    row = Tally()
    row.times.extend([1.0, 2.0, 3.0])
    assert row.times.popleft() == 1.0
    assert list(row.times) == [2.0, 3.0]
