"""The Python side of the code index.

The Python side of the code index: `ragon-admin code setup`, and the model server stopping
ragon-code's index runs before a load (specs/DREAMFERENCE_RAGON_CODE_INDEX.md §5, §9.2).
The router itself is Rust, tested with `cargo test` in ragon-code-rs/.
"""

import hashlib
import inspect
import io
import os
import shutil
import signal
import subprocess
import sys
import tarfile
import time
from pathlib import Path
from types import SimpleNamespace

import pytest

# Not `setup_module`: pytest would take that name for its module-level setup hook.
from dreamference.cli import code_index_setup as code_setup
from dreamference.cli.code_index_setup import CodeIndexSetup, PinnedTool
from dreamference.vllm_server.vllm_server_manager import VLLMServerManager


def _assert_records(recorded: Path, node: Path) -> None:
    """The link to node, or on a Windows account that may not make one, the same file."""
    if sys.platform == "win32" and not recorded.is_symlink():
        assert recorded.read_bytes() == node.read_bytes()
    else:
        assert str(recorded.readlink()).removeprefix("\\\\?\\") == str(node)


def _archive(member: str, content: bytes) -> bytes:
    buffer = io.BytesIO()
    with tarfile.open(fileobj=buffer, mode="w:gz") as tar:
        info = tarfile.TarInfo(member)
        info.size = len(content)
        tar.addfile(info, io.BytesIO(content))
    return buffer.getvalue()


def test_the_pins_name_every_tool_with_a_sha256():
    expected = {"codebase-memory-mcp", "scip", "scip-go", "scip-java", "scip-dotnet"}
    arm = {tool.name: tool for tool in CodeIndexSetup.pins("aarch64")}
    x64 = {tool.name: tool for tool in CodeIndexSetup.pins("x86_64")}
    assert set(arm) == expected and set(x64) == expected
    assert len(CodeIndexSetup.pins()) == len(expected)
    for pins in (arm, x64):
        for tool in pins.values():
            assert len(tool.sha256) == 64
            assert tool.url.startswith(("https://github.com/", "https://api.nuget.org/")), tool.url
    # linux-arm64 and linux-amd64 builds; scip-clang has no arm64 build and is not pinned.
    assert "arm64" in arm["scip-go"].url and "scip-clang" not in arm
    assert "amd64" in x64["scip-go"].url and "amd64" in x64["codebase-memory-mcp"].url
    assert "amd64" in x64["scip"].url
    assert x64["scip-java"] == arm["scip-java"] and x64["scip-dotnet"] == arm["scip-dotnet"]
    # The scip CLI's arm64 pin is the one the spec records (§3).
    assert arm["scip"].sha256 == "6ab677dc2c4bf2955975d0530766152e45daaa988f9404068d8adecacd0bb24c"
    assert x64["scip"].sha256 == "eeb28ebbff443c01609fb1691809958f3f0c7a8651af689a5bc8560061cd8ab0"


def test_a_tool_installs_only_from_its_pinned_archive(tmp_path, monkeypatch):
    monkeypatch.setattr(code_setup, "INSTALL_DIR", str(tmp_path / "install"))
    archive = _archive("scip", b"#!/bin/sh\necho scip\n")
    good = PinnedTool(
        hashlib.sha256(archive).hexdigest(),
        "scip",
        "0.10.0",
        "https://github.com/x/scip.tar.gz",
        "scip",
    )
    bad = good._replace(sha256="0" * 64)
    downloads = []
    monkeypatch.setattr(
        CodeIndexSetup, "_download", classmethod(lambda cls, url: downloads.append(url) or archive)
    )

    assert CodeIndexSetup.install_tool(bad) is False
    assert not (tmp_path / "install" / "bin" / "scip").exists(), (
        "a mismatched archive was installed"
    )

    assert CodeIndexSetup.install_tool(good) is True
    installed = tmp_path / "install" / "bin" / "scip"
    assert installed.read_bytes() == b"#!/bin/sh\necho scip\n"
    assert os.access(installed, os.X_OK)
    assert CodeIndexSetup.is_installed(good)
    # Installed and stamped: nothing is downloaded again.
    assert CodeIndexSetup.install_tool(good) is True
    assert len(downloads) == 2


@pytest.mark.parametrize(
    "download",
    [
        pytest.param(OSError("network is unreachable"), id="no-download"),
        pytest.param(_archive("README", b"not the tool"), id="no-member"),
        pytest.param(b"not a gzip archive", id="unreadable"),
    ],
)
def test_a_tool_that_cannot_be_had_installs_nothing(download, tmp_path, monkeypatch):
    monkeypatch.setattr(code_setup, "INSTALL_DIR", str(tmp_path / "install"))
    data = b"" if isinstance(download, OSError) else download

    def fetch(cls, url):
        if isinstance(download, OSError):
            raise download
        return download

    url = "https://github.com/x/scip.tar.gz"
    tool = PinnedTool(hashlib.sha256(data).hexdigest(), "scip", "0.10.0", url, "scip")
    monkeypatch.setattr(CodeIndexSetup, "_download", classmethod(fetch))
    assert CodeIndexSetup.install_tool(tool) is False
    bin_dir = tmp_path / "install" / "bin"
    assert not bin_dir.exists() or list(bin_dir.iterdir()) == [], "no binary, no stamp"
    assert not CodeIndexSetup.is_installed(tool)


def test_an_unreadable_dotnet_package_installs_nothing(tmp_path, monkeypatch):
    monkeypatch.setattr(code_setup, "INSTALL_DIR", str(tmp_path / "install"))
    monkeypatch.setattr(code_setup, "INDEXERS_DIR", str(tmp_path / "indexers"))
    package = b"not a zip"
    url = "https://api.nuget.org/x.nupkg"
    tool = PinnedTool(hashlib.sha256(package).hexdigest(), "scip-dotnet", "0.2.14", url, "tools/")
    monkeypatch.setattr(CodeIndexSetup, "_download", classmethod(lambda cls, url: package))
    monkeypatch.setattr(CodeIndexSetup, "dotnet_major", classmethod(lambda cls, dotnet: 9))
    assert CodeIndexSetup.install_tool(tool) is False
    assert not (tmp_path / "indexers" / "scip-dotnet").exists()
    assert not CodeIndexSetup.is_installed(tool)


def test_scip_python_installs_from_the_lockfile_without_scripts(tmp_path, monkeypatch):
    monkeypatch.setattr(code_setup, "INDEXERS_DIR", str(tmp_path / "indexers"))
    node = tmp_path / "node"
    node.write_text("#!/bin/sh\n", encoding="utf-8")
    calls = []
    monkeypatch.setattr(
        code_setup.shutil, "which", lambda name: str(node) if name == "node" else "/usr/bin/npm"
    )
    monkeypatch.setattr(
        code_setup.subprocess,
        "run",
        lambda command, cwd=None, check=False: (
            calls.append((command, cwd)) or subprocess.CompletedProcess(command, 0)
        ),
    )
    assert CodeIndexSetup.install_npm_indexers() is True
    ((command, cwd),) = calls
    assert command[1:3] == ["ci", "--ignore-scripts"]
    assert cwd == str(tmp_path / "indexers")
    assert (tmp_path / "indexers" / "package-lock.json").is_file()
    _assert_records(tmp_path / "indexers" / "node", node)


def test_the_npm_indexers_install_without_the_symlink_privilege(tmp_path, monkeypatch, no_symlinks):
    """Bug #1380: an ordinary Windows account may not make a symbolic link."""
    indexers = tmp_path / "indexers"
    monkeypatch.setattr(code_setup, "INDEXERS_DIR", str(indexers))
    node = tmp_path / "node"
    node.write_bytes(b"node 1")
    monkeypatch.setattr(code_setup.shutil, "which", lambda name: str(node))
    monkeypatch.setattr(
        code_setup.subprocess,
        "run",
        lambda command, **kwargs: subprocess.CompletedProcess(command, 0),
    )
    assert CodeIndexSetup.install_npm_indexers() is True
    assert (indexers / "node").read_bytes() == b"node 1"
    # A second set-up, after an update that put a new file in place, records the new one.
    node.unlink()
    node.write_bytes(b"node 2")
    assert CodeIndexSetup.install_npm_indexers() is True
    assert (indexers / "node").read_bytes() == b"node 2"
    assert not os.path.lexists(indexers / "node.new")


@pytest.mark.skipif(sys.platform != "win32", reason="directory junctions are a Windows thing")
@pytest.mark.usefixtures("followed_junction")
def test_toolchains_are_recorded_without_the_symlink_privilege(tmp_path, monkeypatch, no_symlinks):
    """Bug #1380: a junction needs no privilege, and goes away with its toolchain."""
    indexers = tmp_path / "indexers"
    monkeypatch.setattr(code_setup, "INDEXERS_DIR", str(indexers))
    for release in ("jdk-17", "jdk-21"):
        jdk = tmp_path / release
        (jdk / "bin").mkdir(parents=True)
        (jdk / "bin" / "javac").write_text(release, encoding="utf-8")
        CodeIndexSetup.record_toolchains({"java": str(jdk)})
        assert (indexers / "java" / "bin" / "javac").read_text(encoding="utf-8") == release
    CodeIndexSetup.record_toolchains({})
    assert not os.path.lexists(indexers / "java")
    assert (tmp_path / "jdk-21" / "bin" / "javac").is_file()


@pytest.mark.usefixtures("followed_junction")
def test_a_toolchain_that_cannot_be_opened_is_not_said_to_be_recorded(
    tmp_path, monkeypatch, capsys
):
    """Bug #1489: Windows refuses a program started over ssh a junction an ordinary account made."""
    indexers = tmp_path / "indexers"
    monkeypatch.setattr(code_setup, "INDEXERS_DIR", str(indexers))
    scandir = os.scandir

    def refuse_java(path):
        if Path(path) == indexers / "java":
            raise OSError(22, "Invalid argument", str(path))
        return scandir(path)

    monkeypatch.setattr(code_setup.os, "scandir", refuse_java)
    for name in ("go", "java"):
        (tmp_path / name).mkdir()
    CodeIndexSetup.record_toolchains({n: str(tmp_path / n) for n in ("go", "java")})
    said = capsys.readouterr().out
    assert "Recorded go" in said
    assert "Recorded java" not in said
    assert "java cannot be used from this session" in said
    assert "Invalid argument" in said


def test_no_node_keeps_python_on_the_universal_layer(tmp_path, monkeypatch):
    monkeypatch.setattr(code_setup, "INDEXERS_DIR", str(tmp_path / "indexers"))
    monkeypatch.setattr(code_setup.shutil, "which", lambda name: None)
    assert CodeIndexSetup.install_npm_indexers() is False
    assert not (tmp_path / "indexers").exists()


def test_code_index_setup_install_npm_indexers_reports_a_failed_npm_ci(tmp_path, monkeypatch):
    """A failing `npm ci` reports the failure and leaves no node link behind."""
    monkeypatch.setattr(code_setup, "INDEXERS_DIR", str(tmp_path / "indexers"))
    node = tmp_path / "node"
    node.write_text("#!/bin/sh\n", encoding="utf-8")
    monkeypatch.setattr(
        code_setup.shutil, "which", lambda name: str(node) if name == "node" else "/usr/bin/npm"
    )
    monkeypatch.setattr(
        code_setup.subprocess,
        "run",
        lambda command, **kwargs: subprocess.CompletedProcess(command, 1),
    )
    assert CodeIndexSetup.install_npm_indexers() is False
    assert not (tmp_path / "indexers" / "node").exists()


def test_code_index_setup_install_npm_indexers_removes_a_stale_staging_link(tmp_path, monkeypatch):
    """A `node.new` left by an interrupted run is replaced by the recorded link."""
    monkeypatch.setattr(code_setup, "INDEXERS_DIR", str(tmp_path / "indexers"))
    node = tmp_path / "node"
    node.write_text("#!/bin/sh\n", encoding="utf-8")
    monkeypatch.setattr(
        code_setup.shutil, "which", lambda name: str(node) if name == "node" else "/usr/bin/npm"
    )
    monkeypatch.setattr(
        code_setup.subprocess,
        "run",
        lambda command, **kwargs: subprocess.CompletedProcess(command, 0),
    )
    indexers = tmp_path / "indexers"
    indexers.mkdir()
    Path(indexers / "node.new").symlink_to(tmp_path / "old-node")
    assert CodeIndexSetup.install_npm_indexers() is True
    _assert_records(indexers / "node", node)
    assert not os.path.lexists(indexers / "node.new")


def test_the_npm_lockfile_pins_both_npm_indexers_by_integrity():
    import json

    with Path(code_setup.INDEXERS_SOURCE_DIR, "package-lock.json").open(encoding="utf-8") as handle:
        lock = json.load(handle)
    for name, version in [("scip-python", "0.6.6"), ("scip-typescript", "0.4.0")]:
        entry = lock["packages"][f"node_modules/@sourcegraph/{name}"]
        assert entry["version"] == version and entry["integrity"].startswith("sha512-")
    # `npm ci --ignore-scripts` runs no package script; none of these packages declares one.
    assert not [k for k, v in lock["packages"].items() if v.get("hasInstallScript")]


CHECKOUT = Path(__file__).resolve().parent.parent
PIN_FILES = ("code-index.sha256", "code-index-x86_64.sha256", "package.json", "package-lock.json")


def test_the_pins_are_package_data_not_checkout_files():
    # A release install has the package and nothing beside it (docs/dev/install-modes.md).
    package = Path(code_setup.__file__).resolve().parent
    for name in PIN_FILES:
        path = Path(code_setup.PINS_DIR) / name
        assert path.is_file() and path.is_relative_to(package)


def test_a_release_wheel_carries_the_pins_and_code_setup_reads_them_from_it(tmp_path):
    # As the release builds it (`python -m build`: the sdist, then the wheel from the sdist), from
    # a copy of the package, so the checkout gets no build/ or egg-info. Then the wheel's own
    # code_index_setup, imported with no checkout on the path, reads all five pins.
    import shutil
    import zipfile

    # Building needs setuptools in this interpreter (torch brings it; Python 3.12 has none of its own).
    pytest.importorskip("setuptools")
    source = tmp_path / "source"
    source.mkdir()
    for name in ("setup.py", "pyproject.toml", "README.md"):
        shutil.copy2(CHECKOUT / name, source / name)
    shutil.copytree(
        CHECKOUT / "dreamference",
        source / "dreamference",
        ignore=shutil.ignore_patterns("__pycache__"),
    )
    quiet = {"check": True, "capture_output": True}
    sdist_build = [
        sys.executable,
        "setup.py",
        "-q",
        "sdist",
        "--formats=gztar",
        "-d",
        tmp_path / "dist",
    ]
    subprocess.run(sdist_build, cwd=source, **quiet)
    (sdist,) = (tmp_path / "dist").glob("*.tar.gz")
    with tarfile.open(sdist) as archive:
        archive.extractall(tmp_path / "unpacked", filter="data")
    (unpacked,) = (tmp_path / "unpacked").iterdir()
    build = [sys.executable, "setup.py", "-q", "bdist_wheel", "-d", tmp_path / "wheel"]
    subprocess.run(build, cwd=unpacked, **quiet)
    (wheel,) = (tmp_path / "wheel").glob("*.whl")
    names = zipfile.ZipFile(wheel).namelist()
    for name in PIN_FILES:
        assert f"dreamference/cli/code_index_pins/{name}" in names
    assert "dreamference/advisor/data/windows_pair_manifest.json" in names
    installed = tmp_path / "site-packages"
    zipfile.ZipFile(wheel).extractall(installed)
    probe = (
        "import sys; sys.path.insert(0, sys.argv[1]); from dreamference.cli import code_index_setup as s; "
        "assert s.__file__.startswith(sys.argv[1]), s.__file__; print(len(s.CodeIndexSetup.pins()))"
    )
    result = subprocess.run(
        [sys.executable, "-I", "-c", probe, str(installed)], cwd=tmp_path, **quiet, text=True
    )
    assert result.stdout.strip() == str(len(CodeIndexSetup.pins())) == "5"


def test_a_raw_download_installs_as_the_program_itself(tmp_path, monkeypatch):
    monkeypatch.setattr(code_setup, "INSTALL_DIR", str(tmp_path / "install"))
    launcher = b'#!/usr/bin/env sh\nexec java -jar "$0"\nPK...'
    tool = PinnedTool(
        hashlib.sha256(launcher).hexdigest(),
        "scip-java",
        "0.13.1",
        "https://github.com/x/scip-java",
        "-",
    )
    monkeypatch.setattr(CodeIndexSetup, "_download", classmethod(lambda cls, url: launcher))
    assert CodeIndexSetup.install_tool(tool) is True
    installed = tmp_path / "install" / "bin" / "scip-java"
    assert installed.read_bytes() == launcher and os.access(installed, os.X_OK)
    assert CodeIndexSetup.install_tool(tool._replace(sha256="0" * 64)) is False


def _nupkg(frameworks) -> bytes:
    import zipfile

    buffer = io.BytesIO()
    with zipfile.ZipFile(buffer, "w") as package:
        for framework in frameworks:
            package.writestr(f"tools/net{framework}.0/any/scip-dotnet.dll", f"net{framework}")
            package.writestr(f"tools/net{framework}.0/any/Google.Protobuf.dll", "x")
        package.writestr("scip-dotnet.nuspec", "<package/>")
    return buffer.getvalue()


def test_scip_dotnet_unpacks_the_build_for_the_recorded_sdk(tmp_path, monkeypatch):
    monkeypatch.setattr(code_setup, "INSTALL_DIR", str(tmp_path / "install"))
    monkeypatch.setattr(code_setup, "INDEXERS_DIR", str(tmp_path / "indexers"))
    package = _nupkg([6, 8, 10])
    tool = PinnedTool(
        hashlib.sha256(package).hexdigest(),
        "scip-dotnet",
        "0.2.14",
        "https://api.nuget.org/x.nupkg",
        "tools/",
    )
    monkeypatch.setattr(CodeIndexSetup, "_download", classmethod(lambda cls, url: package))
    # An SDK 9: the newest build it runs is net8.0.
    monkeypatch.setattr(CodeIndexSetup, "dotnet_major", classmethod(lambda cls, dotnet: 9))
    assert CodeIndexSetup.install_tool(tool) is True
    dll = tmp_path / "indexers" / "scip-dotnet" / "scip-dotnet.dll"
    assert dll.read_text(encoding="utf-8") == "net8"
    assert (tmp_path / "indexers" / "scip-dotnet" / "Google.Protobuf.dll").is_file()
    assert CodeIndexSetup.is_installed(tool)
    # An SDK older than every build in the package installs nothing.
    monkeypatch.setattr(CodeIndexSetup, "dotnet_major", classmethod(lambda cls, dotnet: 5))
    (tmp_path / "install" / "bin" / ".scip-dotnet.sha256").unlink()
    assert CodeIndexSetup.install_tool(tool) is False


def test_toolchains_are_found_once_and_only_when_new_enough(tmp_path, monkeypatch):
    goroot = tmp_path / "go"
    (goroot / "bin").mkdir(parents=True)
    (goroot / "bin" / "go").write_text("", encoding="utf-8")
    jdk = tmp_path / "jdk"
    (jdk / "bin").mkdir(parents=True)
    (jdk / "bin" / "javac").write_text("", encoding="utf-8")
    sdk = tmp_path / "dotnet"
    sdk.mkdir()
    (sdk / "dotnet").write_text("", encoding="utf-8")
    which = {"go": str(goroot / "bin" / "go"), "dotnet": str(sdk / "dotnet")}
    monkeypatch.setattr(code_setup.shutil, "which", lambda name: which.get(name))
    monkeypatch.setenv("JAVA_HOME", str(jdk))
    answers = {
        "env": f"{goroot}\n",
        "-version": "javac 21.0.4\n",
        "--list-sdks": "8.0.404 [/x]\n9.0.101 [/x]\n",
    }
    monkeypatch.setattr(
        CodeIndexSetup, "_version_of", classmethod(lambda cls, command: answers.get(command[1]))
    )
    found = CodeIndexSetup.find_toolchains()
    assert found == {"go": str(goroot), "java": str(jdk), "dotnet": str(sdk)}
    # A Java 8 compiler cannot run scip-java (Java 17 bytecode); a .NET 7 SDK is unsupported.
    answers.update({"-version": "javac 1.8.0_492\n", "--list-sdks": "7.0.410 [/x]\n"})
    assert CodeIndexSetup.find_toolchains() == {"go": str(goroot)}

    monkeypatch.setattr(code_setup, "INDEXERS_DIR", str(tmp_path / "indexers"))
    CodeIndexSetup.record_toolchains({"go": str(goroot), "java": str(jdk)})
    assert str(Path(tmp_path / "indexers" / "go").readlink()).removeprefix("\\\\?\\") == str(goroot)
    # A toolchain no longer found loses its link, so ragon-code never runs a stale path.
    CodeIndexSetup.record_toolchains({"go": str(goroot)})
    assert not os.path.lexists(tmp_path / "indexers" / "java")


def test_maven_and_gradle_are_recorded_by_their_homes(tmp_path, monkeypatch):
    # scip-java runs `mvn` or `gradle`. One installed under the home directory is neither on the
    # indexing sandbox's PATH nor visible in it, so setup records where it really lives.
    maven = tmp_path / "sdk" / "maven-3.9.9"
    (maven / "bin").mkdir(parents=True)
    (maven / "bin" / "mvn").write_text("", encoding="utf-8")
    links = tmp_path / "links"
    links.mkdir()
    Path(links / "mvn").symlink_to(maven / "bin" / "mvn")
    # A `gradle` that is a lone script, with no home around it, is not recorded.
    (links / "gradle").write_text("", encoding="utf-8")
    which = {"mvn": str(links / "mvn"), "gradle": str(links / "gradle")}
    monkeypatch.setattr(code_setup.shutil, "which", lambda name: which.get(name))
    monkeypatch.delenv("JAVA_HOME", raising=False)
    assert CodeIndexSetup.find_toolchains() == {"maven": str(maven)}

    monkeypatch.setattr(code_setup, "INDEXERS_DIR", str(tmp_path / "indexers"))
    CodeIndexSetup.record_toolchains({"maven": str(maven)})
    assert str(Path(tmp_path / "indexers" / "maven").readlink()).removeprefix("\\\\?\\") == str(
        maven
    )
    CodeIndexSetup.record_toolchains({})
    assert not os.path.lexists(tmp_path / "indexers" / "maven")


def test_code_index_setup_record_toolchains_replaces_a_stale_staging_link(tmp_path, monkeypatch):
    # A staging link left by an interrupted run is removed, so the new link still lands.
    indexers = tmp_path / "indexers"
    indexers.mkdir()
    monkeypatch.setattr(code_setup, "INDEXERS_DIR", str(indexers))
    old, new = tmp_path / "old-go", tmp_path / "new-go"
    Path(indexers / "go.new").symlink_to(old)
    CodeIndexSetup.record_toolchains({"go": str(new)})
    assert str(Path(indexers / "go").readlink()).removeprefix("\\\\?\\") == str(new)
    assert not os.path.lexists(indexers / "go.new")


def _fake_result(stdout, stderr, returncode):
    return subprocess.CompletedProcess(["fake"], returncode, stdout=stdout, stderr=stderr)


def test_code_index_setup_version_of_joins_stdout_and_stderr(monkeypatch):
    monkeypatch.setattr(
        code_setup.subprocess,
        "run",
        lambda command, **kwargs: _fake_result("go1.23\n", "warn", 0),
    )
    assert CodeIndexSetup._version_of(["go", "version"]) == "go1.23\nwarn"


def test_code_index_setup_version_of_treats_a_failed_command_as_missing(monkeypatch):
    monkeypatch.setattr(
        code_setup.subprocess,
        "run",
        lambda command, **kwargs: _fake_result("out", "err", 1),
    )
    assert CodeIndexSetup._version_of(["go", "version"]) is None


def test_code_index_setup_version_of_reports_unrunnable_commands_as_missing(monkeypatch):
    def explode(command, **kwargs):
        raise FileNotFoundError(command)

    monkeypatch.setattr(code_setup.subprocess, "run", explode)
    assert CodeIndexSetup._version_of(["go", "version"]) is None
    monkeypatch.setattr(
        code_setup.subprocess,
        "run",
        lambda command, **kwargs: (_ for _ in ()).throw(subprocess.TimeoutExpired(command, 60)),
    )
    assert CodeIndexSetup._version_of(["go", "version"]) is None


def test_indexers_without_their_toolchain_are_skipped_not_failed(tmp_path, monkeypatch):
    # The toolchain rule is under test here, on every host: take the host for one that indexes.
    monkeypatch.setattr(code_setup, "LINUX_PLATFORM", sys.platform)
    monkeypatch.setattr(code_setup, "INSTALL_DIR", str(tmp_path / "install"))
    monkeypatch.setattr(code_setup, "INDEXERS_DIR", str(tmp_path / "indexers"))
    monkeypatch.setattr(CodeIndexSetup, "find_toolchains", classmethod(lambda cls: {}))
    installed = []
    monkeypatch.setattr(
        CodeIndexSetup,
        "install_tool",
        classmethod(lambda cls, tool: installed.append(tool.name) or True),
    )
    monkeypatch.setattr(CodeIndexSetup, "install_npm_indexers", classmethod(lambda cls: True))
    assert CodeIndexSetup.install() is True
    assert installed == ["codebase-memory-mcp", "scip"]


def test_the_admin_command_dispatches_setup(monkeypatch):
    from dreamference.cli.dreamference_cli_controller import main

    monkeypatch.setattr(CodeIndexSetup, "install", classmethod(lambda cls: True))
    monkeypatch.setattr(sys, "argv", ["ragon-admin", "code", "setup"])
    with pytest.raises(SystemExit) as exit_info:
        main()
    assert exit_info.value.code == 0


def test_server_start_stops_index_runs_before_its_pre_flight():
    # An indexer holding memory would make check_host_safety()'s view of free memory wrong.
    source = inspect.getsource(VLLMServerManager.start_server)
    assert source.index("self._stop_index_scopes()") < source.index("self.check_host_safety()")


def test_stopping_index_runs_asks_the_user_systemd(monkeypatch):
    from conftest import REAL_STOP_INDEX_SCOPES

    monkeypatch.setattr(VLLMServerManager, "_stop_index_scopes", REAL_STOP_INDEX_SCOPES)
    calls = []
    monkeypatch.setattr(
        "dreamference.vllm_server.vllm_server_manager.subprocess.run",
        lambda command, **kwargs: calls.append(command) or subprocess.CompletedProcess(command, 0),
    )
    VLLMServerManager._stop_index_scopes()
    assert calls == [["systemctl", "--user", "stop", "ragon-index-*"]]
    # No systemd at all (a container): nothing to stop, and no error.
    monkeypatch.setattr(
        "dreamference.vllm_server.vllm_server_manager.subprocess.run",
        lambda command, **kwargs: (_ for _ in ()).throw(FileNotFoundError("systemctl")),
    )
    VLLMServerManager._stop_index_scopes()


def test_tests_cannot_reach_the_user_systemd():
    with pytest.raises(AssertionError, match="real systemd command"):
        subprocess.run(["systemctl", "--user", "stop", "ragon-index-*"])
    with pytest.raises(AssertionError, match="real systemd command"):
        subprocess.run(["systemd-run", "--user", "--scope", "true"])


def test_only_two_test_files_may_start_a_user_manager_of_their_own():
    import conftest

    def asked(name, argv):
        request = SimpleNamespace(node=SimpleNamespace(path=Path(name)))
        return conftest._throwaway_user_manager(request, argv)

    own = [
        *("systemd-run", "--user", "--scope", "--quiet", "--property=Delegate=yes", "env"),
        *("XDG_RUNTIME_DIR=/tmp/rws-ab12_x", "SYSTEMD_UNIT_PATH=/t/home/.config/user:/t/stock"),
        *("/usr/lib/systemd/systemd", "--user", "--unit=basic.target", "--log-target=console"),
    ]
    file = "test_web_user_service.py"
    assert asked(file, own)
    assert asked("test_code_index_scope.py", own)
    assert not asked("test_other.py", own)
    assert not asked(file, [*own, "extra"])
    assert not asked(file, [*own[:6], "XDG_RUNTIME_DIR=/run/user/1000", *own[7:]])
    assert not asked(file, [*own[:8], "/bin/sh", *own[9:]])
    assert not asked(file, " ".join(own))
    assert not asked(file, ["systemctl", "--user", "stop", "ragon-index-*"])


def test_a_test_may_stop_index_scopes_only_in_a_user_manager_of_its_own(monkeypatch):
    import conftest

    def asked(name, argv, env):
        request = SimpleNamespace(node=SimpleNamespace(path=Path(name)))
        return conftest._stops_own_index_scopes(request, argv, env)

    file = "test_code_index_scope.py"
    stop = ["systemctl", "--user", "stop", "ragon-index-*"]
    own = {"XDG_RUNTIME_DIR": "/tmp/rws-ab12_x"}
    assert asked(file, stop, own)
    assert not asked("test_code_index.py", stop, own)
    assert not asked(file, [*stop[:3], "ragon-web.service"], own)
    assert not asked(file, " ".join(stop), own)
    assert not asked(file, stop, {})
    assert not asked(file, stop, {"XDG_RUNTIME_DIR": "/run/user/1000"})
    assert not asked(file, stop, {**own, "DBUS_SESSION_BUS_ADDRESS": "unix:path=/run/user/1/bus"})
    # Without an environment of its own the command gets the test's.
    monkeypatch.setenv("XDG_RUNTIME_DIR", "/run/user/1000")
    assert not asked(file, stop, None)


def _setup_fixture_indexer(tmp_path, monkeypatch):
    from dreamference.cli.dreamference_cli_controller import main

    worker = b"""#!/usr/bin/python3
import ast
import fcntl
import json
import os
import signal
import sys
from pathlib import Path

assert sys.argv[1:4] == ["cli", "--quiet", "index_repository"]
source = Path(json.loads(sys.argv[4])["repo_path"]) / "sample.py"
cache = Path(os.environ["CBM_CACHE_DIR"])
with (cache / "worker.lock").open("w") as lock:
    fcntl.flock(lock, fcntl.LOCK_EX)
    symbols = [node.name for node in ast.parse(source.read_text()).body]
    (cache / "ready").write_text("\\n".join(symbols))
    (cache / "ready").replace(cache / "symbols")
    signal.pause()
"""
    name = "codebase-memory-mcp"
    bundle = _archive(name, worker)
    pin = PinnedTool(hashlib.sha256(bundle).hexdigest(), name, "fixture", "fixture", name)
    monkeypatch.setattr(code_setup, "INSTALL_DIR", str(tmp_path / "install"))
    monkeypatch.setattr(code_setup, "INDEXERS_DIR", str(tmp_path / "indexers"))
    monkeypatch.setattr(CodeIndexSetup, "pins", classmethod(lambda cls: [pin]))
    monkeypatch.setattr(CodeIndexSetup, "_download", classmethod(lambda cls, url: bundle))
    monkeypatch.setattr(CodeIndexSetup, "find_toolchains", classmethod(lambda cls: {}))
    monkeypatch.setattr(CodeIndexSetup, "install_npm_indexers", classmethod(lambda cls: True))
    monkeypatch.setattr(sys, "argv", ["ragon-admin", "code", "setup"])
    with pytest.raises(SystemExit) as setup_exit:
        main()
    assert setup_exit.value.code == 0
    assert CodeIndexSetup.is_installed(pin)


def _index_process_env(tmp_path, cache):
    shims = tmp_path / "shims"
    shims.mkdir()
    scopes = tmp_path / "scopes"
    scopes.mkdir()
    # The router starts its real sandbox command. The scope shim records the PID that execs it.
    commands = {
        "systemd-run": """for arg do
    case "$arg" in --unit=*) unit=${arg#--unit=};; esac
    shift
    [ "$arg" != "--" ] || break
done
printf '%s\\n' "$$" > "$TEST_INDEX_SCOPES/$unit.scope"
exec "$@"
""",
        "systemctl": 'case "$2" in show-environment|set-property) exit 0;; *) exit 1;; esac\n',
        "docker": "exit 0\n",
    }
    for name, script in commands.items():
        path = shims / name
        path.write_text("#!/bin/sh\n" + script)
        path.chmod(0o755)
    return {
        "PATH": f"{shims}:/usr/bin:/bin",
        "HOME": os.environ["HOME"],
        "XDG_RUNTIME_DIR": str(tmp_path / "runtime"),
        "RAGON_CODE_TOOLS_DIR": CodeIndexSetup.bin_dir(),
        "RAGON_CODE_INDEXERS_DIR": str(tmp_path / "indexers"),
        "RAGON_CODE_SCRATCH_DIR": str(tmp_path / "scratch"),
        "DREAMFERENCE_VLLM_HOST": "http://localhost:0",
        "CBM_CACHE_DIR": str(cache),
        "TEST_INDEX_SCOPES": str(scopes),
    }


def _wait_for_fixture_index(index, indexed, log):
    startup_deadline = time.monotonic() + 10
    while not indexed.exists() and index.poll() is None and time.monotonic() < startup_deadline:
        time.sleep(0.02)
    assert indexed.exists(), log.read_text()
    assert indexed.read_text() == "indexed_symbol"
    assert index.poll() is None


def test_model_load_stops_a_running_code_index(tmp_path, monkeypatch):
    """Run the release router and check that its indexer exits before model preflight."""
    binary = os.environ.get("RAGON_TEST_CODE_BINARY")
    if not binary:
        pytest.skip("set RAGON_TEST_CODE_BINARY to the ragon-code binary built from this checkout")

    import fcntl

    from conftest import REAL_STOP_INDEX_SCOPES

    from dreamference.hardware.hardware_manager import HardwareManager

    repo = tmp_path / "repo"
    repo.mkdir()
    (repo / "sample.py").write_text("def indexed_symbol(): pass\n")
    router = tmp_path / "ragon-code"
    shutil.copy2(binary, router)
    cache = tmp_path / "cache"
    indexed = cache / "symbols"
    _setup_fixture_indexer(tmp_path, monkeypatch)
    env = _index_process_env(tmp_path, cache)

    manager = VLLMServerManager()
    monkeypatch.setattr(manager, "is_docker_available", lambda: True)
    monkeypatch.setattr(manager, "ensure_docker_image", lambda image: True)
    monkeypatch.setattr(
        HardwareManager, "detect_gb10_hardware", lambda: SimpleNamespace(is_gb10=True)
    )
    monkeypatch.setattr(VLLMServerManager, "_stop_index_scopes", REAL_STOP_INDEX_SCOPES)

    class PreflightReachedError(Exception):
        """End the fake load before it can touch host hardware or start a model."""

    def stop_scope(command, **kwargs):
        assert command[:3] == ["systemctl", "--user", "stop"]
        for scope in Path(env["TEST_INDEX_SCOPES"]).glob(command[3]):
            os.kill(int(scope.read_text()), signal.SIGTERM)
        return subprocess.CompletedProcess(command, 0)

    def preflight():
        remaining = max(0, deadline - time.monotonic())
        try:
            assert index.wait(timeout=remaining) == 0, log.read_text()
        except subprocess.TimeoutExpired:
            pytest.fail("the running code index did not stop within 5 seconds of model load")
        with (cache / "worker.lock").open() as lock:
            fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        assert "deferred: stopped" in log.read_text()
        raise PreflightReachedError

    log = tmp_path / "router.log"
    with (
        log.open("w") as output,
        subprocess.Popen(
            [str(router), "index", "--wait"],
            cwd=repo,
            env=env,
            stdout=output,
            stderr=subprocess.STDOUT,
            start_new_session=True,
        ) as index,
    ):
        try:
            _wait_for_fixture_index(index, indexed, log)

            monkeypatch.setattr(subprocess, "run", stop_scope)
            monkeypatch.setattr(manager, "check_host_safety", preflight)
            deadline = time.monotonic() + 5
            with pytest.raises(PreflightReachedError):
                manager.start_server(model="fixture", docker_image="fixture")
        finally:
            if index.poll() is None:
                os.killpg(index.pid, signal.SIGKILL)
                index.wait(timeout=5)


@pytest.mark.parametrize("target_platform", ["win32", "darwin"])
def test_code_setup_refuses_non_linux(target_platform, tmp_path, monkeypatch, capsys):
    monkeypatch.setattr(sys, "platform", target_platform)
    monkeypatch.setattr(code_setup, "INDEXERS_DIR", str(tmp_path / "indexers"))
    monkeypatch.setattr(CodeIndexSetup, "find_toolchains", classmethod(lambda cls: {}))
    monkeypatch.setattr(CodeIndexSetup, "pins", classmethod(lambda cls: []))
    monkeypatch.setattr(CodeIndexSetup, "install_npm_indexers", classmethod(lambda cls: True))

    assert CodeIndexSetup.install() is False
    assert "the index is built on Linux nodes only for now" in capsys.readouterr().out
    assert not (tmp_path / "indexers").exists()
