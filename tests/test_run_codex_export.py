"""Fixtures used by proof run scripts."""

import os
import shutil
import subprocess
from pathlib import Path

import pytest

COMMON = Path(__file__).resolve().parents[1] / "runs" / "common.bash"


@pytest.mark.skipif(
    os.name == "nt" or shutil.which("bash") is None or shutil.which("git") is None,
    reason="the export helper needs Bash, Git and a directory symlink",
)
def test_export_codex_uses_its_own_checkout_when_source_is_linked(tmp_path: Path) -> None:
    upstream = tmp_path / "upstream"
    upstream.mkdir()
    subprocess.run(["git", "init", "-q", str(upstream)], check=True)
    subprocess.run(
        [
            "git",
            "-C",
            str(upstream),
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@example.invalid",
            "commit",
            "-qm",
            "Fixture",
            "--allow-empty",
        ],
        check=True,
    )
    subprocess.run(["git", "-C", str(upstream), "tag", "fixture"], check=True)

    source = tmp_path / "staged"
    adapter = source / "dreamference" / "runner"
    adapter.mkdir(parents=True)
    # The Git checkout is real. Only the later workspace preparation and V8 download are stubbed.
    (adapter / "codex_branded_builder.py").write_text(
        "CODEX_RELEASE_TAG = 'fixture'\n"
        "RELEASE_PROFILE_OVERRIDES = {}\n"
        "class CodexBrandedBuilder:\n"
        "    prepare_source = staticmethod(lambda _: True)\n"
        "    fetch_rusty_v8 = staticmethod(lambda _: {'FIXTURE_V8': 'ready'})\n",
        encoding="utf-8",
    )
    (source / ".gitmodules").write_text(
        f'[submodule "codex"]\n\tpath = codex\n\turl = {upstream.as_uri()}\n', encoding="utf-8"
    )
    shared = tmp_path / "shared"
    shared.mkdir()
    (source / "codex").symlink_to(shared, target_is_directory=True)
    fixture = tmp_path / "proof"
    completed = subprocess.run(
        ["bash", "-ec", 'source "$1"; export_codex; test "$FIXTURE_V8" = ready', "--", str(COMMON)],
        env={
            **os.environ,
            "RUN_REPO": str(source),
            "fixture": str(fixture),
            "GIT_ALLOW_PROTOCOL": "file",
        },
        capture_output=True,
        text=True,
        timeout=30,
        check=False,
    )
    assert completed.returncode == 0, completed.stderr
    copied = fixture / "source" / "codex"
    assert not copied.is_symlink()
    assert (copied / ".git").is_dir()
    assert not list(shared.iterdir())


@pytest.mark.skipif(
    os.name == "nt" or shutil.which("bash") is None,
    reason="the shared run fixture needs Bash",
)
@pytest.mark.xfail(strict=True, reason="bug #5175: sccache inherits the disposable TMPDIR")
def test_run_fixture_does_not_inherit_the_sccache_wrapper(tmp_path: Path) -> None:
    completed = subprocess.run(
        ["bash", str(COMMON.with_name("5175.sh"))],
        env={
            **os.environ,
            "RUN_REPO": str(COMMON.parents[1]),
            "RUN_EVIDENCE": str(tmp_path / "evidence"),
            "RUN_ISSUE": "5175",
            "RUN_PLATFORM": "fixture",
            "RUN_HEAD": "0" * 40,
            "TMPDIR": str(tmp_path),
        },
        capture_output=True,
        text=True,
        timeout=30,
        check=False,
    )
    assert completed.returncode == 0, completed.stderr
