"""Opt-in CI smoke test for the managed browser and the installed admin command."""

import os
import shutil
import subprocess
import sys
import sysconfig
import urllib.request
from pathlib import Path
from typing import Final

import pytest

from dreamference.runner.clean_browser_installer import CleanBrowserInstaller

CLI_TIMEOUT: Final = 180
DOWNLOAD_TIMEOUT: Final = 60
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


def _pinned_archive(tmp_path: Path, pin: dict[str, str]) -> Path:
    # The build queue is offline. It may supply the same public archive ahead of time; the
    # actual CLI verifies its bytes against the production SHA-256 in either case.
    staged = os.environ.get("RAGON_TEST_MANAGED_BROWSER_ARCHIVE")
    if staged:
        return Path(staged)
    archive = tmp_path / pin["archive_name"]
    with (
        urllib.request.urlopen(pin["url"], timeout=DOWNLOAD_TIMEOUT) as source,
        archive.open("wb") as target,
    ):
        shutil.copyfileobj(source, target)
    return archive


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
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    home = tmp_path / "ragon"
    monkeypatch.chdir(tmp_path)
    monkeypatch.setenv("CODEX_HOME", str(home))
    monkeypatch.setenv("PYTHONUTF8", "1")
    monkeypatch.setenv("PYTHONIOENCODING", "utf-8")

    before = _admin("status")
    pin = CleanBrowserInstaller.pin_for()
    assert pin is not None, f"Missing managed-browser pin: {before.strip()}"
    bin_dir = home / "browser" / "bin"
    assert f"Pinned clean browser ({pin['version']}) is not installed in {bin_dir}" in before

    archive = _pinned_archive(tmp_path, pin)
    _admin("install", "--from", str(archive))
    browser = bin_dir / pin["relative_executable"]
    after = _admin("status")
    assert f"Pinned clean browser ({pin['version']}): {browser}" in after
    assert browser.is_file()

    if sys.platform == "win32":
        _check_headless(browser, tmp_path)
