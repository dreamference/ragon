"""Codex's own tests run on Ragon's patched export, never the submodule, minus a reasoned skip list."""

import builtins
import contextlib
import errno
import io
import os
import pathlib
import re
import shutil
import subprocess
import sys
import tarfile
import tempfile
import tomllib
from types import SimpleNamespace
from unittest.mock import patch

import pytest
from conftest import write_python_standin

from dreamference.runner import codex_branded_builder as builder_module
from dreamference.runner import codex_test_runner as runner_module
from dreamference.runner.codex_branded_builder import CODEX_SUBMODULE_DIR, DOWNLOAD_TIMEOUT_SECONDS
from dreamference.runner.codex_test_runner import CodexTestRunner

SUBMODULE_PRESENT = pathlib.Path(CODEX_SUBMODULE_DIR, "codex-rs").is_dir()


@pytest.fixture(autouse=True)
def outside_seatbelt(monkeypatch):
    """`run()` refuses to start inside Seatbelt, where an agent on a Mac may run these tests."""
    monkeypatch.delenv("CODEX_SANDBOX", raising=False)


def _workspace_packages() -> dict:
    """Maps each Codex workspace package name to its directory, read from the submodule's manifests."""
    packages = {}
    for manifest in map(str, pathlib.Path(CODEX_SUBMODULE_DIR, "codex-rs").rglob("Cargo.toml")):
        with pathlib.Path(manifest).open(encoding="utf-8") as handle:
            match = re.search(r'^\[package\]\s*\nname = "([^"]+)"', handle.read(), re.M)
        if match:
            packages[match.group(1)] = str(pathlib.Path(manifest).parent)
    return packages


def test_every_skip_carries_a_reason():
    skips = CodexTestRunner.load_skips()
    entries = [entry for kind in skips.values() for entry in kind]
    assert entries
    assert all(len(entry["reason"].strip()) > 20 for entry in entries)


@pytest.mark.skipif(not SUBMODULE_PRESENT, reason="codex submodule not checked out")
def test_every_skipped_package_and_target_exists_in_the_pinned_codex():
    # A skip that names nothing would silently stop applying after a rename upstream.
    packages = _workspace_packages()
    skips = CodexTestRunner.load_skips()
    for entry in skips["package"]:
        assert entry["name"] in packages
    for entry in skips["target"]:
        assert pathlib.Path(
            os.fspath(pathlib.Path(packages[entry["package"]], "tests", f"{entry['test']}.rs"))
        ).is_file()


def test_every_ragon_test_program_with_a_main_of_its_own_answers_nextests_listing():
    """One that runs its tests when asked for their names ends the run for the whole workspace (#5089)."""
    crates = pathlib.Path(CODEX_SUBMODULE_DIR).parent / "ragon-rs"
    found, silent = 0, []
    for manifest in [crates / "Cargo.toml", *crates.glob("*/Cargo.toml")]:
        for target in tomllib.loads(manifest.read_text(encoding="utf-8")).get("test", []):
            # The run turns on no optional feature, so a target that needs one is never listed.
            if target.get("harness", True) or target.get("required-features"):
                continue
            found += 1
            path = manifest.parent / target.get("path", f"tests/{target['name']}.rs")
            source = path.read_text(encoding="utf-8")
            if "own_main::run(" not in source and '"--list"' not in source:
                silent.append(str(path.relative_to(crates)))
    assert found
    assert not silent, f"use tests/support/own_main.rs in {silent}"


def test_a_skip_without_a_reason_is_refused(tmp_path):
    path = tmp_path / "skips.toml"
    path.write_text('[[test]]\nfilter = "test(=x)"\n', encoding="utf-8")
    with pytest.raises(ValueError, match="reason"):
        CodexTestRunner.load_skips(str(path))


def test_the_filterset_narrows_to_the_callers_filter_and_leaves_the_skips_out():
    skips = {
        "test": [{"filter": "test(=a)", "reason": "r"}, {"filter": "package(b)", "reason": "r"}]
    }
    assert CodexTestRunner.filterset(skips) == "not ((test(=a)) | (package(b)))"
    assert (
        CodexTestRunner.filterset(skips, "package(c)")
        == "(package(c)) & not ((test(=a)) | (package(b)))"
    )
    assert CodexTestRunner.filterset({"test": []}) is None


def test_binaries_are_built_first_and_a_package_with_a_skipped_target_runs_on_its_own():
    skips = {
        "package": [{"name": "codex-voice-host", "reason": "r"}],
        "target": [{"package": "codex-code-mode-host", "test": "stdio", "reason": "r"}],
        "test": [],
    }
    with patch.object(CodexTestRunner, "test_targets", return_value=["grpc", "stdio", "grpc_tcp"]):
        commands = CodexTestRunner.commands(skips, "/x/codex-rs", {}, None, 8)
    build, workspace, package = commands
    assert build[:2] == ["cargo", "build"] and "--bins" in build
    assert build[build.index("--exclude") : build.index("--exclude") + 2] == [
        "--exclude",
        "codex-voice-host",
    ]
    assert "codex-code-mode-host" in workspace and "codex-voice-host" in workspace
    assert package[package.index("-p") + 1] == "codex-code-mode-host"
    assert "stdio" not in package and package[-4:-2] == ["--test", "grpc"]
    # The launcher is built beside it (its vendored OpenSSL), but only that package's tests run.
    assert package[package.index("-p") + 2 : package.index("-p") + 4] == ["-p", "ragon-launcher"]
    assert package[package.index("-E") + 1] == "(package(codex-code-mode-host))"


def test_the_tests_see_an_empty_home_and_no_model_server(tmp_path):
    with patch.dict(
        os.environ,
        {
            "RUST_BACKTRACE": "1",
            "CODEX_HOME": "/home/x/.ragon",
            "DREAMFERENCE_CONFIG_PATH": "/home/x/dreamference.toml",
        },
    ):
        environment = CodexTestRunner.environment(
            {"RUSTY_V8_ARCHIVE": "a"}, "/tools", 6, str(tmp_path)
        )
    assert environment["HOME"] == runner_module.TEST_HOME_DIR
    assert environment["TMPDIR"] == str(tmp_path)
    # The launcher steps aside, and a test that looked for a model server anyway finds a closed port.
    assert environment["RAGON_UPSTREAM_TESTS"] == "1"
    assert environment["DREAMFERENCE_VLLM_HOST"] == "http://127.0.0.1:9"
    assert "CODEX_HOME" not in environment and "DREAMFERENCE_CONFIG_PATH" not in environment
    assert environment["DREAMFERENCE_RAGON_DOCS"] == "0"
    # ragon-rs/web/tests/admin_emergency_real_cli.rs runs this checkout's `ragon-admin`.
    assert environment["RAGON_ADMIN_PYTHON"] == sys.executable
    assert environment["RAGON_ADMIN_REPO"] == runner_module.REPO_ROOT
    assert "RUST_BACKTRACE" not in environment and environment["RUST_LIB_BACKTRACE"] == "0"
    assert environment["PATH"].startswith("/tools")
    assert environment["RUSTY_V8_ARCHIVE"] == "a"


def test_arm64_test_environment_uses_the_built_code_mode_host(tmp_path, monkeypatch):
    monkeypatch.setattr(sys, "platform", "linux")
    monkeypatch.setattr("platform.machine", lambda: "aarch64")
    monkeypatch.setattr(runner_module, "TEST_TARGET_DIR", str(tmp_path))
    key = "CARGO_BIN_EXE_codex_code_mode_host"
    monkeypatch.setenv(key, "stale-host")

    environment = CodexTestRunner.environment({}, "/tools", 6, str(tmp_path))

    host = tmp_path / runner_module.CARGO_PROFILE / "codex-code-mode-host"
    assert environment.get(key) == str(host)
    assert environment.get("CARGO_BIN_EXE_codex-code-mode-host") == str(host)


@pytest.mark.skipif(os.name == "nt", reason="the runner uses POSIX flock")
def test_the_tests_see_no_certificate_override_from_the_shell_or_from_cargo(tmp_path, monkeypatch):
    # A certificate override makes Codex choose rustls where its TLS tests need the native client.
    # Cargo's own OpenSSL set-up exports one to every subcommand, whatever the runner removed.
    tools = tmp_path / "tools"
    tools.mkdir()
    (tools / "cargo").write_text(
        "#!/bin/sh\nexport SSL_CERT_FILE=/usr/lib/ssl/cert.pem SSL_CERT_DIR=/usr/lib/ssl/certs\n"
        f'[ "$1" = nextest ] && exec "{tools}/cargo-nextest" "$@"\nexit 0\n',
        encoding="utf-8",
    )
    (tools / "cargo-nextest").write_text(
        f'#!/bin/sh\necho "$*" > "{tmp_path}/called"\nenv > "{tmp_path}/seen"\n', encoding="utf-8"
    )
    for name in ("cargo", "cargo-nextest"):
        (tools / name).chmod(0o755)
    (tmp_path / "src" / "codex-rs").mkdir(parents=True)
    monkeypatch.setattr(runner_module, "TEST_SOURCE_DIR", str(tmp_path / "src"))
    monkeypatch.setattr(CodexTestRunner, "scoped", classmethod(lambda cls, command, cap: command))
    inherited_ca = str(tmp_path / "inherited-ca.pem")
    monkeypatch.setenv("SSL_CERT_FILE", inherited_ca)
    monkeypatch.setenv("CODEX_CA_CERTIFICATE", inherited_ca)

    environment = CodexTestRunner.environment({}, str(tools), 6, str(tmp_path))
    assert CodexTestRunner._run_commands({}, environment) == 0

    assert (tmp_path / "called").read_text(encoding="utf-8").startswith("nextest run ")
    seen = (tmp_path / "seen").read_text(encoding="utf-8")
    assert re.findall(r"^(?:SSL_CERT_FILE|CODEX_CA_CERTIFICATE)=.*", seen, re.M) == []


def test_a_run_started_over_ssh_hides_the_login_from_the_tests(tmp_path):
    # Debian's bash skips BASH_ENV when SSH_CLIENT is set and SHLVL is below 2: three shell snapshot
    # tests of codex-core failed on a run that `ssh host ragon-admin ...` had started (#5089).
    login = {
        "SSH_CLIENT": "192.0.2.1 50000 22",
        "SSH2_CLIENT": "192.0.2.1 50000 22",
        "SSH_CONNECTION": "192.0.2.1 50000 192.0.2.2 22",
        "SSH_TTY": "/dev/pts/0",
    }
    startup = tmp_path / "startup.sh"
    startup.write_text("export STARTED=yes\n", encoding="utf-8")
    with patch.dict(os.environ, login):
        environment = CodexTestRunner.environment({}, "/tools", 6, str(tmp_path))
    assert not login.keys() & environment.keys()
    if sys.platform == "linux":
        shell = subprocess.run(
            ["/bin/bash", "-c", "echo ${STARTED-no}"],
            env={**environment, "SHLVL": "0", "BASH_ENV": str(startup)},
            stdin=subprocess.DEVNULL,
            capture_output=True,
            text=True,
            check=True,
        )
        assert shell.stdout == "yes\n"


def test_a_run_started_by_a_sandboxed_agent_hides_the_sandbox_from_the_tests(tmp_path):
    # Codex's sandbox and network tests return early, as passed, when they inherit either (#5589).
    markers = {"CODEX_SANDBOX": "seatbelt", "CODEX_SANDBOX_NETWORK_DISABLED": "1"}
    with patch.dict(os.environ, markers):
        environment = CodexTestRunner.environment({}, "/tools", 6, str(tmp_path))
    assert not markers.keys() & environment.keys()


@pytest.mark.skipif(os.name == "nt", reason="Windows runs the sandbox crate alone")
def test_a_run_inside_seatbelt_is_refused_before_the_build(capsys, monkeypatch):
    # macOS refuses a sandbox inside a sandbox, so every Seatbelt test would fail (#5589).
    monkeypatch.setenv("CODEX_SANDBOX", "seatbelt")
    with patch.object(
        runner_module.DesktopInstaller, "install_rust", return_value=False
    ) as install_rust:
        assert CodexTestRunner.run() == 1
    install_rust.assert_not_called()
    assert "Seatbelt" in capsys.readouterr().out


def test_a_mac_links_with_apples_own_linker(tmp_path, monkeypatch):
    target = "aarch64-apple-darwin"
    gcc_ld = tmp_path / "toolchains" / f"1.95.0-{target}" / "lib/rustlib" / target / "bin/gcc-ld"
    gcc_ld.mkdir(parents=True)
    (gcc_ld / "ld.lld").write_text("", encoding="utf-8")
    monkeypatch.setattr(runner_module.CodexBrandedBuilder, "host_target", lambda: target)
    monkeypatch.setenv("RUSTUP_HOME", str(tmp_path))
    monkeypatch.delenv("RUSTFLAGS", raising=False)
    assert "RUSTFLAGS" not in CodexTestRunner.environment({}, "/tools", 6, str(tmp_path))


@pytest.mark.skipif(os.name == "nt", reason="the root upstream's tests expect is a POSIX path")
@pytest.mark.parametrize("prefix", ["", "/private"])
def test_a_macs_own_temporary_folder_gives_way_to_tmp(prefix, monkeypatch):
    # launchd sets TMPDIR to this for every login: nobody chose it (#5589).
    mac_root = f"{prefix}/var/folders/zz/zyxvpxvq6csfxvn_n0000000000000/T"
    monkeypatch.setattr(tempfile, "tempdir", mac_root)
    monkeypatch.setattr(
        runner_module.CodexBrandedBuilder, "host_target", lambda: "aarch64-apple-darwin"
    )
    assert CodexTestRunner.unusual_temp_root() is None
    path = pathlib.Path(CodexTestRunner.make_temp_dir())
    path.rmdir()
    assert str(path.parent) == "/tmp"

    # A root someone did choose is still used and named, and so is this one anywhere else.
    monkeypatch.setattr(tempfile, "tempdir", f"{mac_root}/chosen")
    assert CodexTestRunner.unusual_temp_root() == f"{mac_root}/chosen"
    monkeypatch.setattr(tempfile, "tempdir", mac_root)
    monkeypatch.setattr(
        runner_module.CodexBrandedBuilder, "host_target", lambda: "aarch64-unknown-linux-gnu"
    )
    assert CodexTestRunner.unusual_temp_root() == mac_root


@pytest.mark.skipif(os.name == "nt", reason="the binary in the Windows archive is an .exe")
@pytest.mark.parametrize("target", ["aarch64-apple-darwin", "x86_64-apple-darwin"])
def test_a_mac_gets_the_published_universal_nextest(target, tmp_path, monkeypatch):
    # The digest GitHub publishes for the 0.9.103 asset, stood in for the archive's own.
    published = "43c77af3ed69c4f404efc55105fdb9d31ac448595780ce08d0f4fe29d7a3b038"
    urls = []

    def download(url, path):
        urls.append(url)
        with tarfile.open(path, "w:gz") as archive:
            member = tarfile.TarInfo("cargo-nextest")
            member.size = 4
            archive.addfile(member, io.BytesIO(b"real"))

    digest = SimpleNamespace(update=lambda chunk: None, hexdigest=lambda: published)
    monkeypatch.setattr(runner_module, "hashlib", SimpleNamespace(sha256=lambda: digest))
    monkeypatch.setattr(runner_module, "TOOLS_DIR", str(tmp_path))
    monkeypatch.setattr(runner_module.CodexBrandedBuilder, "host_target", lambda: target)
    monkeypatch.setattr(runner_module.CodexBrandedBuilder, "download", download)
    assert CodexTestRunner.ensure_nextest() == str(tmp_path)
    assert urls == [
        "https://github.com/nextest-rs/nextest/releases/download/cargo-nextest-0.9.103/"
        "cargo-nextest-0.9.103-universal-apple-darwin.tar.gz"
    ]
    assert (tmp_path / "cargo-nextest").read_bytes() == b"real"


def test_the_tests_start_on_the_base_whatever_the_users_default_adapter(tmp_path):
    # specs/DREAMFERENCE_RAGON_ADAPTERS.md §10.4: set, and empty, next to the model host.
    with patch.dict(os.environ, {"DREAMFERENCE_RAGON_ADAPTER": "rust"}):
        environment = CodexTestRunner.environment({}, "/tools", 6, str(tmp_path))
    assert environment["DREAMFERENCE_RAGON_ADAPTER"] == ""


def test_the_export_is_put_back_at_the_version_upstreams_tests_expect(tmp_path):
    manifest = tmp_path / "codex-rs" / "Cargo.toml"
    manifest.parent.mkdir()
    manifest.write_text(
        '[workspace.package]\nversion = "0.158.0"\n\n[dependencies]\nx = { version = "1.2.3" }\n',
        encoding="utf-8",
    )
    CodexTestRunner.reset_workspace_version(str(tmp_path))
    text = manifest.read_text(encoding="utf-8")
    assert '[workspace.package]\nversion = "0.0.0"' in text and 'version = "1.2.3"' in text


def test_the_run_tests_the_export_and_never_the_submodule(tmp_path, monkeypatch):
    monkeypatch.setattr(runner_module, "TEST_SOURCE_DIR", str(tmp_path / "test-src"))
    monkeypatch.setattr(runner_module, "TEST_HOME_DIR", str(tmp_path / "test-home"))
    monkeypatch.setattr(runner_module, "BUILD_CACHE_DIR", str(tmp_path))
    (tmp_path / "test-src" / "codex-rs").mkdir(parents=True)
    (tmp_path / "test-src" / "codex-rs" / "Cargo.toml").write_text(
        '[workspace.package]\nversion = "1"\n', encoding="utf-8"
    )
    calls = []

    def fake_call(command, cwd=None, env=None):
        calls.append((command, cwd, env))
        return 100 if "nextest" in command else 0

    with (
        patch(
            "dreamference.runner.codex_test_runner.DesktopInstaller.install_rust", return_value=True
        ),
        patch.object(runner_module.CodexBrandedBuilder, "prepare_source", return_value=True),
        patch.object(runner_module.CodexBrandedBuilder, "fetch_rusty_v8", return_value={}),
        patch.object(CodexTestRunner, "ensure_nextest", return_value="/tools"),
        patch.object(CodexTestRunner, "install_toolchain", return_value=True),
        patch.object(CodexTestRunner, "test_targets", return_value=["grpc"]),
        patch.object(CodexTestRunner, "has_disk_space", return_value=True),
        patch.object(CodexTestRunner, "apply_test_overlay", return_value=True) as overlay,
        patch("subprocess.call", side_effect=fake_call),
    ):
        if os.name == "nt":
            pytest.skip("CodexTestRunner.run uses POSIX fcntl flock on Linux build hosts")
        assert CodexTestRunner.run() == 100
    overlay.assert_called_once_with(str(tmp_path / "test-src"))
    assert len(calls) == 3
    for _command, cwd, env in calls:
        assert cwd == str(tmp_path / "test-src" / "codex-rs")
        assert not cwd.startswith(CODEX_SUBMODULE_DIR)
        assert env["RAGON_UPSTREAM_TESTS"] == "1"
    # The private temporary directory is removed afterwards.
    assert not pathlib.Path(calls[0][2]["TMPDIR"]).exists()


def test_a_run_without_room_for_the_build_does_not_start(tmp_path, monkeypatch):
    monkeypatch.setattr(runner_module, "BUILD_CACHE_DIR", str(tmp_path))
    monkeypatch.setattr(runner_module, "TEST_TARGET_DIR", str(tmp_path / "test-target"))
    with patch("shutil.disk_usage", return_value=shutil._ntuple_diskusage(0, 0, 5 * 2**30)):
        assert not CodexTestRunner.has_disk_space()
    # An earlier build counts toward what is needed: Cargo reuses or replaces it. Its size is stated
    # where has_disk_space reads it, os.lstat's st_size, and not written: a 38 GiB file made with
    # truncate is sparse on Linux, but Windows writes every byte of it, for minutes.
    big = tmp_path / "test-target" / "big"
    big.parent.mkdir()
    big.touch()
    real_lstat = runner_module.os.lstat

    def lstat(path, *args, **kwargs):
        found = real_lstat(path, *args, **kwargs)
        if os.fspath(path) == str(big):
            return os.stat_result((*found[:6], 38 * 2**30, *found[7:]))
        return found

    with (
        patch("shutil.disk_usage", return_value=shutil._ntuple_diskusage(0, 0, 5 * 2**30)),
        patch.object(runner_module.os, "lstat", lstat),
    ):
        assert CodexTestRunner.has_disk_space()
    # A run without room stops before it prepares the test tree, so this stand-in fails the test
    # for a run that gets there. The real step ends a run on a machine without the codex submodule
    # or cargo for its own reasons, which would let a started run look like a refused one.
    with (
        patch(
            "dreamference.runner.codex_test_runner.DesktopInstaller.install_rust", return_value=True
        ),
        patch.object(CodexTestRunner, "has_disk_space", return_value=False),
        patch.object(
            CodexTestRunner,
            "_prepare_test_tree",
            side_effect=AssertionError("a run without room for the build started"),
        ),
        patch("subprocess.call") as call,
    ):
        if os.name == "nt":
            pytest.skip("CodexTestRunner.run uses POSIX fcntl flock on Linux build hosts")
        assert CodexTestRunner.run() == 1
    call.assert_not_called()


def test_the_temporary_directory_name_has_no_path_separators_the_tests_decode(
    tmp_path, monkeypatch
):
    monkeypatch.setattr("tempfile.tempdir", str(tmp_path))
    path = CodexTestRunner.make_temp_dir()
    assert str(pathlib.Path(path).parent) == str(tmp_path)
    assert re.fullmatch(r"pct[a-z0-9]{11}", pathlib.Path(path).name)
    import os

    if os.name == "nt":
        from dreamference.node.service_key import is_private_path

        assert is_private_path(pathlib.Path(path))
    else:
        assert pathlib.Path(path).stat().st_mode & 0o777 == 0o700


def test_a_nextest_download_that_fails_its_checksum_is_not_used(tmp_path, monkeypatch):
    monkeypatch.setattr(runner_module, "TOOLS_DIR", str(tmp_path))

    def fake_retrieve(url, path):
        with pathlib.Path(path).open("wb") as handle:
            handle.write(b"not the release")

    with (
        patch.object(
            runner_module.CodexBrandedBuilder,
            "host_target",
            return_value="aarch64-unknown-linux-gnu",
        ),
        patch.object(runner_module.CodexBrandedBuilder, "download", side_effect=fake_retrieve),
    ):
        assert CodexTestRunner.ensure_nextest() is None
    assert not (tmp_path / "cargo-nextest").exists()


BOXED_UPSTREAM = """---
source: tui/src/history_cell/tests.rs
expression: rendered
---
╭───────────────────────────────────────╮
│ >_ OpenAI Codex (v0.0.0)              │
│ model:     gpt-5   /model to change   │
╰───────────────────────────────────────╯
› Ask Codex to do anything
"""  # noqa: RUF001


def test_a_snapshot_that_only_renames_codex_is_accepted():
    ragon = BOXED_UPSTREAM.replace(
        "OpenAI Codex (v0.0.0)      ", "Ragon (v0.0.0)            "
    ).replace("Ask Codex", "Ask Ragon")
    assert CodexTestRunner.differs_only_by_name(BOXED_UPSTREAM, ragon)


def test_a_snapshot_with_any_other_change_is_refused():
    renamed = BOXED_UPSTREAM.replace("OpenAI Codex", "Ragon").replace("Ask Codex", "Ask Ragon")
    # A layout regression: a row of content gone, a word changed, a symbol changed.
    assert not CodexTestRunner.differs_only_by_name(
        BOXED_UPSTREAM, renamed.replace("│ model:     gpt-5   /model to change   │\n", "")
    )
    assert not CodexTestRunner.differs_only_by_name(
        BOXED_UPSTREAM, renamed.replace("gpt-5", "gpt-6")
    )
    assert not CodexTestRunner.differs_only_by_name(BOXED_UPSTREAM, renamed.replace("›", ">"))  # noqa: RUF001


def test_the_overlay_replaces_upstream_snapshots_and_applies_the_test_patches(
    tmp_path, monkeypatch
):
    export = tmp_path / "export"
    snap = export / "codex-rs" / "tui" / "src" / "snapshots" / "header.snap"
    snap.parent.mkdir(parents=True)
    snap.write_text(BOXED_UPSTREAM, encoding="utf-8")
    test_file = export / "codex-rs" / "tui" / "tests" / "suite.rs"
    test_file.parent.mkdir(parents=True)
    test_file.write_text('wait_for_screen("Ask Codex to do anything");\n', encoding="utf-8")
    subprocess.run(["git", "init", "-q"], cwd=export, check=True)

    overlay = tmp_path / "snapshots"
    (overlay / "tui" / "src" / "snapshots").mkdir(parents=True)
    (overlay / "tui" / "src" / "snapshots" / "header.snap").write_text(
        "ragon's\n", encoding="utf-8"
    )
    patches = tmp_path / "patches"
    patches.mkdir()
    (patches / "0001-tests.patch").write_text(
        "--- a/codex-rs/tui/tests/suite.rs\n+++ b/codex-rs/tui/tests/suite.rs\n@@ -1 +1 @@\n"
        '-wait_for_screen("Ask Codex to do anything");\n+wait_for_screen("Ask Ragon to do anything");\n',
        encoding="utf-8",
    )
    monkeypatch.setattr(runner_module, "SNAPSHOT_OVERLAY_DIR", str(overlay))
    monkeypatch.setattr(runner_module, "TEST_PATCHES_DIR", str(patches))
    assert CodexTestRunner.apply_test_overlay(str(export))
    assert snap.read_text(encoding="utf-8") == "ragon's\n"
    assert "Ask Ragon" in test_file.read_text(encoding="utf-8")


def _cells(text: str) -> int:
    """How many terminal cells a line takes: two for a wide character, one for any other."""
    import unicodedata

    return sum(2 if unicodedata.east_asian_width(char) in "WF" else 1 for char in text)


def _box_widths(lines: list[str]) -> list[list[int]]:
    """The widths of each ╭…╰ box's rows, up to and including its right border."""
    boxes = []
    for index, line in enumerate(lines):
        if "╭" not in line:
            continue
        start, widths = line.index("╭"), []
        for row in lines[index:]:
            if len(row) <= start or row[start] not in "╭│╰":
                break
            segment = row[start:]
            end = max(segment.rfind("╮"), segment.rfind("│"), segment.rfind("╯"))
            widths.append(_cells(segment[: end + 1]))
            if row[start] == "╰":
                break
        boxes.append(widths)
    return boxes


@pytest.mark.skipif(not SUBMODULE_PRESENT, reason="codex submodule not checked out")
def test_the_overlay_snapshots_keep_upstreams_widths():
    # A name replaced in place keeps the old padding: 68 snapshots once had a row three cells wider
    # than the terminal or a box with one row sticking out, and
    # `slash_side_requests_forked_side_question_while_task_running` failed on it.
    wrong = []
    for path in map(str, pathlib.Path(runner_module.SNAPSHOT_OVERLAY_DIR).rglob("*.snap")):
        relative = os.path.relpath(path, runner_module.SNAPSHOT_OVERLAY_DIR)
        with pathlib.Path(path).open(encoding="utf-8") as handle:
            lines = handle.read().split("\n")
        with pathlib.Path(CODEX_SUBMODULE_DIR, "codex-rs", relative).open(
            encoding="utf-8"
        ) as handle:
            upstream = handle.read().split("\n")
        rows = {_cells(line) for line in lines if len(line) > 1 and line[0] == line[-1] == '"'}
        upstream_rows = {
            _cells(line) for line in upstream if len(line) > 1 and line[0] == line[-1] == '"'
        }
        if rows != upstream_rows:
            wrong.append(f"{relative}: rows {sorted(rows)}, upstream {sorted(upstream_rows)}")
        wrong += [
            f"{relative}: box rows {widths}"
            for widths in _box_widths(lines)
            if len(set(widths)) > 1
        ]
    assert wrong == []


def test_the_overlay_replaces_an_existing_windows_long_path_snapshot(tmp_path, monkeypatch):
    tmp_path = tmp_path.resolve()
    export = tmp_path / ("export-" + "x" * 170)
    relative = pathlib.Path("tui", "snapshots", "expected-" + "x" * 70 + ".snap")
    target = export / "codex-rs" / relative
    native_target = pathlib.Path(builder_module.CodexBrandedBuilder._long_path(str(target)))
    native_target.parent.mkdir(parents=True)
    native_target.write_text("upstream", encoding="utf-8")
    overlay = tmp_path / "overlay"
    source = overlay / relative
    source.parent.mkdir(parents=True)
    source.write_text("overlay", encoding="utf-8")
    monkeypatch.setattr(runner_module, "SNAPSHOT_OVERLAY_DIR", str(overlay))
    monkeypatch.setattr(runner_module, "TEST_PATCHES_DIR", str(tmp_path / "no-patches"))

    assert len(str(target)) > 260
    with windows_without_long_paths(monkeypatch):
        assert CodexTestRunner.apply_test_overlay(str(export))

    assert native_target.read_text(encoding="utf-8") == "overlay"


MAX_PATH = 260
NAME_ONLY = "---\nsource: tui\n---\nOpenAI Codex\n"


@contextlib.contextmanager
def windows_without_long_paths(monkeypatch):
    """Files as Win32 opens them without the long-path opt-in: a path of MAX_PATH needs the prefix.

    The files are real on any host; only the prefix is taken off where the host does not know it.
    """
    prefix = builder_module.WINDOWS_LONG_PATH_PREFIX

    def opened(path):
        if not isinstance(path, (str, os.PathLike)):
            return path
        text = os.fspath(path)
        if text.startswith(prefix):
            return text if sys.platform == "win32" else text[len(prefix) :]
        if len(text) >= MAX_PATH:
            raise FileNotFoundError(errno.ENOENT, "path exceeds MAX_PATH", text)
        return path

    def through(native):
        return lambda path, *args, **kwargs: native(opened(path), *args, **kwargs)

    with monkeypatch.context() as win32:
        win32.setattr(builder_module, "os", SimpleNamespace(name="nt"))
        for module, name in (
            (os, "stat"),
            (os, "scandir"),
            (os, "mkdir"),
            (io, "open"),
            (builtins, "open"),
        ):
            win32.setattr(module, name, through(getattr(module, name)))
        yield


def _long(path: pathlib.Path) -> pathlib.Path:
    """The path as the test itself reaches it on any host."""
    return pathlib.Path(builder_module.CodexBrandedBuilder._long_path(str(path)))


def _long_snapshot(folder: pathlib.Path, text: str, *, name: str = "expected") -> pathlib.PurePath:
    relative = pathlib.PurePath("tui", "snapshots", f"{name}-{'x' * 70}.snap")
    file = _long(folder / relative)
    file.parent.mkdir(parents=True, exist_ok=True)
    file.write_text(text, encoding="utf-8")
    assert len(str(folder / relative)) >= MAX_PATH
    return relative


def test_the_overlay_copies_a_snapshot_whose_source_path_is_long_on_windows(tmp_path, monkeypatch):
    tmp_path = tmp_path.resolve()
    export, overlay = tmp_path / ("export-" + "x" * 170), tmp_path / ("overlay-" + "x" * 170)
    relative = _long_snapshot(export / "codex-rs", "upstream")
    _long_snapshot(overlay, "overlay")
    monkeypatch.setattr(runner_module, "SNAPSHOT_OVERLAY_DIR", str(overlay))
    monkeypatch.setattr(runner_module, "TEST_PATCHES_DIR", str(tmp_path / "no-patches"))

    with windows_without_long_paths(monkeypatch):
        assert CodexTestRunner.apply_test_overlay(str(export))

    assert _long(export / "codex-rs" / relative).read_text(encoding="utf-8") == "overlay"


def test_an_overlay_folder_that_is_long_on_windows_is_not_taken_for_empty(
    tmp_path, monkeypatch, capsys
):
    tmp_path = tmp_path.resolve()
    export, overlay = tmp_path / "export", tmp_path / ("o" * 200) / ("o" * 100)
    relative = _long_snapshot(overlay, "overlay")
    monkeypatch.setattr(runner_module, "SNAPSHOT_OVERLAY_DIR", str(overlay))
    monkeypatch.setattr(runner_module, "TEST_PATCHES_DIR", str(tmp_path / "no-patches"))

    with windows_without_long_paths(monkeypatch):
        assert not CodexTestRunner.apply_test_overlay(str(export))

    # The message names the file inside the overlay, without the prefix.
    assert f"codex-tests/snapshots/{relative} replaces no upstream" in capsys.readouterr().out


def test_snapshots_with_long_windows_paths_are_hashed_and_accepted(tmp_path, monkeypatch, capsys):
    tmp_path = tmp_path.resolve()
    export, overlay = tmp_path / ("export-" + "x" * 170), tmp_path / ("overlay-" + "x" * 170)
    relative = _long_snapshot(export / "codex-rs", NAME_ONLY)
    monkeypatch.setattr(runner_module, "TEST_SOURCE_DIR", str(export))
    monkeypatch.setattr(runner_module, "SNAPSHOT_OVERLAY_DIR", str(overlay))
    monkeypatch.setattr(
        runner_module.CodexBrandedBuilder, "source_commit", classmethod(lambda cls: "deadbeef")
    )
    shown = []

    def show(argv, **_kwargs):
        shown.append(argv[-1])
        return subprocess.CompletedProcess(argv, 0, NAME_ONLY, "")

    monkeypatch.setattr(runner_module.subprocess, "run", show)

    with windows_without_long_paths(monkeypatch):
        before = CodexTestRunner.snapshot_hashes(str(export / "codex-rs"))
    # The names stay relative to the workspace and without the prefix.
    assert list(before) == [relative.as_posix()]

    _long_snapshot(export / "codex-rs", NAME_ONLY.replace("OpenAI Codex", "Ragon"))
    with windows_without_long_paths(monkeypatch):
        assert CodexTestRunner.accept_snapshots(before) == 0
    assert shown == [f"deadbeef:codex-rs/{relative.as_posix()}"]
    assert _long(overlay / relative).read_text(encoding="utf-8").endswith("Ragon\n")

    pending = _long(export / "codex-rs" / relative).with_suffix(".pending-snap")
    pending.write_text("pending", encoding="utf-8")
    with windows_without_long_paths(monkeypatch):
        assert CodexTestRunner.accept_snapshots(before) == 1
    said = capsys.readouterr().out
    assert f"codex-tests/patches/: {relative.with_suffix('.pending-snap')}" in said


def test_an_overlay_snapshot_with_no_upstream_original_stops_the_run(tmp_path, monkeypatch):
    (tmp_path / "export" / "codex-rs").mkdir(parents=True)
    overlay = tmp_path / "snapshots"
    (overlay / "tui").mkdir(parents=True)
    (overlay / "tui" / "removed_upstream.snap").write_text("stale\n", encoding="utf-8")
    monkeypatch.setattr(runner_module, "SNAPSHOT_OVERLAY_DIR", str(overlay))
    monkeypatch.setattr(runner_module, "TEST_PATCHES_DIR", str(tmp_path / "none"))
    assert not CodexTestRunner.apply_test_overlay(str(tmp_path / "export"))


def test_insta_never_rewrites_snapshots_in_an_ordinary_run(monkeypatch):
    monkeypatch.setenv("INSTA_UPDATE", "always")
    monkeypatch.setenv("INSTA_FORCE_PASS", "1")
    environment = CodexTestRunner.environment({}, "/tools", 1, "/tmp/x")
    assert environment["INSTA_UPDATE"] == "no"
    assert "INSTA_FORCE_PASS" not in environment
    accepting = CodexTestRunner.environment({}, "/tools", 1, "/tmp/x", accept_snapshots=True)
    assert accepting["INSTA_UPDATE"] == "always" and accepting["INSTA_FORCE_PASS"] == "1"


def test_a_plain_cargo_test_of_the_cli_runs_without_the_launcher():
    # `cargo test -p codex-cli` in the export, without this runner's environment, had the launcher look
    # for a node and open the browser to sign in (dreamference/ragon-tracker#2771). Patch 0072 has the
    # crate's build script name the launcher's own switch, which Cargo sets for the tests it starts.
    root = pathlib.Path(runner_module.REPO_ROOT)
    patch = root / "codex-patches" / "0072-cli-tests-without-the-launcher.patch"
    text = patch.read_text(encoding="utf-8")
    assert re.findall(r"^\+\+\+ b/(\S+)", text, flags=re.M) == [
        "codex-rs/cli/build.rs",
        "codex-rs/rmcp-client/src/perform_oauth_login.rs",
    ]
    launcher = (root / "ragon-rs" / "src" / "lib.rs").read_text(encoding="utf-8")
    switch = re.search(r'UPSTREAM_TESTS_ENV: &str = "(\w+)"', launcher)
    assert switch is not None
    assert f'+    println!("cargo:rustc-env={switch.group(1)}=1");' in text.splitlines()
    # `mcp login` against a mock server opened the browser of whoever ran the tests.
    guard = f'+            if std::env::var_os("{switch.group(1)}").is_some()'
    lines = text.splitlines()
    assert (
        lines[lines.index(guard) + 1] == "+                || webbrowser::open(auth_url).is_err()"
    )


def test_the_shipped_test_patches_touch_only_test_files():
    # Read by Codex's tests alone: the schema they compare, and nextest's own settings.
    test_data = ("codex-rs/core/config.schema.json", "codex-rs/.config/nextest.toml")
    # Files whose tests sit in the same file, with the line their test module starts on.
    inline_tests = {
        "codex-rs/tui/src/bottom_pane/chat_composer.rs": 5072,
        "codex-rs/codex-api/src/sse/responses.rs": 797,
    }
    # These two files end in a dedicated cfg(test) module, after all proxy code.
    network_test_modules = {
        "codex-rs/network-proxy/src/http_proxy.rs": 1211,
        "codex-rs/network-proxy/src/socks5.rs": 853,
        # #6992: the file ends in its `cfg(all(test, unix))` module, after all client code.
        "codex-rs/tui/src/ide_context/ipc.rs": 873,
    }
    for name in (entry.name for entry in pathlib.Path(runner_module.TEST_PATCHES_DIR).iterdir()):
        with (pathlib.Path(runner_module.TEST_PATCHES_DIR) / name).open(encoding="utf-8") as handle:
            text = handle.read()
        paths = re.findall(r"^\+\+\+ b/(\S+)", text, flags=re.M)
        assert paths, name
        for path in paths:
            if path in inline_tests:
                # Whole tests put into the file's own test module, and nothing taken out.
                assert paths == [path], name
                assert not re.search(r"^-(?!-- )", text, flags=re.M), name
                starts = [int(at) for at in re.findall(r"^@@ -(\d+)", text, flags=re.M)]
                assert min(starts) > inline_tests[path], name
                assert re.search(r"^\+    #\[(tokio::)?test\]$", text, flags=re.M), name
                continue
            if path in network_test_modules:
                section = text.split(f"+++ b/{path}\n", 1)[1].split("\ndiff --git ", 1)[0]
                starts = [int(at) for at in re.findall(r"^@@ -(\d+)", section, flags=re.M)]
                assert starts and min(starts) > network_test_modules[path], name
                continue
            assert "/tests/" in path or path.endswith("tests.rs") or path in test_data, path


def test_project_markers_in_the_temporary_root_are_reported(tmp_path, monkeypatch):
    monkeypatch.setattr(tempfile, "tempdir", str(tmp_path))
    assert CodexTestRunner.stray_project_markers() == []
    (tmp_path / ".git").mkdir()
    assert CodexTestRunner.stray_project_markers() == [str(tmp_path / ".git")]


@pytest.mark.skipif(
    os.name == "nt",
    reason="CodexTestRunner checks POSIX /tmp temporary root for Linux upstream test runs",
)
def test_a_temporary_root_other_than_tmp_is_named(tmp_path, monkeypatch):
    monkeypatch.setattr(tempfile, "tempdir", str(tmp_path))
    assert CodexTestRunner.unusual_temp_root() == str(tmp_path)
    monkeypatch.setattr(tempfile, "tempdir", "/tmp/")
    assert CodexTestRunner.unusual_temp_root() is None


def test_the_temporary_directory_keeps_png_off_a_base64_boundary():
    import base64

    # The pet-image test's path: <TMPDIR>/.tmpXXXXXX/frame.png, encoded whole.
    path = CodexTestRunner.make_temp_dir()
    try:
        # As the runner makes it, under /tmp (this test's own root may be elsewhere).
        root = f"/tmp/{pathlib.Path(path).name}"
        encoded = base64.b64encode(f"{root}/.tmpABCDEF/frame.png".encode()).decode()
        assert "cG5n" not in encoded
    finally:
        pathlib.Path(path).rmdir()


def test_a_command_the_filter_leaves_empty_does_not_fail_the_run():
    skips = {
        "package": [],
        "target": [{"package": "codex-code-mode-host", "test": "stdio", "reason": "r"}],
        "test": [],
    }
    with patch.object(CodexTestRunner, "test_targets", return_value=["stdio", "other"]):
        commands = CodexTestRunner.commands(skips, "/ws", {}, "package(codex-tui)", 8)
    for command in commands[1:]:
        assert command[command.index("--no-tests") + 1] == "pass"


def test_the_nextest_download_gives_up_on_a_server_that_stops_sending(tmp_path, monkeypatch):
    # urlretrieve sets no timeout, so a stalled download hung `ragon-admin codex test` for good.
    import urllib.request

    timeouts = []

    def stalled(url, *args, **kwargs):
        timeouts.append(kwargs.get("timeout"))
        raise TimeoutError("timed out")

    monkeypatch.setattr(runner_module, "TOOLS_DIR", str(tmp_path / "tools"))
    monkeypatch.setattr(
        runner_module.CodexBrandedBuilder,
        "host_target",
        classmethod(lambda cls: "aarch64-unknown-linux-gnu"),
    )
    monkeypatch.setattr(urllib.request, "urlopen", stalled)
    assert CodexTestRunner.ensure_nextest() is None
    assert timeouts and timeouts[0] is not None


def test_codex_branded_builder_download_writes_the_response_to_the_path(tmp_path, monkeypatch):
    # The download streams the response into the file, with a per-read timeout set.
    import io
    import urllib.request

    calls = []

    def fake_urlopen(url, *args, **kwargs):
        calls.append((url, kwargs.get("timeout")))
        return io.BytesIO(b"nextest archive bytes")

    monkeypatch.setattr(urllib.request, "urlopen", fake_urlopen)
    target = tmp_path / "nextest.tar.gz"
    runner_module.CodexBrandedBuilder.download(
        "https://example.invalid/nextest.tar.gz", str(target)
    )
    assert target.read_bytes() == b"nextest archive bytes"
    assert calls == [("https://example.invalid/nextest.tar.gz", DOWNLOAD_TIMEOUT_SECONDS)]


def test_ensure_nextest_handles_stamp_unsupported_target_network_error_and_valid_archive(
    tmp_path, monkeypatch
):
    import hashlib
    import io
    import tarfile
    from pathlib import Path

    tools = tmp_path / "tools"
    monkeypatch.setattr(runner_module, "TOOLS_DIR", str(tools))

    # Unsupported target returns None.
    monkeypatch.setattr(
        runner_module.CodexBrandedBuilder,
        "host_target",
        classmethod(lambda cls: "riscv64-unknown-linux-gnu"),
    )
    assert CodexTestRunner.ensure_nextest() is None

    target = "aarch64-unknown-linux-gnu"
    monkeypatch.setattr(
        runner_module.CodexBrandedBuilder, "host_target", classmethod(lambda cls: target)
    )

    # Download failure returns None.
    def fail_download(url, dest):
        raise OSError("network unreachable")

    monkeypatch.setattr(runner_module.CodexBrandedBuilder, "download", staticmethod(fail_download))
    assert CodexTestRunner.ensure_nextest() is None

    # Valid archive extracts binary, writes stamp, and subsequent call returns from stamp.
    name = "cargo-nextest.exe" if os.name == "nt" else "cargo-nextest"
    tar_bytes = io.BytesIO()
    with tarfile.open(fileobj=tar_bytes, mode="w:gz") as tar:
        payload = b"#!/bin/sh\necho nextest\n"
        info = tarfile.TarInfo(name)
        info.size = len(payload)
        tar.addfile(info, io.BytesIO(payload))
    raw_archive = tar_bytes.getvalue()
    digest = hashlib.sha256(raw_archive).hexdigest()
    monkeypatch.setitem(runner_module.NEXTEST_SHA256, target, digest)
    monkeypatch.setattr(
        runner_module.CodexBrandedBuilder,
        "download",
        staticmethod(lambda url, dest: Path(dest).write_bytes(raw_archive)),
    )
    assert CodexTestRunner.ensure_nextest() == str(tools)
    assert (tools / name).read_bytes() == b"#!/bin/sh\necho nextest\n"
    assert (tools / "cargo-nextest.version").read_text(
        encoding="utf-8"
    ).strip() == runner_module.NEXTEST_VERSION

    # Stamp hit skips download.
    monkeypatch.setattr(
        runner_module.CodexBrandedBuilder,
        "download",
        staticmethod(lambda url, dest: pytest.fail("should use cached cargo-nextest")),
    )
    assert CodexTestRunner.ensure_nextest() == str(tools)


def test_codex_test_runner_ensure_nextest_refuses_a_member_without_file_content(
    tmp_path, monkeypatch
):
    """A tar member that yields no extractable stream leaves no binary and no stamp."""
    import hashlib
    import io
    import tarfile
    from pathlib import Path

    tools = tmp_path / "tools"
    monkeypatch.setattr(runner_module, "TOOLS_DIR", str(tools))
    target = "aarch64-unknown-linux-gnu"

    # A directory member matches getmember but has no file content to extract.
    name = "cargo-nextest.exe" if os.name == "nt" else "cargo-nextest"
    tar_bytes = io.BytesIO()
    with tarfile.open(fileobj=tar_bytes, mode="w:gz") as tar:
        info = tarfile.TarInfo(name)
        info.type = tarfile.DIRTYPE
        info.mode = 0o755
        tar.addfile(info)
    raw_archive = tar_bytes.getvalue()
    digest = hashlib.sha256(raw_archive).hexdigest()

    monkeypatch.setattr(
        runner_module.CodexBrandedBuilder,
        "host_target",
        classmethod(lambda cls: target),
    )
    monkeypatch.setitem(runner_module.NEXTEST_SHA256, target, digest)
    monkeypatch.setattr(
        runner_module.CodexBrandedBuilder,
        "download",
        staticmethod(lambda url, dest: Path(dest).write_bytes(raw_archive)),
    )
    assert CodexTestRunner.ensure_nextest() is None
    assert not (tools / name).exists()
    assert not (tools / "cargo-nextest.version").exists()


def test_apply_test_overlay_refuses_broken_patch(tmp_path, monkeypatch):
    export = tmp_path / "export"
    (export / "codex-rs").mkdir(parents=True)
    patches = tmp_path / "patches"
    patches.mkdir()
    (patches / "0001-bad.patch").write_text("not a valid git patch\n", encoding="utf-8")
    monkeypatch.setattr(runner_module, "SNAPSHOT_OVERLAY_DIR", str(tmp_path / "no-snaps"))
    monkeypatch.setattr(runner_module, "TEST_PATCHES_DIR", str(patches))
    assert not CodexTestRunner.apply_test_overlay(str(export))


def test_patches_apply_to_the_export_when_the_home_is_a_git_work_tree(tmp_path, monkeypatch):
    # The exports live under ~/.cache. In a dotfiles home git found the home's repository above
    # the export, read every `diff --git` path against its top, skipped them all ("Skipped
    # patch") and still exited 0: `ragon` was built from unpatched upstream Codex.
    home = tmp_path / "home"
    export = home / ".cache" / "export"
    (export / "codex-rs").mkdir(parents=True)
    (export / "codex-rs" / "f.rs").write_text("upstream\n", encoding="utf-8")
    subprocess.run(["git", "init", "-q", str(home)], check=True)
    patches = tmp_path / "patches"
    patches.mkdir()
    (patches / "0001-tests.patch").write_text(
        "diff --git a/codex-rs/f.rs b/codex-rs/f.rs\n--- a/codex-rs/f.rs\n+++ b/codex-rs/f.rs\n"
        "@@ -1 +1 @@\n-upstream\n+patched\n",
        encoding="utf-8",
    )
    monkeypatch.setattr(runner_module, "SNAPSHOT_OVERLAY_DIR", str(tmp_path / "no-snaps"))
    monkeypatch.setattr(runner_module, "TEST_PATCHES_DIR", str(patches))
    assert CodexTestRunner.apply_test_overlay(str(export))
    assert (export / "codex-rs" / "f.rs").read_text(encoding="utf-8") == "patched\n"


def test_snapshot_hashes_and_accept_snapshots_classify_name_only_refused_and_pending(
    tmp_path, monkeypatch
):
    export = tmp_path / "export"
    ws = export / "codex-rs"
    (ws / "tui" / "snapshots").mkdir(parents=True)
    (ws / "target" / "debug").mkdir(parents=True)
    (ws / "target" / "debug" / "ignored.snap").write_text("ignored\n", encoding="utf-8")
    good_snap = ws / "tui" / "snapshots" / "ok.snap"
    bad_snap = ws / "tui" / "snapshots" / "bad.snap"
    good_snap.write_text("---\nsource: tui\n---\nOpenAI Codex\n", encoding="utf-8")
    bad_snap.write_text("---\nsource: tui\n---\nOpenAI Codex\n", encoding="utf-8")

    before = CodexTestRunner.snapshot_hashes(str(ws))
    assert {k.replace("\\", "/") for k in before} == {
        "tui/snapshots/ok.snap",
        "tui/snapshots/bad.snap",
    }

    # Rewrite both snapshots: ok.snap changes only the name, bad.snap changes content.
    good_snap.write_text("---\nsource: tui\n---\nRagon\n", encoding="utf-8")
    bad_snap.write_text("---\nsource: tui\n---\nRagon something else\n", encoding="utf-8")
    (ws / "tui" / "snapshots" / "inline.pending-snap").write_text("pending\n", encoding="utf-8")

    overlay = tmp_path / "overlay"
    monkeypatch.setattr(runner_module, "TEST_SOURCE_DIR", str(export))
    monkeypatch.setattr(runner_module, "SNAPSHOT_OVERLAY_DIR", str(overlay))
    monkeypatch.setattr(
        runner_module.CodexBrandedBuilder, "source_commit", classmethod(lambda cls: "deadbeef")
    )
    monkeypatch.setattr(
        runner_module.subprocess,
        "run",
        lambda argv, **kw: subprocess.CompletedProcess(
            argv, 0, "---\nsource: tui\n---\nOpenAI Codex\n", ""
        ),
    )
    assert CodexTestRunner.accept_snapshots(before) == 1
    assert (
        (overlay / "tui" / "snapshots" / "ok.snap").read_text(encoding="utf-8").endswith("Ragon\n")
    )
    assert not (overlay / "tui" / "snapshots" / "bad.snap").exists()

    # Without refused or pending snapshots, accept_snapshots returns 0.
    (ws / "tui" / "snapshots" / "inline.pending-snap").unlink()
    before_clean = dict(before)
    bad_key = next(k for k in before_clean if k.endswith("bad.snap"))
    before_clean[bad_key] = CodexTestRunner.snapshot_hashes(str(ws))[bad_key]
    assert CodexTestRunner.accept_snapshots(before_clean) == 0


def test_lld_dir_test_targets_scoped_and_temp_dir_collision(tmp_path, monkeypatch):
    import json
    from pathlib import Path

    target = "aarch64-unknown-linux-gnu"
    monkeypatch.setattr(
        runner_module.CodexBrandedBuilder, "host_target", classmethod(lambda cls: target)
    )
    monkeypatch.setenv("RUSTUP_HOME", str(tmp_path / "missing-rustup"))
    assert CodexTestRunner.lld_dir() is None

    rustup = tmp_path / "rustup"
    (rustup / "toolchains" / f"1.80.0-{target}").mkdir(parents=True)
    monkeypatch.setenv("RUSTUP_HOME", str(rustup))
    assert CodexTestRunner.lld_dir() is None

    gcc_ld = (
        rustup / "toolchains" / f"1.95.0-{target}" / "lib" / "rustlib" / target / "bin" / "gcc-ld"
    )
    gcc_ld.mkdir(parents=True)
    (gcc_ld / "ld.lld").write_text("", encoding="utf-8")
    assert CodexTestRunner.lld_dir() == str(gcc_ld)
    env = CodexTestRunner.environment({}, "/tools", 2, "/tmp/pct12345678901")
    assert f"-B{gcc_ld}" in env["RUSTFLAGS"]

    # test_targets parses cargo metadata and raises ValueError for unknown package.
    meta = {
        "packages": [
            {
                "name": "codex-core",
                "targets": [
                    {"name": "lib", "kind": ["lib"]},
                    {"name": "suite", "kind": ["test"]},
                ],
            }
        ]
    }
    monkeypatch.setattr(
        runner_module.subprocess,
        "run",
        lambda argv, **kw: subprocess.CompletedProcess(argv, 0, json.dumps(meta), ""),
    )
    assert CodexTestRunner.test_targets("/ws", "codex-core", {}) == ["suite"]
    with pytest.raises(ValueError, match="no package missing"):
        CodexTestRunner.test_targets("/ws", "missing", {})

    # scoped() returns command unchanged when systemd-run is absent.
    monkeypatch.setattr(runner_module.shutil, "which", lambda name: None)
    assert CodexTestRunner.scoped(["cargo", "test"], "22G") == ["cargo", "test"]

    # make_temp_dir retries on FileExistsError.
    attempts = []
    real_mkdir = os.mkdir

    def flaky_mkdir(path, mode=0o777):
        attempts.append(path)
        if len(attempts) == 1:
            raise FileExistsError(path)
        return real_mkdir(path, mode)

    monkeypatch.setattr(runner_module.os, "mkdir", flaky_mkdir)
    created = CodexTestRunner.make_temp_dir()
    try:
        assert len(attempts) == 2
    finally:
        Path(created).rmdir()


@pytest.mark.skipif(
    os.name == "nt",
    reason="CodexTestRunner.run uses POSIX fcntl flock on Linux build hosts",
)
def test_run_guard_failures_and_build_abort(tmp_path, monkeypatch):
    import fcntl
    from collections import namedtuple

    monkeypatch.setattr(CodexTestRunner, "install_toolchain", classmethod(lambda cls, d: True))
    monkeypatch.setattr(runner_module, "BUILD_CACHE_DIR", str(tmp_path / "cache"))
    monkeypatch.setattr(runner_module, "TEST_SOURCE_DIR", str(tmp_path / "src"))
    monkeypatch.setattr(runner_module, "TEST_TARGET_DIR", str(tmp_path / "target"))
    monkeypatch.setattr(runner_module, "TEST_HOME_DIR", str(tmp_path / "home"))

    # 1. Rust missing.
    monkeypatch.setattr(
        runner_module.DesktopInstaller, "install_rust", classmethod(lambda cls: False)
    )
    assert CodexTestRunner.run() == 1
    monkeypatch.setattr(
        runner_module.DesktopInstaller, "install_rust", classmethod(lambda cls: True)
    )

    # 2. Disk space check handles OSError on lstat and returns False when free < needed.
    real_lstat = runner_module.os.lstat
    (tmp_path / "target").mkdir(parents=True)
    (tmp_path / "target" / "blob").write_bytes(b"x")
    monkeypatch.setattr(
        runner_module.os, "lstat", lambda path, **kw: (_ for _ in ()).throw(OSError("gone"))
    )
    Usage = namedtuple("Usage", ["total", "used", "free"])
    monkeypatch.setattr(runner_module.shutil, "disk_usage", lambda path: Usage(100, 99, 1 * 2**30))
    assert CodexTestRunner.run() == 1
    # shutil.rmtree calls os.lstat too; give it the real one back before anything else runs.
    monkeypatch.setattr(runner_module.os, "lstat", real_lstat)

    monkeypatch.setattr(
        runner_module.shutil, "disk_usage", lambda path: Usage(100 * 2**30, 0, 100 * 2**30)
    )

    # 3. Lock contention returns 1.
    monkeypatch.setattr(
        fcntl,
        "flock",
        lambda fd, op: (_ for _ in ()).throw(BlockingIOError("locked")),
    )
    assert CodexTestRunner.run() == 1
    monkeypatch.setattr(fcntl, "flock", lambda fd, op: None)

    # 4. prepare_source failure returns 1.
    monkeypatch.setattr(
        CodexTestRunner, "stray_project_markers", classmethod(lambda cls: ["/tmp/.git"])
    )
    monkeypatch.setattr(
        runner_module.CodexBrandedBuilder,
        "prepare_source",
        classmethod(lambda cls, d: False),
    )
    assert CodexTestRunner.run() == 1

    # 5. apply_test_overlay failure returns 1.
    (tmp_path / "src" / "codex-rs").mkdir(parents=True)
    (tmp_path / "src" / "codex-rs" / "Cargo.toml").write_text(
        '[workspace.package]\nversion = "0.158.0"\n', encoding="utf-8"
    )
    monkeypatch.setattr(
        runner_module.CodexBrandedBuilder,
        "prepare_source",
        classmethod(lambda cls, d: True),
    )
    monkeypatch.setattr(CodexTestRunner, "apply_test_overlay", classmethod(lambda cls, d: False))
    assert CodexTestRunner.run() == 1

    # 6. Missing rusty_v8 or nextest returns 1.
    monkeypatch.setattr(CodexTestRunner, "apply_test_overlay", classmethod(lambda cls, d: True))
    monkeypatch.setattr(
        runner_module.CodexBrandedBuilder,
        "fetch_rusty_v8",
        classmethod(lambda cls, d: None),
    )
    monkeypatch.setattr(CodexTestRunner, "ensure_nextest", classmethod(lambda cls: None))
    assert CodexTestRunner.run() == 1

    # 7. _run_commands stops immediately when `cargo build` fails, and run() reports new stray markers.
    monkeypatch.setattr(
        runner_module.CodexBrandedBuilder,
        "fetch_rusty_v8",
        classmethod(lambda cls, d: {"RUSTY_V8_ARCHIVE": "/v8.a"}),
    )
    monkeypatch.setattr(CodexTestRunner, "ensure_nextest", classmethod(lambda cls: "/tools"))
    markers = [["/tmp/.git"], ["/tmp/.git", "/tmp/AGENTS.md"]]
    monkeypatch.setattr(
        CodexTestRunner, "stray_project_markers", classmethod(lambda cls: markers.pop(0))
    )
    monkeypatch.setattr(
        CodexTestRunner,
        "commands",
        classmethod(lambda cls, *a: [["cargo", "build"], ["cargo", "nextest", "run"]]),
    )
    called = []
    monkeypatch.setattr(
        runner_module.subprocess,
        "call",
        lambda cmd, **kw: called.append(cmd) or 2,
    )
    monkeypatch.setattr(CodexTestRunner, "accept_snapshots", classmethod(lambda cls, before: 0))
    assert CodexTestRunner.run(accept_snapshots=True) == 2
    assert len(called) == 1


def test_codex_test_runner_run_warns_when_the_temporary_root_is_not_tmp(tmp_path, monkeypatch):
    # The warning path of run(): the tests' directory lands somewhere other than /tmp.
    from collections import namedtuple

    monkeypatch.setattr(CodexTestRunner, "install_toolchain", classmethod(lambda cls, d: True))
    monkeypatch.setattr(runner_module, "BUILD_CACHE_DIR", str(tmp_path / "cache"))
    monkeypatch.setattr(runner_module, "TEST_SOURCE_DIR", str(tmp_path / "src"))
    monkeypatch.setattr(runner_module, "TEST_HOME_DIR", str(tmp_path / "home"))
    monkeypatch.setattr(tempfile, "tempdir", str(tmp_path))

    monkeypatch.setattr(
        runner_module.DesktopInstaller, "install_rust", classmethod(lambda cls: True)
    )
    Usage = namedtuple("Usage", ["total", "used", "free"])
    monkeypatch.setattr(
        runner_module.shutil,
        "disk_usage",
        lambda path: Usage(100 * 2**30, 0, 100 * 2**30),
    )
    monkeypatch.setattr(CodexTestRunner, "stray_project_markers", classmethod(lambda cls: []))
    monkeypatch.setattr(
        runner_module.CodexBrandedBuilder,
        "prepare_source",
        classmethod(lambda cls, d: True),
    )
    (tmp_path / "src" / "codex-rs").mkdir(parents=True)
    (tmp_path / "src" / "codex-rs" / "Cargo.toml").write_text(
        '[workspace.package]\nversion = "0.158.0"\n', encoding="utf-8"
    )
    monkeypatch.setattr(CodexTestRunner, "apply_test_overlay", classmethod(lambda cls, d: True))
    monkeypatch.setattr(
        runner_module.CodexBrandedBuilder,
        "fetch_rusty_v8",
        classmethod(lambda cls, d: {"RUSTY_V8_ARCHIVE": "/v8.a"}),
    )
    monkeypatch.setattr(CodexTestRunner, "ensure_nextest", classmethod(lambda cls: "/tools"))
    monkeypatch.setattr(
        CodexTestRunner,
        "commands",
        classmethod(lambda cls, *a: [["cargo", "build"], ["cargo", "nextest", "run"]]),
    )
    called = []
    monkeypatch.setattr(
        runner_module.subprocess,
        "call",
        lambda cmd, **kw: called.append(cmd) or 0,
    )
    monkeypatch.setattr(CodexTestRunner, "accept_snapshots", classmethod(lambda cls, before: 0))

    warnings = []
    if os.name == "nt":
        pytest.skip("CodexTestRunner.run uses POSIX fcntl flock on Linux build hosts")
    with patch.object(runner_module, "_say", lambda message: warnings.append(message)):
        status = CodexTestRunner.run()
    assert status == 0
    assert len(called) == 2
    temp_root_warning = [message for message in warnings if "Run with TMPDIR=/tmp" in message]
    assert temp_root_warning == [
        f"⚠️ The tests' temporary directory goes under {tmp_path}, not /tmp; about "
        "seventeen upstream tests (Unix socket paths, path decoding) fail there. "
        "Run with TMPDIR=/tmp."
    ]


def test_the_run_is_capped_in_memory_without_swap_and_is_the_first_the_kernel_kills(monkeypatch):
    # specs/DREAMFERENCE_RAGON_CODEX.md §7: a 24 GiB cap, and choom -n 1000 so an
    # out-of-memory kill takes the tests and not the desktop session.
    monkeypatch.setattr(runner_module.shutil, "which", lambda name: f"/usr/bin/{name}")
    command = CodexTestRunner.scoped(["cargo", "nextest", "run"], runner_module.DEFAULT_MEMORY_MAX)
    assert command[:4] == ["systemd-run", "--user", "--scope", "--quiet"]
    assert "MemoryMax=24G" in command and "MemorySwapMax=0" in command
    assert command[command.index("choom") :] == [
        "choom",
        "-n",
        "1000",
        "--",
        "cargo",
        "nextest",
        "run",
    ]
    # Without choom the cap still holds.
    monkeypatch.setattr(
        runner_module.shutil, "which", lambda name: None if name == "choom" else name
    )
    assert "choom" not in CodexTestRunner.scoped(["cargo"], "24G")


@pytest.mark.skipif(os.name == "nt", reason="POSIX signals")
def test_a_run_stopped_by_a_signal_says_so_instead_of_blaming_the_tests(
    tmp_path, monkeypatch, capfd
):
    # What systemd does to the scope at the memory cap: SIGTERM, in the middle of the test build.
    (tmp_path / "codex-rs").mkdir()
    monkeypatch.setattr(runner_module, "TEST_SOURCE_DIR", str(tmp_path))
    later = tmp_path / "later"
    commands = [["sh", "-c", "kill -TERM $$"], ["touch", str(later)]]
    monkeypatch.setattr(CodexTestRunner, "commands", classmethod(lambda cls, *a: commands))
    monkeypatch.setattr(CodexTestRunner, "scoped", classmethod(lambda cls, command, cap: command))
    status = CodexTestRunner._run_commands({}, dict(os.environ), memory_max="14G")
    said = "".join(capfd.readouterr())
    assert status == 143
    assert "stopped by SIGTERM" in said and "out of memory" not in said
    assert "Some upstream tests failed" not in said
    assert not later.exists()


@pytest.mark.parametrize(
    ("code", "result", "status"),
    [(-15, "oom-kill", 143), (-9, "oom-kill", 137), (101, "oom-kill", 101), (101, "success", 101)],
)
def test_a_run_stopped_at_the_memory_cap_says_it_ran_out_of_memory(
    tmp_path, monkeypatch, capfd, code, result, status
):
    # What systemd 255 does with a scope at its cap: SIGTERM to all of it (or the kernel's SIGKILL,
    # or Cargo reporting its killed compiler), and `Result=oom-kill` until `reset-failed`.
    monkeypatch.setattr(runner_module, "TEST_SOURCE_DIR", str(tmp_path))
    monkeypatch.setattr(runner_module.shutil, "which", lambda name: f"/usr/bin/{name}")
    commands = [["cargo", "build"], ["cargo", "nextest", "run"]]
    monkeypatch.setattr(CodexTestRunner, "commands", classmethod(lambda cls, *a: commands))
    started, asked = [], []
    monkeypatch.setattr(
        runner_module.subprocess, "call", lambda argv, **kw: started.append(argv) or code
    )
    monkeypatch.setattr(
        runner_module.subprocess,
        "run",
        lambda argv, **kw: (
            asked.append(argv) or subprocess.CompletedProcess(argv, 0, f"{result}\n", "")
        ),
    )
    assert CodexTestRunner._run_commands({}, {}, memory_max="14G") == status
    said = "".join(capfd.readouterr())
    capped = result == "oom-kill"
    assert ("ran out of memory (cap 14G)" in said) is capped
    assert ("Building the upstream test binaries failed" in said) is not capped
    # Nothing runs after the build that did not finish, and the scope it asks about is its own.
    assert len(started) == 1
    unit = next(arg for arg in started[0] if arg.startswith("--unit=")).removeprefix("--unit=")
    assert [argv[2] for argv in asked] == ["show", "reset-failed"][: 1 + capped]
    assert all(f"{unit}.scope" in argv for argv in asked)


def test_the_pinned_toolchain_is_installed_before_its_linker_is_looked_for(tmp_path, monkeypatch):
    # A machine that never built Codex, like a fresh CI runner: rustup fetches the pinned toolchain
    # at the first Cargo command in the workspace. The stand-in does that and nothing else.
    target = "aarch64-unknown-linux-gnu"
    rustup, tools, source = tmp_path / "rustup", tmp_path / "tools", tmp_path / "src"
    linker = rustup / f"toolchains/1.95.0-{target}/lib/rustlib/{target}/bin/gcc-ld"
    tools.mkdir()
    (source / "codex-rs").mkdir(parents=True)
    write_python_standin(
        tools,
        "cargo",
        "import pathlib, sys\n"
        f"if not pathlib.Path.cwd().samefile({str(source / 'codex-rs')!r}): sys.exit(1)\n"
        f"linker = pathlib.Path({str(linker)!r})\n"
        "linker.mkdir(parents=True, exist_ok=True)\n"
        "(linker / 'ld.lld').touch()\n",
    )
    monkeypatch.setenv("PATH", f"{tools}{os.pathsep}{os.environ['PATH']}")
    monkeypatch.setenv("RUSTUP_HOME", str(rustup))
    monkeypatch.setattr(runner_module, "TEST_SOURCE_DIR", str(source))
    builder = runner_module.CodexBrandedBuilder
    for owner, name, result in (
        (builder, "host_target", target),
        (builder, "prepare_source", True),
        (builder, "fetch_rusty_v8", {}),
        (CodexTestRunner, "reset_workspace_version", None),
        (CodexTestRunner, "apply_test_overlay", True),
        (CodexTestRunner, "ensure_nextest", str(tools)),
    ):
        monkeypatch.setattr(owner, name, classmethod(lambda cls, *a, r=result: r))

    rusty_v8, tools_dir = CodexTestRunner._prepare_test_tree()
    environment = CodexTestRunner.environment(rusty_v8, tools_dir, 4, str(tmp_path))
    assert f"-B{linker}" in environment["RUSTFLAGS"]

    write_python_standin(tools, "cargo", "raise SystemExit(1)")
    assert CodexTestRunner._prepare_test_tree() is None


def test_the_run_defaults_to_eight_tests_at_a_time_under_24g():
    assert runner_module.DEFAULT_TEST_THREADS == 8
    assert runner_module.DEFAULT_MEMORY_MAX == "24G"
    assert runner_module.TEST_BUILD_DISK_GIB == 40
    # The command line carries its own defaults; they must say the same.
    from dreamference.cli.dreamference_cli_controller import DreamferenceCLIController

    args = DreamferenceCLIController.build_parser().parse_args(["codex", "test"])
    assert args.test_threads == runner_module.DEFAULT_TEST_THREADS
    assert args.memory_max == runner_module.DEFAULT_MEMORY_MAX
    assert args.jobs == runner_module.DEFAULT_BUILD_JOBS


def test_the_test_build_keeps_no_debug_info_in_its_own_target_directory(tmp_path):
    environment = CodexTestRunner.environment({}, "/tools", 6, str(tmp_path))
    assert environment["CARGO_TARGET_DIR"] == runner_module.TEST_TARGET_DIR
    assert environment["CARGO_PROFILE_CI_TEST_DEBUG"] == "false"
    assert environment["CARGO_PROFILE_CI_TEST_STRIP"] == "debuginfo"


@pytest.mark.skipif(os.name == "nt", reason="the runner uses POSIX flock")
@pytest.mark.parametrize(("failing_test", "status"), [(False, 0), (True, 100)])
def test_the_typed_command_exits_non_zero_when_one_codex_test_fails(
    tmp_path, monkeypatch, failing_test, status
):
    # `ragon-admin codex test` as the dry run types it, down to a real `cargo` process: a stand-in
    # that fails one test the way nextest does (exit 100) and passes everything else.
    from dreamference.cli.dreamference_cli_controller import DreamferenceCLIController

    tools = tmp_path / "tools"
    tools.mkdir()
    code = 100 if failing_test else 0
    for name in ("cargo", "cargo-nextest"):
        (tools / name).write_text(
            f'#!/bin/sh\necho "$*" >> "{tmp_path}/calls"\n[ "$1" = nextest ] && exit {code}\nexit 0\n',
            encoding="utf-8",
        )
        (tools / name).chmod(0o755)
    source = tmp_path / "src"
    (source / "codex-rs").mkdir(parents=True)
    (source / "codex-rs" / "Cargo.toml").write_text(
        '[workspace.package]\nversion = "1"\n', encoding="utf-8"
    )
    monkeypatch.setenv("PATH", f"{tools}{os.pathsep}{os.environ['PATH']}")
    for name, value in (
        ("BUILD_CACHE_DIR", tmp_path / "cache"),
        ("TEST_SOURCE_DIR", source),
        ("TEST_TARGET_DIR", tmp_path / "target"),
        ("TEST_HOME_DIR", tmp_path / "home"),
    ):
        monkeypatch.setattr(runner_module, name, str(value))
    monkeypatch.setattr(
        runner_module.DesktopInstaller, "install_rust", classmethod(lambda cls: True)
    )
    builder = runner_module.CodexBrandedBuilder
    monkeypatch.setattr(builder, "prepare_source", classmethod(lambda cls, d: True))
    monkeypatch.setattr(builder, "fetch_rusty_v8", classmethod(lambda cls, d: {}))
    for name, result in (
        ("ensure_nextest", str(tools)),
        ("has_disk_space", True),
        ("apply_test_overlay", True),
        ("test_targets", ["grpc"]),
    ):
        monkeypatch.setattr(CodexTestRunner, name, classmethod(lambda cls, *a, r=result: r))
    # No systemd scope: this test is about the exit code, not the memory cap.
    monkeypatch.setattr(CodexTestRunner, "scoped", classmethod(lambda cls, command, cap: command))

    argv = ["codex", "test", "--jobs", "4", "--test-threads", "4", "--memory-max", "14G"]
    with pytest.raises(SystemExit) as stopped:
        DreamferenceCLIController.run_cli(["--config", str(tmp_path / "d.toml"), *argv])

    assert stopped.value.code == status
    calls = (tmp_path / "calls").read_text(encoding="utf-8").splitlines()
    # The toolchain first, or its linker is looked for before rustup has fetched it.
    assert calls[0] == "--version"
    assert calls[1].startswith("build ") and "--test-threads 4" in calls[2]


def test_an_overlay_on_a_network_share_is_found_under_its_extended_name(tmp_path, monkeypatch):
    r"""Win32 spells the long form of `\\server\share` as `\\?\UNC\server\share`."""
    overlay = tmp_path / "overlay"
    export = tmp_path / "export"
    snapshots = overlay / "tui"
    snapshots.mkdir(parents=True)
    (snapshots / "expected.snap").write_text("new", encoding="utf-8")
    monkeypatch.setattr(runner_module, "SNAPSHOT_OVERLAY_DIR", r"\\server\share\overlay")
    expected = export / "tui" / "expected.snap"
    expected.parent.mkdir(parents=True)
    expected.write_text("upstream", encoding="utf-8")

    local_paths = {r"\\?\UNC\server\share\overlay": overlay, r"\\?\C:\export": export}

    def fixture_path(first, *parts):
        return pathlib.Path(local_paths.get(first, first), *parts)

    def walk_overlay(path):
        return os.walk(local_paths[path])

    def relative_to_overlay(path, start):
        return os.path.relpath(path, local_paths[start])

    with monkeypatch.context() as windows:
        windows.setattr(runner_module, "pathlib", SimpleNamespace(Path=fixture_path))
        paths = SimpleNamespace(relpath=relative_to_overlay)
        windows.setattr(runner_module, "os", SimpleNamespace(walk=walk_overlay, path=paths))
        windows.setattr(builder_module, "os", SimpleNamespace(name="nt"))
        windows.setattr(builder_module, "Path", lambda path: SimpleNamespace(resolve=lambda: path))
        assert CodexTestRunner._copy_snapshot_overlay(r"C:\export")
        assert expected.read_text(encoding="utf-8") == "new"
        helper = builder_module.CodexBrandedBuilder._long_path
        assert helper(r"\\server\share\overlay") == r"\\?\UNC\server\share\overlay"
        assert helper(r"\\?\UNC\server\share") == r"\\?\UNC\server\share"
        assert helper(r"C:\export") == r"\\?\C:\export"
