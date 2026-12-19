"""SearXNG as a LaunchDaemon in the packed runtime: plist, layout and state, with fake bundles."""

import plistlib
import subprocess
from pathlib import Path

import pytest

from dreamference.chat.searxng_macos import (
    LABEL,
    Layout,
    LayoutError,
    SearxngMacDaemon,
)


def make_bundle(root: Path, with_searx: bool = True) -> Layout:
    (root / "python" / "bin").mkdir(parents=True)
    (root / "python" / "bin" / "python3").write_text("#!/bin/sh\n")
    site = root / "python" / "lib" / "python3.12" / "site-packages" / "searx"
    site.mkdir(parents=True)
    if with_searx:
        (site / "webapp.py").write_text("")
    return Layout(root)


class FakeLaunchctl:
    def __init__(self, loaded: bool = False, print_text: str = "", bootstrap_code: int = 0):
        self.loaded, self.print_text, self.bootstrap_code = loaded, print_text, bootstrap_code
        self.calls: list[list[str]] = []

    def __call__(self, argv):
        self.calls.append(argv)
        code = 0
        out = ""
        if argv[1] == "print":
            code, out = (0, self.print_text) if self.loaded else (113, "")
        elif argv[1] == "bootstrap":
            code = self.bootstrap_code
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
    ok = SearxngMacDaemon.install(
        layout, plist_path=tmp_path / "d.plist", data_dir=tmp_path / "data", run=launchctl
    )
    assert not ok
    verbs = [call[1] for call in launchctl.calls]
    assert verbs.index("bootout") < verbs.index("bootstrap")


def test_install_with_a_bad_layout_changes_nothing(tmp_path):
    launchctl = FakeLaunchctl()
    with pytest.raises(LayoutError):
        SearxngMacDaemon.install(
            Layout(tmp_path / "none"), plist_path=tmp_path / "d.plist", run=launchctl
        )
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
