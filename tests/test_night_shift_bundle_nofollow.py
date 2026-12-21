"""A real commit bundle is still taken where the OS has no O_NOFOLLOW."""

import os

from test_night_shift import setup as night_repo  # noqa: F401 - the fixture
from test_night_shift_commit_bundle import _bundle, _commit, _receive, receiving  # noqa: F401

from dreamference.night_shift import night_shift_task_run


def _without_nofollow(monkeypatch) -> None:
    monkeypatch.delattr(os, "O_NOFOLLOW", raising=False)
    assert not hasattr(night_shift_task_run.os, "O_NOFOLLOW")


def test_a_plain_bundle_is_still_taken_where_os_has_no_nofollow(
    receiving,  # noqa: F811
    monkeypatch,
) -> None:
    r = receiving
    tip = _commit(r["clone"], "hello.txt")
    bundle = _bundle(r, r["ref"])
    _without_nofollow(monkeypatch)
    assert _receive(r, bundle) == ("done", tip)
