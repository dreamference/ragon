"""The three Apple-silicon daemons as one set: caps (C3), plists, installer and status lines (M1)."""

import json
import plistlib
import socket
import subprocess
import sys
import threading
from pathlib import Path

import pytest

from dreamference.chat import mac_sidecars, siglip_onnx_server
from dreamference.chat.mac_sidecars import (
    DEFAULT_CAPS,
    GIB,
    IMAGES,
    SEARXNG,
    SPEECH,
    CapError,
    MacSidecars,
    PlatformCaps,
)
from dreamference.chat.searxng_macos import LayoutError
from tests.test_searxng_macos import FakeLaunchctl, make_bundle

RUNNING_TEXT = "ai.dreamference.x = {\n\tstate = running\n\tpid = 412\n\tlast exit code = 0\n}\n"


class PerLabelLaunchctl:
    """A fake launchctl that answers `print` per label."""

    def __init__(self, texts: dict[str, str], bootstrap_codes: dict[str, int] | None = None):
        self.texts, self.codes, self.calls = texts, bootstrap_codes or {}, []

    def __call__(self, argv):
        self.calls.append(argv)
        if argv[1] == "print":
            text = self.texts.get(argv[2].split("/", 1)[1])
            return subprocess.CompletedProcess(argv, 0 if text is not None else 113, text or "", "")
        if argv[1] == "bootstrap":
            label = Path(argv[3]).stem
            return subprocess.CompletedProcess(argv, self.codes.get(label, 0), "", "")
        return subprocess.CompletedProcess(argv, 0, "", "")


def test_caps_default_without_an_entry():
    caps = PlatformCaps.parse(None)
    assert caps.limits == DEFAULT_CAPS
    assert PlatformCaps.parse({"platform": "darwin"}).limits == DEFAULT_CAPS


def test_registry_entry_overrides_each_cap_and_sums_them():
    caps = PlatformCaps.parse(
        {"platform": "darwin", "sidecar_memory_bytes": {SPEECH: 3 * GIB, SEARXNG: GIB // 2}}
    )
    assert caps.limits[SPEECH] == 3 * GIB and caps.limits[SEARXNG] == GIB // 2
    assert caps.limits[IMAGES] == DEFAULT_CAPS[IMAGES]
    assert caps.total == sum(caps.limits.values())


@pytest.mark.parametrize(
    "entry",
    [
        "x",
        {"platform": "linux"},
        {"sidecar_memory_bytes": []},
        {"sidecar_memory_bytes": {"forge": GIB}},
        {"sidecar_memory_bytes": {SPEECH: 0}},
        {"sidecar_memory_bytes": {SPEECH: -1}},
        {"sidecar_memory_bytes": {SPEECH: True}},
        {"sidecar_memory_bytes": {SPEECH: "1024"}},
        {"sidecar_memory_bytes": {SPEECH: 1.5 * GIB}},
        {"sidecar_memory_bytes": {SPEECH: 17 * GIB}},
    ],
)
def test_a_bad_entry_is_refused(entry):
    with pytest.raises(CapError):
        PlatformCaps.parse(entry)


def test_plists_carry_the_registry_caps_and_the_bundle_python(tmp_path):
    layout = make_bundle(tmp_path / "bundle")
    caps = PlatformCaps.parse(
        {"sidecar_memory_bytes": {SPEECH: 3 * GIB, IMAGES: 5 * GIB, SEARXNG: 2 * GIB}}
    )
    docs = {k: plistlib.loads(v) for k, v in MacSidecars.plists(layout, caps).items()}
    assert docs[SEARXNG]["HardResourceLimits"]["Data"] == 2 * GIB
    assert docs[IMAGES]["HardResourceLimits"]["ResidentSetSize"] == 5 * GIB
    assert docs[SPEECH]["HardResourceLimits"]["ResidentSetSize"] == 3 * GIB
    python = str(layout.python)
    for doc in docs.values():
        assert doc["ProgramArguments"][0] == python
        assert doc["UserName"] == "_ragon" and doc["KeepAlive"] is True
    assert len({d["Label"] for d in docs.values()}) == 3


def test_default_searxng_plist_is_unchanged(tmp_path):
    from dreamference.chat.searxng_macos import MEMORY_LIMIT_BYTES, SearxngMacDaemon

    doc = plistlib.loads(SearxngMacDaemon.plist(make_bundle(tmp_path / "b")))
    assert doc["HardResourceLimits"]["Data"] == MEMORY_LIMIT_BYTES
    with pytest.raises(ValueError):
        SearxngMacDaemon.plist(make_bundle(tmp_path / "c"), memory_limit_bytes=0)


def test_images_plist_refuses_relative_paths_and_bad_limit():
    with pytest.raises(ValueError):
        mac_sidecars.images_plist("python3", "/m", "/l", GIB)
    with pytest.raises(ValueError):
        mac_sidecars.images_plist("/p", "/m", "/l", 0)


def test_install_writes_all_three_and_bootstraps(tmp_path):
    layout = make_bundle(tmp_path / "bundle")
    run = PerLabelLaunchctl({})
    out = MacSidecars.install(
        layout, PlatformCaps.parse(None), run, tmp_path / "ld", tmp_path / "data", tmp_path / "log"
    )
    assert out == {SEARXNG: True, IMAGES: True, SPEECH: True}
    assert len(list((tmp_path / "ld").glob("*.plist"))) == 3
    assert [c[1] for c in run.calls].count("bootstrap") == 3
    assert not list((tmp_path / "ld").glob("*.new"))


def test_a_bad_layout_installs_nothing(tmp_path):
    layout = make_bundle(tmp_path / "bundle", with_searx=False)
    run = PerLabelLaunchctl({})
    with pytest.raises(LayoutError):
        MacSidecars.install(layout, PlatformCaps.parse(None), run, tmp_path / "ld")
    assert not (tmp_path / "ld").exists() and run.calls == []


def test_a_failed_bootstrap_is_reported_per_daemon_and_a_loaded_one_is_booted_out(tmp_path):
    layout = make_bundle(tmp_path / "bundle")
    run = PerLabelLaunchctl(
        {mac_sidecars.IMAGES_LABEL: RUNNING_TEXT}, {"ai.dreamference.ragon.speech": 5}
    )
    out = MacSidecars.install(
        layout, PlatformCaps.parse(None), run, tmp_path / "ld", tmp_path / "data", tmp_path / "log"
    )
    assert out == {SEARXNG: True, IMAGES: True, SPEECH: False}
    assert ["launchctl", "bootout", f"system/{mac_sidecars.IMAGES_LABEL}"] in run.calls


def test_uninstall_removes_plists_and_boots_out(tmp_path):
    layout = make_bundle(tmp_path / "bundle")
    MacSidecars.install(
        layout,
        PlatformCaps.parse(None),
        PerLabelLaunchctl({}),
        tmp_path / "ld",
        tmp_path / "d",
        tmp_path / "l",
    )
    run = PerLabelLaunchctl({mac_sidecars._label(SPEECH): RUNNING_TEXT})
    MacSidecars.uninstall(run, tmp_path / "ld")
    assert not list((tmp_path / "ld").glob("*.plist"))
    assert [c for c in run.calls if c[1] == "bootout"] == [
        ["launchctl", "bootout", "system/ai.dreamference.ragon.speech"]
    ]


def test_status_lines_running_absent_stopped_and_crashed():
    run = PerLabelLaunchctl(
        {
            mac_sidecars._label(SEARXNG): RUNNING_TEXT,
            mac_sidecars._label(SPEECH): "state = waiting\nlast exit code = 9\n",
        }
    )
    lines = MacSidecars.status_lines(run, PlatformCaps.parse(None))
    assert "running (pid 412)" in lines[0] and "memory limit 1024 MiB" in lines[0]
    assert lines[1].startswith("Image search") and ": absent," in lines[1]
    assert "stopped, last exit 9" in lines[2]
    assert lines[3].startswith("Sidecar memory budget: ")
    assert MacSidecars.status_lines(run, PlatformCaps.parse(None), only=IMAGES) == [lines[1]]


def test_an_unreadable_launchctl_reads_as_absent_never_running():
    def broken(argv):
        return subprocess.CompletedProcess(argv, 1, "state = running\n", "boom")

    assert all(": absent," in line for line in MacSidecars.status_lines(broken)[:3])


def test_status_wiring_on_darwin_only(monkeypatch):
    from dreamference.chat.speech_sidecar import SpeechSidecar

    seen = []
    monkeypatch.setattr(
        MacSidecars,
        "status_lines",
        classmethod(lambda cls, run, caps=None, only=None: seen.append(only) or ["x"]),
    )
    monkeypatch.setattr(sys, "platform", "darwin")
    assert SpeechSidecar.status_lines() == ["x"] and seen == [SPEECH]
    monkeypatch.setattr(SpeechSidecar, "state", classmethod(lambda cls: ""))
    monkeypatch.setattr(sys, "platform", "linux")
    assert SpeechSidecar.status_lines() != ["x"]


def test_installer_main(tmp_path, monkeypatch, capsys):
    layout = make_bundle(tmp_path / "bundle")
    monkeypatch.setattr(mac_sidecars, "LAUNCH_DAEMONS", tmp_path / "ld")
    monkeypatch.setattr(mac_sidecars, "DATA_ROOT", tmp_path / "data")
    monkeypatch.setattr(mac_sidecars, "LOG_DIR", tmp_path / "log")
    run = PerLabelLaunchctl({})
    assert mac_sidecars.main(["install", "--bundle", str(layout.root)], run) == 0
    assert "bootstrapped" in capsys.readouterr().out
    assert mac_sidecars.main(["install", "--bundle", "relative"], run) == 2
    bad = tmp_path / "e.json"
    bad.write_text(json.dumps({"sidecar_memory_bytes": {SPEECH: 0}}))
    assert (
        mac_sidecars.main(["install", "--bundle", str(layout.root), "--entry", str(bad)], run) == 2
    )
    assert mac_sidecars.main(["bogus"], run) == 2
    assert mac_sidecars.main(["status"], PerLabelLaunchctl({})) == 1


def test_siglip_main_refuses_relative_and_incomplete_folders(tmp_path, capsys):
    assert siglip_onnx_server.main(["--model-dir", "rel"]) == 2
    assert siglip_onnx_server.main(["--model-dir", str(tmp_path)]) == 2
    assert "lacks" in capsys.readouterr().err


def test_fake_launchctl_helper_still_imports():
    assert FakeLaunchctl(loaded=False)(["launchctl", "print", "x"]).returncode == 113


def test_node_status_uses_installed_limits_and_refuses_untrusted_plist(
    tmp_path, monkeypatch, capsys
):
    from dreamference.node import NodeAdvertiser
    from tests.test_cli_controller_node_dispatch import _go

    ld = tmp_path / "daemons"
    monkeypatch.setattr(mac_sidecars, "LAUNCH_DAEMONS", ld)
    caps = PlatformCaps.parse({"sidecar_memory_bytes": {IMAGES: 3 * GIB}})
    run = PerLabelLaunchctl({})
    MacSidecars.install(
        make_bundle(tmp_path / "runtime"), caps, run, ld, tmp_path / "data", tmp_path / "log"
    )
    monkeypatch.setattr(NodeAdvertiser, "status", classmethod(lambda cls: "node available"))
    monkeypatch.setattr(mac_sidecars.searxng_macos, "_run", run)
    monkeypatch.setattr(sys, "platform", "darwin")
    assert _go(tmp_path, "node", "status") == 0
    assert "3072 MiB" in capsys.readouterr().out
    plist = ld / f"{mac_sidecars.IMAGES_LABEL}.plist"
    moved = plist.rename(tmp_path / "moved")
    plist.symlink_to(moved)
    assert "memory limit unknown" in MacSidecars.status_lines(run, only=IMAGES)[0]
    plist.unlink()
    plist.write_bytes(moved.read_bytes().ljust(65537, b" "))
    assert "memory limit unknown" in MacSidecars.status_lines(run, only=IMAGES)[0]


def test_failed_bootout_keeps_plist_and_cli_reports_retry(tmp_path, monkeypatch):
    ld = tmp_path / "daemons"
    monkeypatch.setattr(mac_sidecars, "LAUNCH_DAEMONS", ld)
    MacSidecars.install(
        make_bundle(tmp_path / "runtime"),
        PlatformCaps.parse(None),
        PerLabelLaunchctl({}),
        ld,
        tmp_path / "data",
        tmp_path / "log",
    )
    plist = ld / f"{mac_sidecars.IMAGES_LABEL}.plist"
    original = plist.read_bytes()
    running = PerLabelLaunchctl({mac_sidecars.IMAGES_LABEL: RUNNING_TEXT})

    def busy(argv):
        if argv[1] == "bootout":
            return subprocess.CompletedProcess(argv, 5, "", "")
        return running(argv)

    assert mac_sidecars.main(["uninstall"], busy) == 1
    assert plist.read_bytes() == original
    assert mac_sidecars.main(["uninstall"], running) == 0
    assert not plist.exists()


def test_stale_plist_temporary_link_is_never_followed(tmp_path):
    ld = tmp_path / "daemons"
    ld.mkdir()
    target = tmp_path / "other"
    target.write_bytes(b"untouched")
    (ld / f"{mac_sidecars.IMAGES_LABEL}.plist.new").symlink_to(target)
    MacSidecars.install(
        make_bundle(tmp_path / "runtime"),
        PlatformCaps.parse(None),
        PerLabelLaunchctl({}),
        ld,
        tmp_path / "data",
        tmp_path / "log",
    )
    assert target.read_bytes() == b"untouched"


@pytest.mark.parametrize("config", ["entry", "settings"])
def test_oversized_valid_config_is_refused_before_install(tmp_path, monkeypatch, capsys, config):
    run = PerLabelLaunchctl({})
    layout = make_bundle(tmp_path / "runtime")
    ld, data = tmp_path / "ld", tmp_path / "data"
    monkeypatch.setattr(mac_sidecars, "LAUNCH_DAEMONS", ld)
    monkeypatch.setattr(mac_sidecars, "DATA_ROOT", data)
    monkeypatch.setattr(mac_sidecars, "LOG_DIR", tmp_path / "logs")
    argv = ["install", "--bundle", str(layout.root)]
    if config == "entry":
        path = tmp_path / "entry.json"
        payload = b'{"sidecar_memory_bytes": {}}'
        argv.extend(["--entry", str(path)])
    else:
        path = data / "searxng" / "settings.yml"
        path.parent.mkdir(parents=True)
        payload = b"use_default_settings: true\n"
    oversized = payload.ljust(65537, b" ")
    path.write_bytes(oversized)
    assert mac_sidecars.main(argv, run) == 2
    assert "size limit" in capsys.readouterr().err
    assert run.calls == []
    assert not ld.exists()
    assert path.read_bytes() == oversized


def test_search_settings_created_during_initialization_are_preserved(tmp_path, monkeypatch):
    settings = tmp_path / "settings.yml"
    existing = b"use_default_settings: true\n"

    def concurrent_initializer(size):
        settings.write_bytes(existing)
        return "fixture-secret"

    monkeypatch.setattr(mac_sidecars.secrets, "token_urlsafe", concurrent_initializer)
    mac_sidecars._prepare_search(tmp_path)
    assert settings.read_bytes() == existing
    assert list(tmp_path.iterdir()) == [settings]


def test_the_images_daemon_runs_the_wrapper_that_serves_port_8768() -> None:
    """The LaunchDaemon starts `mac_image_daemon` (embedder 9100 and the service on 8768)."""
    import plistlib

    from dreamference.chat import image_search_service, mac_image_daemon

    doc = plistlib.loads(mac_sidecars.images_plist("/py", "/models", "/logs", 1 << 30))
    assert "dreamference.chat.mac_image_daemon" in doc["ProgramArguments"]
    assert image_search_service.SERVICE_PORT == 8768 and callable(mac_image_daemon.main)


def test_the_images_daemon_makes_a_private_secret_once(tmp_path) -> None:
    from dreamference.chat import mac_image_daemon

    first = mac_image_daemon.ensure_secret(tmp_path)
    assert first and mac_image_daemon.ensure_secret(tmp_path) == first
    assert (tmp_path / "secret").stat().st_mode & 0o777 == 0o600


def test_a_slow_embedder_refusal_stops_the_daemon_before_the_service(tmp_path, monkeypatch) -> None:
    """An embedder that fails after the old 0.5 s join must still stop the daemon (no service)."""
    import time

    from dreamference.chat import image_search_service, mac_image_daemon

    def slow_refusal(_argv, **_kwargs):
        time.sleep(1.0)
        return 2

    served: list[bool] = []
    monkeypatch.setattr(mac_image_daemon.siglip_onnx_server, "main", slow_refusal)
    monkeypatch.setattr(image_search_service, "serve", lambda **_kw: served.append(True))
    assert mac_image_daemon.main(["--model-dir", str(tmp_path)]) == 2
    assert not served


def test_an_embedder_crash_stops_the_daemon_before_the_service(tmp_path, monkeypatch) -> None:
    """A load error the daemon does not name exits nonzero."""
    from dreamference.chat import image_search_service, mac_image_daemon

    served: list[bool] = []
    monkeypatch.setattr(image_search_service, "serve", lambda **_kw: served.append(True))

    class InvalidProtobufError(Exception):
        """Stands in for ONNX Runtime's error, which is outside any tuple the daemon names."""

    def corrupt(_argv, **_kwargs):
        raise InvalidProtobufError("bad model")

    monkeypatch.setattr(mac_image_daemon.siglip_onnx_server, "main", corrupt)
    assert mac_image_daemon.main(["--model-dir", str(tmp_path)]) == 1

    assert not served


def test_embedder_deadline_expires_while_loading(tmp_path, monkeypatch) -> None:
    from dreamference.chat import image_search_service, mac_image_daemon

    release = threading.Event()
    entered = threading.Event()
    served = threading.Event()
    result = []

    def loading(_argv, **_kwargs):
        entered.set()
        release.wait()
        return 0

    monkeypatch.setattr(siglip_onnx_server, "main", loading)
    monkeypatch.setattr(mac_image_daemon, "EMBEDDER_WAIT_S", 0.3)
    monkeypatch.setattr(image_search_service, "serve", lambda **_kw: served.set())
    wrapper = threading.Thread(
        target=lambda: result.append(mac_image_daemon.main(["--model-dir", str(tmp_path)]))
    )
    wrapper.start()
    try:
        assert entered.wait(2)
        wrapper.join(timeout=2)
        assert result == [1]
        assert not served.is_set()
    finally:
        release.set()
        wrapper.join(timeout=2)


def test_other_listener_cannot_start_search(tmp_path, monkeypatch) -> None:
    from dreamference.chat import image_search_service, mac_image_daemon
    from dreamference.chat.searxng_macos import LOOPBACK

    for name in ("text_model.onnx", "vision_model.onnx", "tokenizer.json"):
        (tmp_path / name).touch()
    served = threading.Event()
    load_done = threading.Event()

    def load(*_args):
        served.wait(0.5)
        load_done.set()
        return siglip_onnx_server.StubSiglipBackend()

    monkeypatch.setattr(siglip_onnx_server.OnnxSiglipBackend, "load", load)
    monkeypatch.setattr(image_search_service, "serve", lambda **_kw: served.set())
    with socket.socket() as listener:
        listener.bind((LOOPBACK, 0))
        listener.listen()
        monkeypatch.setattr(siglip_onnx_server, "DEFAULT_PORT", listener.getsockname()[1])
        try:
            assert mac_image_daemon.main(["--model-dir", str(tmp_path)]) == 1
            assert not served.is_set()
        finally:
            assert load_done.wait(2)


def test_the_daemon_serves_the_search_service_on_loopback_once_the_embedder_listens(
    tmp_path, monkeypatch
) -> None:
    """The success path: the service is started with the secret on the loopback host."""
    import os

    from dreamference.chat import image_search_service, mac_image_daemon
    from dreamference.chat.searxng_macos import LOOPBACK

    calls: list[dict] = []
    for name in ("text_model.onnx", "vision_model.onnx", "tokenizer.json"):
        (tmp_path / name).touch()
    release = threading.Event()
    stopped = threading.Event()

    def run_server(_server):
        release.wait()
        stopped.set()

    monkeypatch.setattr(siglip_onnx_server, "DEFAULT_PORT", 0)
    monkeypatch.setattr(
        siglip_onnx_server.OnnxSiglipBackend,
        "load",
        lambda *_args: siglip_onnx_server.StubSiglipBackend(),
    )
    monkeypatch.setattr(siglip_onnx_server.ThreadingHTTPServer, "serve_forever", run_server)
    monkeypatch.setattr(image_search_service, "serve", lambda **kw: calls.append(kw))
    monkeypatch.setattr(os, "environ", {})
    monkeypatch.setattr(mac_image_daemon, "EMBEDDER_WAIT_S", 2)
    try:
        assert mac_image_daemon.main(["--model-dir", str(tmp_path)]) == 0
    finally:
        release.set()
        assert stopped.wait(2)
    secret = (tmp_path / "secret").read_text().strip()
    assert calls == [{"secret": secret, "host": LOOPBACK}]
    assert LOOPBACK in os.environ[image_search_service.SIGLIP_URL_ENV]
