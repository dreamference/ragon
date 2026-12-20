"""Tests for HostMountSources: the folders a `docker run` mounts are the user's, made first.

0.9.10 on a new account: `~/.cache/dreamference` did not exist, ragon-serve's `--plan-only` run
mounted it, Docker created it as root, and `server start` then failed with PermissionError.
"""

from __future__ import annotations

import os
import subprocess
from pathlib import Path

import pytest

from dreamference.config.host_mount_sources import HostMountSources
from dreamference.hardware import get_model_launch_overrides
from dreamference.hardware.model_matrix_registry import (
    DEFAULT_MODEL_ALIAS,
    ENGINE_RAGON,
    QWEN38_RAGON_IMAGE,
)
from dreamference.vllm_server.vllm_server_manager import VLLMServerManager

REPO = Path(__file__).resolve().parent.parent


@pytest.fixture
def fresh_home(tmp_path, monkeypatch) -> Path:
    """A home with no `~/.cache` at all, as on a new account."""
    home = tmp_path / "fresh"
    home.mkdir()
    monkeypatch.setenv("HOME", str(home))
    monkeypatch.setenv("USERPROFILE", str(home))
    assert Path.home() == home
    return home


def test_sources_reads_every_bind_mount_form_and_skips_named_volumes():
    argv = [
        "docker",
        "run",
        "-v",
        "/h/a:/a",
        "--volume",
        "/h/b:/b:ro",
        "--volume=/h/c:/c",
        "-v",
        "named-volume:/d",
        "--mount",
        "type=bind,source=/h/e,target=/e,readonly",
        "--mount=type=bind,src=/h/f,dst=/f",
        "--mount",
        "type=volume,source=vol,target=/g",
        "image",
    ]
    assert HostMountSources.sources(argv) == [
        Path(p) for p in ("/h/a", "/h/b", "/h/c", "/h/e", "/h/f")
    ]


def test_sources_parses_windows_drive_letter_bind_mounts():
    argv = [
        "docker",
        "run",
        "-v",
        r"C:\Users\alice\.cache:/root/.cache",
        "--volume",
        "D:/models/hub:/hub:ro",
        "--volume=E:\\work:/work",
        "--mount",
        r"type=bind,source=C:\Users\alice\src,target=/src,readonly",
        "-v",
        "named-volume:/d",
        "image",
    ]
    assert HostMountSources.sources(argv) == [
        Path(r"C:\Users\alice\.cache"),
        Path("D:/models/hub"),
        Path("E:\\work"),
        Path(r"C:\Users\alice\src"),
    ]


def test_a_fresh_home_gets_the_mounted_folders_as_the_user(fresh_home):
    cache = fresh_home / ".cache" / "dreamference"
    outside = fresh_home.parent / "elsewhere"
    argv = HostMountSources.ensure(
        ["docker", "run", "-v", f"{cache}:/root/.cache/dreamference", "-v", f"{outside}:/x", "i"]
    )
    assert argv[0] == "docker"
    assert cache.is_dir()
    if hasattr(os, "getuid"):
        assert (fresh_home / ".cache").stat().st_uid == os.getuid()
        assert cache.stat().st_uid == os.getuid()
    assert not outside.exists(), "a source outside the home is left to Docker"


def test_prepare_makes_the_cache_and_its_vllm_folder(fresh_home):
    HostMountSources.prepare()
    assert (fresh_home / ".cache" / "dreamference" / "vllm").is_dir()


def test_a_file_source_is_not_turned_into_a_folder(fresh_home):
    patch = fresh_home / ".cache" / "dreamference" / "sglang-patches" / "fix.py"
    patch.parent.mkdir(parents=True)
    patch.write_text("x = 1\n")
    HostMountSources.ensure(["docker", "run", "-v", f"{patch}:/app/fix.py:ro", "i"])
    assert patch.is_file()


@pytest.mark.skipif(
    not hasattr(os, "getuid") or os.getuid() == 0,
    reason="POSIX directory mode 0555 does not block writes for root or on Windows",
)
def test_a_folder_left_root_owned_names_the_chown_and_changes_nothing(fresh_home):
    cache = fresh_home / ".cache" / "dreamference"
    cache.mkdir(parents=True)
    cache.chmod(0o555)  # what a user hit by 0.9.10 has: a folder they cannot write into
    try:
        with pytest.raises(PermissionError) as raised:
            HostMountSources.prepare()
        message = str(raised.value)
        assert message.rstrip().endswith(f" {cache}")
        assert "sudo chown -R " in message
        assert not (cache / "vllm").exists()
        assert cache.stat().st_mode & 0o777 == 0o555, "nothing is chowned or chmodded silently"
    finally:
        cache.chmod(0o755)


@pytest.mark.skipif(
    not hasattr(os, "getuid") or os.getuid() == 0,
    reason="POSIX directory mode 0555 does not block writes for root or on Windows",
)
def test_an_existing_folder_the_user_cannot_write_is_left_alone_when_nothing_is_made_in_it(
    fresh_home,
):
    hub = fresh_home / ".cache" / "huggingface" / "hub"
    hub.mkdir(parents=True)
    hub.chmod(0o555)  # a container made it, and the gate mounts it read-only: a working node
    try:
        HostMountSources.ensure(["docker", "run", "-v", f"{hub}:/hub:ro", "image"])
        with pytest.raises(PermissionError) as raised:
            HostMountSources.ensure(["docker", "run", "-v", f"{hub / 'new'}:/new", "image"])
        assert str(raised.value).rstrip().endswith(f" {hub}")
    finally:
        hub.chmod(0o755)


def test_the_plan_run_finds_the_cache_folder_already_made_by_the_user(fresh_home, monkeypatch):
    seen: list[bool] = []

    def run(cmd, **kw):
        # Docker would create a missing source as root here: it must exist before this call.
        seen.append((fresh_home / ".cache" / "dreamference").is_dir())
        return subprocess.CompletedProcess(cmd, 0, stdout='{"planned_bytes": 1}\n', stderr="")

    monkeypatch.setattr("dreamference.vllm_server.vllm_server_manager.subprocess.run", run)
    recipe = get_model_launch_overrides(DEFAULT_MODEL_ALIAS, ENGINE_RAGON)
    VLLMServerManager.ragon_serve_plan(QWEN38_RAGON_IMAGE, DEFAULT_MODEL_ALIAS, recipe)
    assert seen == [True]
    if hasattr(os, "getuid"):
        assert (fresh_home / ".cache" / "dreamference").stat().st_uid == os.getuid()


def test_the_docker_run_prefix_makes_the_folders_before_the_command_is_built(fresh_home):
    recipe = get_model_launch_overrides(DEFAULT_MODEL_ALIAS, ENGINE_RAGON)
    cmd = VLLMServerManager()._docker_run_prefix(8000, 0.8, recipe, None)
    assert f"{fresh_home / '.cache' / 'dreamference'}:/root/.cache/dreamference" in cmd
    assert (fresh_home / ".cache" / "dreamference" / "vllm").is_dir()


def test_install_sh_makes_the_cache_folder_before_the_model_download_and_server_start():
    text = (REPO / "install.sh").read_text(encoding="utf-8")
    made = text.index('mkdir -p "$HOME/.cache/dreamference/vllm"')
    assert made < text.index("with_docker model download")
    assert made < text.index("with_docker server start")
    assert "sudo chown -R $(id -un):$(id -gn) $HOME/.cache/dreamference" in text


def test_server_start_shows_the_chown_line_without_a_traceback(capsys):
    from unittest import mock

    from dreamference.cli.dreamference_cli_controller import DreamferenceCLIController

    manager = mock.MagicMock()
    manager.start_server.side_effect = PermissionError(
        "❌ /home/u/.cache/dreamference belongs to root\n    sudo chown -R u:u /home/u/.cache/dreamference"
    )
    with pytest.raises(SystemExit) as exited:
        DreamferenceCLIController._launch_model_server(
            manager, mock.MagicMock(), mock.MagicMock(), None
        )
    assert exited.value.code == 1
    assert "sudo chown -R u:u /home/u/.cache/dreamference" in capsys.readouterr().out
