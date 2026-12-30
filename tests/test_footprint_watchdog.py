"""A Mac sidecar past its memory cap is stopped: the daemons are told the cap and watch it."""

import plistlib

import pytest

from dreamference.chat import footprint_watchdog, mac_sidecars, speech_native


@pytest.mark.xfail(strict=True, raises=AssertionError, reason="bug #6324: nothing enforces the cap")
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
