"""A Mac sidecar past its memory cap is stopped: the daemons are told the cap and watch it."""

import contextlib
import plistlib
import sys

import pytest

from dreamference.chat import (
    footprint_watchdog,
    image_search_service,
    mac_sidecars,
    siglip_onnx_server,
    speech_native,
)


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


@pytest.mark.parametrize(
    ("name", "installed", "cap"),
    [
        ("speech", 12345, 12345),
        ("speech", None, speech_native.DEFAULT_MEMORY_LIMIT_BYTES),
        ("images", 678, 678),
        ("images", None, 2 * 1024**3),
    ],
)
def test_a_daemon_registered_before_the_option_still_watches_a_cap(
    monkeypatch, tmp_path, name, installed, cap
):
    """A node updated in place keeps its old plist: no `--memory-limit-bytes` among the arguments."""
    watched = []

    class Stopped:
        def serve_forever(self):
            raise KeyboardInterrupt

        def server_close(self):
            pass

    class Thread:
        def __init__(self, target, daemon, args=()):
            # The watchdog's thread carries its cap; the image daemon's own thread carries nothing.
            watched.extend(args)

        def start(self):
            pass

    monkeypatch.setattr(footprint_watchdog.sys, "platform", "darwin")
    monkeypatch.setattr(footprint_watchdog.threading, "Thread", Thread)
    monkeypatch.setattr(mac_sidecars, "LAUNCH_DAEMONS", tmp_path)
    if installed is not None:
        # The plist the registry's cap was written into, without the option.
        label = f"ai.dreamference.ragon.{name}"
        plist = {"Label": label, "HardResourceLimits": {"ResidentSetSize": installed}}
        (tmp_path / f"{label}.plist").write_bytes(plistlib.dumps(plist))
    model = tmp_path / "model"
    model.mkdir()
    if name == "speech":
        monkeypatch.setattr(speech_native, "make_server", lambda *_a, **_k: Stopped())
        assert speech_native.main(["--model-dir", str(model)]) == 0
    else:
        for names in siglip_onnx_server.MODEL_FILE_NAMES:
            (model / names[0]).parent.mkdir(parents=True, exist_ok=True)
            (model / names[0]).touch()
        monkeypatch.setattr(siglip_onnx_server.OnnxSiglipBackend, "load", lambda *_a: None)
        monkeypatch.setattr(siglip_onnx_server, "serve", lambda *_a: Stopped())

        # The old plist also names the image-search port: that service is stood in for too.
        def interrupted(_port):
            raise KeyboardInterrupt

        monkeypatch.setattr(image_search_service, "serve", interrupted)
        monkeypatch.setattr(siglip_onnx_server.os, "_exit", lambda _status: None)
        arguments = ["--model-dir", str(model), "--image-search-port", "8768"]
        assert siglip_onnx_server.main(arguments) == 0
    assert watched == [cap]


def test_the_watchdog_ends_the_daemon_only_past_its_cap():
    # A failed reading, the cap itself, then one byte more.
    readings, left = iter([None, 100, 101]), []
    footprint_watchdog.watch(
        100, read=lambda: next(readings), leave=left.append, pause=lambda _: None
    )
    assert left == [1] and next(readings, "done") == "done"


def test_the_daemon_ends_when_its_warning_cannot_be_written(monkeypatch):
    class Full:
        def write(self, _text):
            raise OSError(28, "No space left on device")

    left = []
    monkeypatch.setattr(footprint_watchdog.sys, "stderr", Full())
    with contextlib.suppress(OSError):
        footprint_watchdog.watch(100, read=lambda: 101, leave=left.append, pause=lambda _: None)
    assert left == [1]


def test_the_image_daemon_watches_its_cap_before_it_loads_the_model(monkeypatch, tmp_path):
    steps = []

    class Stopped:
        def serve_forever(self):
            steps.append("serve")

        def server_close(self):
            pass

    for names in siglip_onnx_server.MODEL_FILE_NAMES:
        (tmp_path / names[0]).write_bytes(b"")
    monkeypatch.setattr(footprint_watchdog, "start", lambda cap: steps.append(cap))
    monkeypatch.setattr(
        siglip_onnx_server.OnnxSiglipBackend, "load", lambda *_a: steps.append("load")
    )
    monkeypatch.setattr(siglip_onnx_server, "serve", lambda *_a: Stopped())
    arguments = plistlib.loads(mac_sidecars.images_plist("/p", str(tmp_path), "/l", 678))
    # What launchd runs after `python -I -m <module>`, without the second port.
    given = arguments["ProgramArguments"][4:]
    options = dict(zip(given[::2], given[1::2], strict=True))
    options.pop(siglip_onnx_server.IMAGE_SEARCH_OPTION, None)
    assert siglip_onnx_server.main([word for pair in options.items() for word in pair]) == 0
    assert steps[:2] == [678, "load"]


@pytest.mark.skipif(sys.platform != "darwin", reason="`proc_pid_rusage` is a Mac's")
def test_a_mac_reads_its_own_footprint():
    used = footprint_watchdog.footprint()
    assert used is not None and 2**20 < used < 2**40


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
