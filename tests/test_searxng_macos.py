"""SearXNG as a LaunchDaemon in the packed runtime: plist, layout and state, with fake bundles."""

import plistlib
import subprocess
from pathlib import Path

import pytest

pytest.importorskip("fcntl", reason="the LaunchDaemon installer is macOS-only and locks with fcntl")

from dreamference.chat.searxng_macos import (
    LABEL,
    Layout,
    LayoutError,
    SearxngMacDaemon,
)


def make_bundle(root: Path, with_searx: bool = True) -> Layout:
    (root / "python" / "bin").mkdir(parents=True)
    (root / "python" / "bin" / "python3").write_text("#!/bin/sh\n")
    (root / "python" / "bin" / "python3").chmod(0o755)
    site = root / "python" / "lib" / "python3.12" / "site-packages" / "searx"
    site.mkdir(parents=True)
    if with_searx:
        (site / "webapp.py").write_text("")
    return Layout(root)


class FakeLaunchctl:
    def __init__(self, loaded: bool = False, print_text: str = "", bootstrap_code: int = 0):
        self.loaded, self.print_text, self.bootstrap_code = loaded, print_text, bootstrap_code
        self.bootout_code = 0
        self.calls: list[list[str]] = []

    def __call__(self, argv):
        self.calls.append(argv)
        code = 0
        out = ""
        if argv[1] == "print":
            code, out = (0, self.print_text) if self.loaded else (113, "")
        elif argv[1] == "bootstrap":
            code, self.bootstrap_code = self.bootstrap_code, 0
            self.loaded = code == 0
        elif argv[1] == "bootout":
            code = self.bootout_code
            if code == 0:
                self.loaded = False
        return subprocess.CompletedProcess(argv, code, out, "")


def test_plist_runs_the_bundles_python_as_the_role_account(tmp_path):
    layout = make_bundle(tmp_path / "bundle")
    data = SearxngMacDaemon.plist(layout, data_dir=tmp_path / "data")
    document = plistlib.loads(data)
    assert document["Label"] == LABEL
    assert document["UserName"] == "_ragon"
    assert document["ProgramArguments"][:3] == [str(layout.python), "-I", "-m"]
    assert document["EnvironmentVariables"]["SEARXNG_BIND_ADDRESS"] == "127.0.0.1"
    assert document["EnvironmentVariables"]["SEARXNG_PORT"] == "8888"
    assert document["RunAtLoad"] is True and document["KeepAlive"] is True
    assert document["ThrottleInterval"] > 0
    assert document["HardResourceLimits"]["Data"] > 0
    assert SearxngMacDaemon.uses_packed_runtime(data, layout)


def test_the_daemons_interpreter_is_not_the_systems(tmp_path):
    layout = make_bundle(tmp_path / "bundle")
    data = SearxngMacDaemon.plist(layout)
    assert SearxngMacDaemon.interpreter_of(data).startswith(str(layout.root))
    system = plistlib.dumps({"ProgramArguments": ["/usr/bin/python3", "-m", "searx.webapp"]})
    assert not SearxngMacDaemon.uses_packed_runtime(system, layout)


def test_a_python_linked_out_of_the_bundle_is_refused(tmp_path):
    layout = make_bundle(tmp_path / "bundle")
    layout.python.unlink()
    outside = tmp_path / "system-python"
    outside.write_text("")
    layout.python.symlink_to(outside)
    with pytest.raises(LayoutError, match="outside the bundle"):
        SearxngMacDaemon.plist(layout)


def test_missing_interpreter_or_searxng_is_refused(tmp_path):
    with pytest.raises(LayoutError, match="no packed interpreter"):
        Layout(tmp_path / "empty").check()
    with pytest.raises(LayoutError, match="SearXNG is not installed"):
        make_bundle(tmp_path / "bundle", with_searx=False).check()


def test_install_writes_plist_and_settings_and_bootstraps(tmp_path):
    layout = make_bundle(tmp_path / "bundle")
    launchctl = FakeLaunchctl()
    plist_path = tmp_path / "LaunchDaemons" / f"{LABEL}.plist"
    ok = SearxngMacDaemon.install(
        layout, plist_path=plist_path, data_dir=tmp_path / "data", run=launchctl
    )
    assert ok
    assert plist_path.stat().st_mode & 0o777 == 0o644
    assert plistlib.loads(plist_path.read_bytes())["Label"] == LABEL
    assert (tmp_path / "data" / "settings.yml").read_text().startswith("# ragon-admin searxng")
    assert launchctl.calls[-1] == ["launchctl", "bootstrap", "system", str(plist_path)]


def test_install_replaces_a_loaded_daemon_and_reports_failure(tmp_path):
    layout = make_bundle(tmp_path / "bundle")
    launchctl = FakeLaunchctl(loaded=True, print_text="state = running", bootstrap_code=5)
    (tmp_path / "d.plist").write_bytes(b"previous")
    ok = SearxngMacDaemon.install(
        layout, plist_path=tmp_path / "d.plist", data_dir=tmp_path / "data", run=launchctl
    )
    assert not ok
    verbs = [call[1] for call in launchctl.calls]
    assert verbs == ["print", "bootout", "bootstrap", "bootstrap"]
    assert launchctl.loaded
    assert (tmp_path / "d.plist").read_bytes() == b"previous"


def test_install_with_a_bad_layout_changes_nothing(tmp_path):
    launchctl = FakeLaunchctl()
    with pytest.raises(LayoutError):
        SearxngMacDaemon.install(
            Layout(tmp_path / "none"),
            plist_path=tmp_path / "d.plist",
            data_dir=tmp_path / "data",
            run=launchctl,
        )
    assert not (tmp_path / "data").exists()
    assert not (tmp_path / "d.plist").exists() and launchctl.calls == []


def test_uninstall_boots_out_and_removes_the_plist(tmp_path):
    plist_path = tmp_path / "d.plist"
    plist_path.write_text("x")
    launchctl = FakeLaunchctl(loaded=True, print_text="state = running")
    SearxngMacDaemon.uninstall(plist_path=plist_path, run=launchctl)
    assert not plist_path.exists()
    assert ["launchctl", "bootout", f"system/{LABEL}"] in launchctl.calls


def test_state_reads_launchctl_print():
    text = "system/x = {\n\tstate = running\n\tpid = 412\n\tlast exit code = 0\n}\n"
    state = SearxngMacDaemon.state(FakeLaunchctl(loaded=True, print_text=text))
    assert (state.loaded, state.running, state.pid, state.last_exit) == (True, True, 412, 0)
    waiting = SearxngMacDaemon.state(
        FakeLaunchctl(loaded=True, print_text="\tstate = waiting\n\tlast exit code = 1\n")
    )
    assert waiting.loaded and not waiting.running and waiting.pid is None and waiting.last_exit == 1
    assert not SearxngMacDaemon.state(FakeLaunchctl(loaded=False)).loaded


def test_non_executable_runtime_refused_before_install(tmp_path):
    layout = make_bundle(tmp_path / "bundle")
    layout.python.chmod(0o644)
    run = FakeLaunchctl()
    with pytest.raises(LayoutError, match="executable"):
        SearxngMacDaemon.install(layout, tmp_path / "daemon", tmp_path / "data", run)
    assert not run.calls and not (tmp_path / "data").exists()


def test_runtime_status_revalidates_the_installed_interpreter(tmp_path):
    layout = make_bundle(tmp_path / "bundle")
    document = SearxngMacDaemon.plist(layout)
    relocated = tmp_path / "relocated"
    layout.python.rename(relocated)
    layout.python.symlink_to(relocated)
    assert not SearxngMacDaemon.uses_packed_runtime(document, layout)


def test_bootout_refusal_keeps_existing_service(tmp_path):
    layout = make_bundle(tmp_path / "bundle")
    path = tmp_path / "daemon"
    path.write_bytes(b"old")
    run = FakeLaunchctl(loaded=True)
    run.bootout_code = 1
    assert not SearxngMacDaemon.install(layout, path, tmp_path / "data", run)
    assert path.read_bytes() == b"old" and run.loaded
    assert all(call[1] != "bootstrap" for call in run.calls)


def test_settings_refusal_preserves_loaded_service(tmp_path, monkeypatch):
    layout = make_bundle(tmp_path / "bundle")
    path = tmp_path / "daemon"
    path.write_bytes(b"old")
    run = FakeLaunchctl(loaded=True)
    monkeypatch.setattr(SearxngMacDaemon, "write_settings", lambda _: "unwritten")
    assert not SearxngMacDaemon.install(layout, path, tmp_path / "data", run)
    assert path.read_bytes() == b"old" and run.loaded
    assert all(call[1] == "print" for call in run.calls)


def test_oversized_settings_preserved(tmp_path):
    data = tmp_path / "data"
    data.mkdir()
    with (data / "settings.yml").open("wb") as stream:
        stream.truncate(1024 * 1024 + 1)
    run = FakeLaunchctl()
    assert not SearxngMacDaemon.install(
        make_bundle(tmp_path / "bundle"), tmp_path / "daemon", data, run
    )
    assert not run.calls and not (tmp_path / "daemon").exists()


def test_concurrent_replacement_leaves_the_service_and_settings_alone(tmp_path):
    import fcntl
    import os

    layout = make_bundle(tmp_path / "bundle")
    path = tmp_path / "daemon"
    path.write_bytes(b"working")
    run = FakeLaunchctl(loaded=True)
    directory = os.open(tmp_path, os.O_RDONLY)
    try:
        fcntl.flock(directory, fcntl.LOCK_EX | fcntl.LOCK_NB)
        assert not SearxngMacDaemon.install(layout, path, tmp_path / "data", run)
    finally:
        os.close(directory)
    assert path.read_bytes() == b"working" and run.loaded
    assert not run.calls and not (tmp_path / "data").exists()


def test_uninstall_preserves_plist_when_bootout_is_refused(tmp_path):
    path = tmp_path / "daemon"
    path.write_bytes(b"working")
    run = FakeLaunchctl(loaded=True)
    run.bootout_code = 1
    with pytest.raises(subprocess.CalledProcessError):
        SearxngMacDaemon.uninstall(path, run)
    assert run.loaded and path.read_bytes() == b"working"


def test_uses_packed_runtime_handles_darwin_symlinks_and_refuses_swaps_or_relative_root(tmp_path):
    real_root = tmp_path / "private" / "bundle"
    make_bundle(real_root)
    alias_root = tmp_path / "alias-bundle"
    alias_root.symlink_to(real_root)
    data = SearxngMacDaemon.plist(Layout(alias_root), data_dir=tmp_path / "data")
    assert SearxngMacDaemon.uses_packed_runtime(data, Layout(real_root))
    outside = tmp_path / "system-python"
    outside.write_text("#!/bin/sh\n")
    (real_root / "python" / "bin" / "python3").unlink()
    (real_root / "python" / "bin" / "python3").symlink_to(outside)
    assert not SearxngMacDaemon.uses_packed_runtime(data, Layout(alias_root))
    with pytest.raises(LayoutError, match="absolute path"):
        Layout(Path("relative/bundle")).check()
