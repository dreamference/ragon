"""0.9.11 changes in the branded builder and the OpenHands runner that had no test.

The Windows and macOS spellings of the host target, the long-path prefix, archive members Windows
cannot link, the V8 manifest lookup, the extra binaries per platform and the console script name.
"""

from __future__ import annotations

import platform
import stat
import sys
import tarfile
from pathlib import Path, PureWindowsPath
from types import SimpleNamespace
from unittest.mock import MagicMock

import pytest

from dreamference.runner import codex_branded_builder as cbb
from dreamference.runner import openhands_runner as ohr
from dreamference.runner.codex_branded_builder import CodexBrandedBuilder as Builder


@pytest.mark.parametrize(
    ("system", "machine", "expected"),
    [
        ("Windows", "AMD64", "x86_64-pc-windows-msvc"),
        ("Windows", "ARM64", "aarch64-pc-windows-msvc"),
        ("Darwin", "arm64", "aarch64-apple-darwin"),
        ("Linux", "x86_64", "x86_64-unknown-linux-gnu"),
    ],
)
def test_host_target_follows_platform_system(monkeypatch, system, machine, expected):
    monkeypatch.setattr(platform, "system", lambda: system)
    monkeypatch.setattr(platform, "machine", lambda: machine)
    # The `os.name` spelling must not decide when the system name is known.
    monkeypatch.setattr(cbb, "IS_WINDOWS", system != "Windows")
    assert Builder.host_target() == expected


def test_host_target_falls_back_to_os_name_without_a_system_name(monkeypatch):
    monkeypatch.setattr(platform, "system", lambda: "")
    monkeypatch.setattr(platform, "machine", lambda: "AMD64")
    monkeypatch.setattr(cbb, "IS_WINDOWS", True)
    assert Builder.host_target() == "x86_64-pc-windows-msvc"
    monkeypatch.setattr(cbb, "IS_WINDOWS", False)
    assert Builder.host_target() == "x86_64-unknown-linux-gnu"


def test_long_path_is_untouched_off_windows(monkeypatch, tmp_path):
    monkeypatch.setattr(cbb, "os", SimpleNamespace(name="posix"))
    assert Builder._long_path(str(tmp_path)) == str(tmp_path)


def test_long_path_adds_the_prefix_once_on_windows(monkeypatch, tmp_path):
    monkeypatch.setattr(cbb, "os", SimpleNamespace(name="nt"))
    prefixed = Builder._long_path(str(tmp_path))
    assert prefixed == "\\\\?\\" + str(tmp_path.resolve())
    assert Builder._long_path(prefixed) == prefixed


def _member(kind: str) -> MagicMock:
    member = MagicMock()
    member.issym.return_value = kind == "sym"
    member.islnk.return_value = kind == "hard"
    return member


@pytest.mark.parametrize("kind", ["sym", "hard"])
def test_extract_member_skips_links_on_windows(monkeypatch, kind):
    monkeypatch.setattr(cbb, "IS_WINDOWS", True)
    archive = MagicMock()
    Builder._extract_member(archive, _member(kind), "/dest")
    archive.extract.assert_not_called()


@pytest.mark.parametrize("kind", ["file", "sym"])
def test_extract_member_extracts_everything_else(monkeypatch, kind):
    monkeypatch.setattr(cbb, "IS_WINDOWS", kind == "file")
    monkeypatch.setattr(cbb, "os", SimpleNamespace(name="posix"))
    archive = MagicMock()
    member = _member(kind)
    Builder._extract_member(archive, member, "/dest")
    archive.extract.assert_called_once_with(member, "/dest", filter="fully_trusted")


def test_extract_member_really_unpacks_a_file(tmp_path):
    source = tmp_path / "a.txt"
    source.write_text("x")
    tar_path = tmp_path / "a.tar"
    with tarfile.open(tar_path, "w") as out:
        out.add(source, arcname="a.txt")
    dest = tmp_path / "out"
    dest.mkdir()
    with tarfile.open(tar_path) as archive:
        for member in archive:
            Builder._extract_member(archive, member, str(dest))
    assert (dest / "a.txt").read_text() == "x"


def test_trusted_v8_digest_finds_the_pinned_file_and_ignores_blank_lines():
    manifest = "aaa  one.sha256\n\n   \nbbb  two.sha256\n"
    assert Builder._trusted_v8_digest(manifest, "two.sha256") == "bbb"
    assert Builder._trusted_v8_digest(manifest, "three.sha256") is None
    assert Builder._trusted_v8_digest("", "one.sha256") is None


def test_keep_source_directories_drops_only_cargo_target_and_sorts():
    assert Builder._keep_source_directories(["src", "target", "benches", "targets"]) == [
        "benches",
        "src",
        "targets",
    ]


def test_source_listing_ignores_a_local_build_output(tmp_path):
    (tmp_path / "src").mkdir()
    (tmp_path / "src" / "lib.rs").write_text("")
    (tmp_path / "target" / "debug").mkdir(parents=True)
    (tmp_path / "target" / "debug" / "junk.rs").write_text("")
    (tmp_path / "Cargo.toml").write_text("")
    found = [Path(p).name for p in Builder.crate_files(str(tmp_path))]
    assert "junk.rs" not in found
    assert {"lib.rs", "Cargo.toml"} <= set(found)


def _extras(monkeypatch, *, signal, delegate, windows, target, **more):
    monkeypatch.setattr(cbb, "BUILDS_SIGNAL", signal)
    monkeypatch.setattr(cbb, "BUILDS_DELEGATE", delegate)
    monkeypatch.setattr(cbb, "IS_WINDOWS", windows)
    monkeypatch.setattr(cbb, "BUILDS_MONITOR", more.get("monitor", False))
    monkeypatch.setattr(cbb, "BUILDS_RESCUE", more.get("rescue", False))
    monkeypatch.setattr(cbb, "BUILDS_WATCHDOG", more.get("watchdog", False))
    monkeypatch.setattr(cbb, "BUILDS_EXPORT", False)
    monkeypatch.setattr(cbb, "BUILDS_NAME", more.get("name", False))
    monkeypatch.setattr(Builder, "host_target", classmethod(lambda cls: target))
    command: list[str] = []
    names: list[tuple[str, str]] = []
    env: dict = {}
    Builder._add_extra_binaries(command, names, env)
    return command, names, env


def test_extra_binaries_none_on_a_platform_that_builds_neither(monkeypatch):
    assert _extras(monkeypatch, signal=False, delegate=False, windows=False, target="x") == (
        [],
        [],
        {},
    )


def test_extra_binaries_signal_and_delegate(monkeypatch):
    command, names, env = _extras(
        monkeypatch, signal=True, delegate=True, windows=False, target="x86_64-unknown-linux-gnu"
    )
    assert command == [
        "-p", cbb.SIGNAL_PACKAGE, "--bin", cbb.SIGNAL_BIN_NAME,
        "-p", cbb.DELEGATE_PACKAGE, "--bin", cbb.DELEGATE_BIN_NAME,
    ]  # fmt: skip
    assert names == [
        (cbb.SIGNAL_BIN_NAME, cbb.SIGNAL_BIN_NAME),
        (cbb.DELEGATE_BIN_NAME, cbb.DELEGATE_BIN_NAME),
    ]
    assert env == {}


@pytest.mark.parametrize(
    ("target", "flag"),
    [("x86_64-pc-windows-msvc", True), ("aarch64-pc-windows-msvc", False)],
)
def test_extra_binaries_windows_helpers_and_sqlite_flag(monkeypatch, target, flag):
    command, names, env = _extras(
        monkeypatch, signal=False, delegate=False, windows=True, target=target
    )
    assert command[:2] == ["-p", cbb.WINDOWS_SANDBOX_PACKAGE]
    for helper in cbb.WINDOWS_SANDBOX_HELPERS:
        assert command[command.index(helper) - 1] == "--bin"
        assert (helper, helper) in names
    assert ("LIBSQLITE3_FLAGS" in env) is flag


def test_console_script_path_uses_the_exe_suffix(monkeypatch, tmp_path):
    script = tmp_path / "ragon-admin.exe"
    script.write_text("")
    script.chmod(script.stat().st_mode | stat.S_IXUSR)
    monkeypatch.setattr(sys, "executable", str(tmp_path / "python"))
    monkeypatch.setattr(cbb, "EXE_SUFFIX", ".exe")
    assert Builder.console_script_path("ragon-admin") == str(script)
    monkeypatch.setattr(cbb, "EXE_SUFFIX", "")
    assert Builder.console_script_path("ragon-admin") is None


@pytest.fixture
def runner(monkeypatch):
    for name in ("VLLMServerManager", "VLLMReadinessWaiter", "OpenHandsInstaller"):
        monkeypatch.setattr(ohr, name, MagicMock())
    sub = MagicMock()
    sub.call.return_value = 0
    monkeypatch.setattr(ohr, "subprocess", sub)
    ohr.VLLMServerManager.return_value.check_health.return_value = True
    ohr.OpenHandsInstaller.is_docker_available.return_value = True
    ohr.VLLMReadinessWaiter.served_model.return_value = "m"
    config = SimpleNamespace(vllm_host="http://node-a.example.invalid:8000", model="m")
    return ohr.OpenHandsRunner(config), sub


def test_windows_drive_colon_is_not_a_docker_separator(monkeypatch, runner, capsys):
    session, sub = runner
    monkeypatch.setattr(ohr.Path, "cwd", classmethod(lambda cls: PureWindowsPath("C:\\work\\a")))
    assert session.run_session() == 0
    sub.call.assert_called_once()
    assert "cannot mount" not in capsys.readouterr().out


def test_colon_after_a_windows_drive_is_still_refused(monkeypatch, runner, capsys):
    session, sub = runner
    monkeypatch.setattr(ohr.Path, "cwd", classmethod(lambda cls: PureWindowsPath("C:\\work\\a:b")))
    assert session.run_session() == 1
    assert "cannot mount" in capsys.readouterr().out
    sub.call.assert_not_called()


def test_posix_cwd_has_no_drive_so_any_colon_is_refused(monkeypatch, runner):
    session, sub = runner
    monkeypatch.setattr(ohr.Path, "cwd", classmethod(lambda cls: Path("/a:b")))
    assert session.run_session() == 1
    sub.call.assert_not_called()


def test_extra_binaries_rescue(monkeypatch):
    command, names, _ = _extras(
        monkeypatch, signal=False, delegate=False, windows=False, target="x", rescue=True
    )
    assert command == ["-p", cbb.RESCUE_PACKAGE, "--bin", cbb.RESCUE_BIN_NAME]
    assert names == [(cbb.RESCUE_BIN_NAME, cbb.RESCUE_BIN_NAME)]


def test_extra_binaries_watchdog(monkeypatch):
    command, names, _ = _extras(
        monkeypatch, signal=False, delegate=False, windows=False, target="x", watchdog=True
    )
    assert command == ["-p", cbb.WATCHDOG_PACKAGE, "--bin", cbb.WATCHDOG_BIN_NAME]
    assert names == [(cbb.WATCHDOG_BIN_NAME, cbb.WATCHDOG_BIN_NAME)]


def test_extra_binaries_node_monitor_on_linux_only(monkeypatch):
    command, names, _ = _extras(
        monkeypatch, signal=False, delegate=False, windows=False, target="x", monitor=True
    )
    assert command == ["-p", cbb.MONITOR_PACKAGE, "--bin", cbb.MONITOR_BIN_NAME]
    assert names == [(cbb.MONITOR_BIN_NAME, cbb.MONITOR_BIN_NAME)]
