"""Opt-in CI smoke test for the managed browser and the installed admin command."""

import os
import shutil
import subprocess
import sys
import sysconfig
from pathlib import Path
from typing import Final

import pytest

from dreamference.runner.clean_browser_installer import (
    WINDOWS_MANAGED_BROWSER_ENV,
    CleanBrowserInstaller,
)
from dreamference.runner.codex_branded_builder import CodexBrandedBuilder

CLI_TIMEOUT: Final = 420
HEADLESS_TIMEOUT: Final = 60
PNG_SIGNATURE: Final = b"\x89PNG\r\n\x1a\n"


def _admin(*args: str) -> str:
    name = "ragon-admin.exe" if sys.platform == "win32" else "ragon-admin"
    cli = Path(sysconfig.get_path("scripts")) / name
    result = subprocess.run(
        [str(cli), "browser", *args],
        capture_output=True,
        encoding="utf-8",
        timeout=CLI_TIMEOUT,
        check=False,
    )
    assert result.returncode == 0, f"{args}: {result.stdout}\n{result.stderr}"
    return result.stdout


def _check_headless(browser: Path, tmp_path: Path) -> None:
    screenshot = tmp_path / "managed-browser.png"
    result = subprocess.run(
        [
            str(browser),
            "--headless",
            f"--user-data-dir={tmp_path / 'profile'}",
            "--no-first-run",
            "--disable-background-networking",
            "--disable-component-update",
            f"--screenshot={screenshot}",
            "data:text/html,<title>Managed browser smoke test</title><p>Managed browser</p>",
        ],
        capture_output=True,
        encoding="utf-8",
        errors="replace",
        timeout=HEADLESS_TIMEOUT,
        check=False,
    )
    assert result.returncode == 0, f"{result.stdout}\n{result.stderr}"
    assert screenshot.is_file(), f"Headless browser produced no screenshot: {result.stderr}"
    with screenshot.open("rb") as image:
        assert image.read(len(PNG_SIGNATURE)) == PNG_SIGNATURE


@pytest.mark.skipif(
    os.environ.get("RAGON_TEST_MANAGED_BROWSER") != "1",
    reason="requires the pinned public Chrome for Testing archive",
)
def test_managed_browser_install_and_status(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch, fake_ragon_airgapped: str
) -> None:
    home = tmp_path / "ragon"
    monkeypatch.chdir(tmp_path)
    monkeypatch.setenv("CODEX_HOME", str(home))
    monkeypatch.delenv("PYTHONPATH", raising=False)
    monkeypatch.setenv("PYTHONUTF8", "1")
    monkeypatch.setenv("PYTHONIOENCODING", "utf-8")

    # The installed Python CLI runs in a child, so it cannot see conftest's resolver monkeypatch.
    # Supply the fixture executable at the child CLI's normal lookup path in the isolated home.
    resolver = Path(CodexBrandedBuilder.executable_path())
    assert resolver.is_relative_to(Path.home())
    resolver.parent.mkdir(parents=True, exist_ok=True)
    shutil.copy2(fake_ragon_airgapped, resolver)

    if sys.platform == "win32":
        monkeypatch.setenv(WINDOWS_MANAGED_BROWSER_ENV, "1")

    before = _admin("status")
    pin = CleanBrowserInstaller.pin_for()
    assert pin is not None, f"Missing managed-browser pin: {before.strip()}"
    bin_dir = home / "browser" / "bin"
    assert (
        f"⚠️  Pinned clean browser ({pin['version']}) is not installed in "
        f"{bin_dir} (`ragon-admin browser install`)."
    ) in before.splitlines()

    staged = os.environ.get("RAGON_TEST_MANAGED_BROWSER_ARCHIVE")
    if staged:
        _admin("install", "--from", staged)
    else:
        _admin("install")
    browser = bin_dir / pin["relative_executable"]
    after = _admin("status")
    assert f"✅ Pinned clean browser ({pin['version']}): {browser}" in after.splitlines()
    assert browser.is_file()

    if sys.platform == "win32":
        _check_headless(browser, tmp_path)
