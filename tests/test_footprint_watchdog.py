"""A Mac sidecar past its memory cap is stopped: the daemons are told the cap and watch it."""

import plistlib

import pytest

from dreamference.chat import footprint_watchdog, mac_sidecars, speech_native


def test_the_speech_daemon_is_told_its_cap_and_watches_it(monkeypatch, tmp_path):
    watched = []

    class Stopped:
        def serve_forever(self):
            raise KeyboardInterrupt

        def server_close(self):
            pass

    monkeypatch.setattr(footprint_watchdog, "start", watched.append)
    monkeypatch.setattr(speech_native, "make_server", lambda *_a, **_k: Stopped())
    plist = speech_native.launchd_plist("/p", "/m", "/l", 12345)
    images = mac_sidecars.images_plist("/p", "/m", "/l", 678)
    arguments = plistlib.loads(plist)["ProgramArguments"]
    # What launchd runs after `python -I -m <module>`.
    assert speech_native.main(arguments[4:]) == 0
    assert watched == [12345]
    assert plistlib.loads(images)["ProgramArguments"][-2:] == ["--memory-limit-bytes", "678"]


def test_the_watchdog_ends_the_daemon_only_past_its_cap():
    # A failed reading, the cap itself, then one byte more.
    readings, left = iter([None, 100, 101]), []
    footprint_watchdog.watch(100, read=lambda: next(readings), leave=left.append, pause=lambda _: None)
    assert left == [1] and next(readings, "done") == "done"


@pytest.mark.parametrize("platform, started", [("darwin", 1), ("linux", 0)])
def test_the_watchdog_runs_on_a_mac_only(monkeypatch, platform, started):
    threads = []

    class Thread:
        def __init__(self, **kwargs):
            self.kwargs = kwargs

        def start(self):
            threads.append(self.kwargs)

    monkeypatch.setattr(footprint_watchdog.sys, "platform", platform)
    monkeypatch.setattr(footprint_watchdog.threading, "Thread", Thread)
    footprint_watchdog.start(100)
    footprint_watchdog.start(0)
    assert len(threads) == started
