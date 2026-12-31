"""The three Apple-silicon daemons as one set: caps (C3), plists, installer and status lines (M1)."""

import json
import os
import plistlib
import subprocess
import sys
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
from dreamference.chat.searxng_settings import MANAGED_MARKER, SETTINGS_VERSION, SearxngSettings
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
        if argv[1] == "bootout":
            self.texts.pop(argv[2].split("/", 1)[1], None)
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
    _image_weights(tmp_path / "data" / IMAGES)
    layout = make_bundle(tmp_path / "bundle")
    run = PerLabelLaunchctl({})
    out = MacSidecars.install(
        layout, PlatformCaps.parse(None), run, tmp_path / "ld", tmp_path / "data", tmp_path / "log"
    )
    assert out == {SEARXNG: True, IMAGES: True, SPEECH: True}
    assert len(list((tmp_path / "ld").glob("*.plist"))) == 3
    assert [c[1] for c in run.calls].count("bootstrap") == 3
    assert not list((tmp_path / "ld").glob("*.new"))


def test_installed_mac_speech_provisions_or_reports_missing_weights(tmp_path, monkeypatch):
    layout = make_bundle(tmp_path / "bundle")
    caps = PlatformCaps.parse(None)
    data_root = tmp_path / "data"
    daemons = tmp_path / "ld"
    label = mac_sidecars._label(SPEECH)
    run = PerLabelLaunchctl({})
    monkeypatch.setattr(mac_sidecars, "DATA_ROOT", data_root)
    installed = MacSidecars.install(
        layout, caps, run, daemons, data_root, tmp_path / "log", names=(SPEECH,)
    )
    args = plistlib.loads((daemons / f"{label}.plist").read_bytes())["ProgramArguments"]
    model_dir = Path(args[args.index("--model-dir") + 1])
    run.texts[label] = RUNNING_TEXT
    status = MacSidecars.status_lines(run, caps, only=SPEECH)[0]
    weights_present = all(
        (model_dir / name).is_file() for name in ("model.bin", "config.json", "tokenizer.json")
    )
    reports_missing = "missing" in status.lower() or "unavailable" in status.lower()
    assert weights_present or reports_missing, (
        f"speech install reported {installed[SPEECH]=} and {status!r} with no local model weights"
    )


def _image_weights(folder):
    folder.mkdir(parents=True, exist_ok=True)
    for path in siglip_onnx_server.model_files(folder):
        path.touch()


def test_images_status_handles_unreadable_weights(tmp_path, monkeypatch):
    folder = tmp_path / IMAGES
    monkeypatch.setattr(mac_sidecars, "DATA_ROOT", tmp_path)
    monkeypatch.setattr(mac_sidecars, "LAUNCH_DAEMONS", tmp_path / "ld")
    original = Path.is_file

    def inaccessible(path):
        if path.parent == folder:
            raise PermissionError("unreadable image model")
        return original(path)

    monkeypatch.setattr(Path, "is_file", inaccessible)
    run = PerLabelLaunchctl({mac_sidecars.IMAGES_LABEL: RUNNING_TEXT})
    assert "local model weights missing" in MacSidecars.status_lines(run, only=IMAGES)[0]


@pytest.mark.parametrize("name", [IMAGES, SPEECH])
def test_model_status_uses_installed_plist(tmp_path, monkeypatch, name):
    data = tmp_path / "custom"
    daemons = tmp_path / "ld"
    monkeypatch.setattr(mac_sidecars, "DATA_ROOT", tmp_path / "wrong")
    monkeypatch.setattr(mac_sidecars, "LAUNCH_DAEMONS", daemons)
    _image_weights(data / IMAGES)
    speech = data / SPEECH
    speech.mkdir()
    for filename in ("model.bin", "config.json", "tokenizer.json"):
        (speech / filename).touch()
    run = PerLabelLaunchctl({})
    MacSidecars.install(
        make_bundle(tmp_path / "bundle"),
        PlatformCaps.parse(None),
        run,
        daemons,
        data,
        tmp_path / "log",
        names=(name,),
    )
    run.texts[mac_sidecars._label(name)] = RUNNING_TEXT
    status = MacSidecars.status_lines(run, only=name, probe=lambda _: True)[0]
    assert "running (pid 412)" in status


def test_installer_leaves_images_unloaded_without_weights(tmp_path, monkeypatch, capsys):
    monkeypatch.setattr(mac_sidecars, "LAUNCH_DAEMONS", tmp_path / "ld")
    monkeypatch.setattr(mac_sidecars, "DATA_ROOT", tmp_path / "data")
    monkeypatch.setattr(mac_sidecars, "LOG_DIR", tmp_path / "log")
    monkeypatch.setattr(mac_sidecars, "_client_secret", lambda: None)
    layout = make_bundle(tmp_path / "bundle")
    run = PerLabelLaunchctl({})
    assert mac_sidecars.main(["install", "--bundle", str(layout.root)], run) == 0
    assert not any(
        c[1] == "bootstrap" and Path(c[3]).stem == mac_sidecars.IMAGES_LABEL for c in run.calls
    )
    props = plistlib.loads((tmp_path / "ld" / f"{mac_sidecars.IMAGES_LABEL}.plist").read_bytes())
    assert not props["RunAtLoad"] and not props["KeepAlive"]
    assert "Image search: unavailable (local model weights missing)" in capsys.readouterr().err
    assert "local model weights missing" in MacSidecars.status_lines(run, only=IMAGES)[0]


def test_a_bad_layout_installs_nothing(tmp_path):
    layout = make_bundle(tmp_path / "bundle", with_searx=False)
    run = PerLabelLaunchctl({})
    with pytest.raises(LayoutError):
        MacSidecars.install(layout, PlatformCaps.parse(None), run, tmp_path / "ld")
    assert not (tmp_path / "ld").exists() and run.calls == []


def test_a_failed_bootstrap_is_reported_per_daemon_and_a_loaded_one_is_booted_out(tmp_path):
    _image_weights(tmp_path / "data" / IMAGES)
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
    assert "local model weights missing), last exit 9" in lines[2]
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
    monkeypatch.setattr(mac_sidecars, "_client_secret", lambda: "fixture")
    layout = make_bundle(tmp_path / "bundle")
    monkeypatch.setattr(mac_sidecars, "LAUNCH_DAEMONS", tmp_path / "ld")
    monkeypatch.setattr(mac_sidecars, "DATA_ROOT", tmp_path / "data")
    monkeypatch.setattr(mac_sidecars, "LOG_DIR", tmp_path / "log")
    run = PerLabelLaunchctl({})
    assert mac_sidecars.main(["install", "--bundle", str(layout.root)], run) == 0
    assert (tmp_path / "data/images-data/secret").read_text() == "fixture"
    output = capsys.readouterr()
    assert "bootstrapped" in output.out
    assert output.err.count("unavailable (local model weights missing)") == 2
    assert mac_sidecars.main(["install", "--bundle", "relative"], run) == 2
    bad = tmp_path / "e.json"
    bad.write_text(json.dumps({"sidecar_memory_bytes": {SPEECH: 0}}))
    assert (
        mac_sidecars.main(["install", "--bundle", str(layout.root), "--entry", str(bad)], run) == 2
    )
    assert mac_sidecars.main(["bogus"], run) == 2
    assert mac_sidecars.main(["status"], PerLabelLaunchctl({})) == 1


@pytest.mark.parametrize("bootout", [0, 36, None], ids=["zero", "in-progress", "bootstrap-error"])
def test_install_waits_for_bootout_unload_and_reports_failures_to_stderr(
    tmp_path, monkeypatch, capsys, bootout
):
    layout = make_bundle(tmp_path / "bundle")
    monkeypatch.setattr(mac_sidecars, "_client_secret", lambda: "fixture")
    monkeypatch.setattr(mac_sidecars, "LAUNCH_DAEMONS", tmp_path / "ld")
    monkeypatch.setattr(mac_sidecars, "DATA_ROOT", tmp_path / "data")
    monkeypatch.setattr(mac_sidecars, "LOG_DIR", tmp_path / "log")
    run = PerLabelLaunchctl({})
    _image_weights(tmp_path / "data" / IMAGES)
    service = f"system/{mac_sidecars.IMAGES_LABEL}"
    prints = iter([0, 0, 0, 113])
    status = 0

    def launchctl(argv):
        nonlocal status
        if argv[1:] == ["print", service] and bootout is not None:
            status = next(prints)
            return subprocess.CompletedProcess(argv, status, "", "")
        if argv[1:] == ["bootout", service] and bootout is not None:
            return subprocess.CompletedProcess(argv, bootout, "", "")
        if argv[1] == "bootstrap" and Path(argv[3]).stem == mac_sidecars.IMAGES_LABEL:
            code = 0 if bootout is not None and status == 113 else 5
            return subprocess.CompletedProcess(argv, code, "", "")
        return run(argv)

    result = mac_sidecars.main(["install", "--bundle", str(layout.root)], launchctl)
    if bootout is None:
        assert result == 1
        assert "FAILED to bootstrap" in capsys.readouterr().err
    else:
        assert result == 0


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
    monkeypatch.setattr(mac_sidecars, "_client_secret", lambda: "fixture")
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


def test_prepare_search_upgrades_older_generated_settings_keeping_secret_and_preserves_custom_file(
    tmp_path,
):
    path = tmp_path / "settings.yml"
    previous_version = SETTINGS_VERSION - 1
    generated = SearxngSettings.render("fixture-secret").replace(
        f"{MANAGED_MARKER}{SETTINGS_VERSION}", f"{MANAGED_MARKER}{previous_version}", 1
    )
    assert SearxngSettings.version_of(generated) == previous_version
    path.write_text(generated, encoding="utf-8")
    path.chmod(0o600)

    mac_sidecars._prepare_search(tmp_path)

    updated = path.read_text(encoding="utf-8")
    assert SearxngSettings.version_of(updated) == SETTINGS_VERSION
    assert SearxngSettings.secret_key_of(updated) == "fixture-secret"
    assert path.stat().st_mode & 0o777 == 0o644

    custom = b"use_default_settings: true\n"
    path.write_bytes(custom)
    path.chmod(0o600)
    mac_sidecars._prepare_search(tmp_path)
    assert path.read_bytes() == custom
    assert path.stat().st_mode & 0o777 == 0o600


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


def test_images_daemon_also_runs_the_8768_image_search_service(tmp_path):
    """Row 30: the one Image-search LaunchDaemon must start both the 9100 embedder and 8768."""
    from dreamference.chat import image_search_service

    doc = plistlib.loads(
        MacSidecars.plists(make_bundle(tmp_path / "b"), PlatformCaps.parse(None))[IMAGES]
    )
    args = doc["ProgramArguments"]
    assert args[args.index("--image-search-port") + 1] == str(image_search_service.SERVICE_PORT)
    env = doc["EnvironmentVariables"]
    assert (
        env[image_search_service.SIGLIP_URL_ENV] == f"http://127.0.0.1:{mac_sidecars.IMAGES_PORT}"
    )
    assert env[image_search_service.DATA_DIR_ENV].startswith("/")


def test_images_status_checks_that_8768_answers(tmp_path, monkeypatch):
    monkeypatch.setattr(mac_sidecars, "DATA_ROOT", tmp_path)
    folder = tmp_path / IMAGES
    folder.mkdir()
    for name in ("text_model.onnx", "vision_model.onnx", "tokenizer.json"):
        (folder / name).touch()
    run = PerLabelLaunchctl({mac_sidecars._label(IMAGES): RUNNING_TEXT})
    seen = []

    def silent(port):
        seen.append(port)
        return False

    down = MacSidecars.status_lines(run, PlatformCaps.parse(None), only=IMAGES, probe=silent)[0]
    assert seen == [9100, 8768] and "running" not in down and "not answering" in down
    assert (
        "running"
        not in MacSidecars.status_lines(
            run, PlatformCaps.parse(None), only=IMAGES, probe=lambda p: p != 9100
        )[0]
    )
    up = MacSidecars.status_lines(run, PlatformCaps.parse(None), only=IMAGES, probe=lambda p: True)[
        0
    ]
    assert "not answering" not in up and "running (pid 412)" in up


def test_health_must_be_2xx_to_count_as_answering():
    import threading
    from http.server import BaseHTTPRequestHandler, HTTPServer

    def serve(code):
        class H(BaseHTTPRequestHandler):
            def do_GET(self):
                self.send_response(code)
                self.end_headers()

            def log_message(self, *args):
                return None

        server = HTTPServer(("127.0.0.1", 0), H)
        threading.Thread(target=server.serve_forever, daemon=True).start()
        return server

    results = {}
    for code in (200, 403, 503):
        server = serve(code)
        results[code] = mac_sidecars._answers(server.server_port)
        server.shutdown()
        server.server_close()
    assert results == {200: True, 403: False, 503: False}
    assert mac_sidecars._answers(1) is False


def test_install_provisions_an_owned_store_and_keeps_the_secret_out_of_the_plist(tmp_path):
    chowned = []
    layout = make_bundle(tmp_path / "bundle")
    MacSidecars.install(
        layout,
        PlatformCaps.parse(None),
        PerLabelLaunchctl({}),
        tmp_path / "ld",
        tmp_path / "data",
        tmp_path / "log",
        client_secret="s3cret-value",
        chown=lambda fd: chowned.append(os.fstat(fd).st_ino),
    )
    store = tmp_path / "data" / "images-data"
    assert (store / "secret").read_text() == "s3cret-value"
    assert (store / "secret").stat().st_mode & 0o777 == 0o600
    assert store.stat().st_mode & 0o777 == 0o711
    assert set(chowned) == {(store / name).stat().st_ino for name in ("data", "secret")}
    plist = (tmp_path / "ld" / f"{mac_sidecars.IMAGES_LABEL}.plist").read_bytes()
    assert b"s3cret-value" not in plist
    env = plistlib.loads(plist)["EnvironmentVariables"]
    assert env["RAGON_IMAGE_SECRET_FILE"] == str(store / "secret")
    assert "RAGON_IMAGE_SECRET" not in env
    assert env["RAGON_IMAGE_BIND_HOST"] == "127.0.0.1"
    assert env["RAGON_DATA_DIR"] == str(store / "data")


@pytest.mark.parametrize("name", ["data", "secret"])
def test_image_store_refuses_linked_children(tmp_path, name):
    store = tmp_path / "store"
    store.mkdir()
    target = tmp_path / "target"
    if name == "data":
        target.mkdir()
    else:
        target.write_text("original")
    (store / name).symlink_to(target)
    with pytest.raises((ValueError, OSError)):
        mac_sidecars._prepare_images(store, "fixture", lambda fd: None)
    if name == "secret":
        assert target.read_text() == "original"


def test_installer_provisions_the_invoking_clients_secret(tmp_path, monkeypatch):
    import pwd
    from types import SimpleNamespace

    client = tmp_path / "client"
    installer = tmp_path / "installer"
    client.mkdir()
    installer.mkdir()
    monkeypatch.setenv("HOME", str(installer))
    monkeypatch.setenv("SUDO_UID", "4567")
    monkeypatch.setattr(os, "geteuid", lambda: 0)
    monkeypatch.setattr(
        pwd, "getpwuid", lambda uid: SimpleNamespace(pw_uid=uid, pw_gid=4568, pw_dir=str(client))
    )
    run = subprocess.run

    def run_as_client(args, *, user, group, extra_groups, **kwargs):
        assert (user, group, extra_groups) == (4567, 4568, [])
        assert args[1:3] == ["-I", "-c"]
        # The packed interpreter has the package installed. Use the checkout for this child.
        code = f"import sys; sys.path.insert(0, {str(Path(__file__).resolve().parents[1])!r}); "
        return run([*args[:-1], code + args[-1]], **kwargs)

    monkeypatch.setattr(subprocess, "run", run_as_client)
    secret = mac_sidecars._client_secret()
    monkeypatch.undo()
    store = tmp_path / "store"
    mac_sidecars._prepare_images(store, secret, lambda fd: None)
    client_file = client / ".config/dreamference/image-search/secret"
    assert client_file.read_text() == (store / "secret").read_text() == secret
    assert secret and client_file.stat().st_mode & 0o777 == 0o600
    assert list(installer.iterdir()) == []


def test_reinstall_preserves_image_data_and_rotates_the_daemon_copy(tmp_path):
    store = tmp_path / "store"
    data = store / "data"
    data.mkdir(parents=True)
    (data / "existing").write_bytes(b"image")
    (store / "secret").write_text("previous")
    store.chmod(0o770)
    mac_sidecars._prepare_images(store, "current", lambda fd: None)
    assert store.stat().st_mode & 0o777 == 0o711
    assert (data / "existing").read_bytes() == b"image"
    assert (store / "secret").read_text() == "current"


def test_install_hands_the_log_and_data_folders_to_the_role_account(tmp_path):
    # Real Mac run: the daemons run as _ragon, but root-made log and data folders left launchd
    # unable to open the log file (exit 78, the daemon never started).
    owned = []
    layout = make_bundle(tmp_path / "bundle")
    MacSidecars.install(
        layout,
        PlatformCaps.parse(None),
        PerLabelLaunchctl({}),
        tmp_path / "ld",
        tmp_path / "data",
        tmp_path / "log",
        owner="_ragon",
        chown=lambda fd: owned.append(os.fstat(fd).st_ino),
    )
    expected = {
        p.stat().st_ino
        for p in (tmp_path / "log", tmp_path / "data/speech", tmp_path / "data/images")
    }
    # images-data is provisioned by _prepare_images; the search folder stays installer-owned.
    assert expected <= set(owned)
    assert (tmp_path / "data/searxng").stat().st_ino not in owned


def test_install_never_follows_a_link_to_hand_a_folder_over(tmp_path):
    (tmp_path / "elsewhere").mkdir()
    (tmp_path / "data").mkdir()
    (tmp_path / "data/speech").symlink_to(tmp_path / "elsewhere")
    owned = []
    with pytest.raises(OSError):
        MacSidecars.install(
            make_bundle(tmp_path / "bundle"),
            PlatformCaps.parse(None),
            PerLabelLaunchctl({}),
            tmp_path / "ld",
            tmp_path / "data",
            tmp_path / "log",
            owner="_ragon",
            chown=lambda fd: owned.append(os.fstat(fd).st_ino),
        )
    assert (tmp_path / "elsewhere").stat().st_ino not in owned
