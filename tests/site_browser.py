"""The browser the site tests drive, the same choice for every one of them (tracker #1445).

`CHROME` when it is set, then the Chromium that Playwright installed for this user, then
google-chrome or chromium on the PATH. Never a snap: its confinement cuts the debugging pipe and
hides the test's own files, so a page that is right would look broken.
"""

from __future__ import annotations

import os
import shutil
from pathlib import Path

import pytest

try:
    import pwd
except ImportError:  # Windows
    pwd = None  # type: ignore[assignment]

ON_PATH = ("google-chrome", "google-chrome-stable", "chromium", "chromium-browser")
HOW = "run `npx playwright install chromium`, or set CHROME to a Chrome or Chromium that is no snap"
# The Ubuntu package chromium-browser is a small script that starts the snap.
SCRIPT_MAX = 65536


def is_snap(binary: str) -> bool:
    """Whether the program is a snap, or a script that starts one."""
    path = Path(binary)
    if "snap" in path.parts[:2] or path.resolve().name == "snap":
        return True
    if path.stat().st_size > SCRIPT_MAX:
        return False
    text = path.read_bytes()
    return text.startswith(b"#!") and b"/snap/bin/" in text


def playwright_chromium(browsers: Path) -> str | None:
    """The newest Chromium of a Playwright browser folder (Linux; elsewhere the PATH is asked)."""
    found = [
        (int(folder.name.rpartition("-")[2]), str(program))
        for folder in browsers.glob("chromium-[0-9]*")
        for program in folder.glob("chrome-linux*/chrome")
        if os.access(program, os.X_OK)
    ]
    return max(found)[1] if found else None


def browser_folder() -> Path:
    """Where Playwright keeps its browsers; the account's own home, whatever HOME a test has."""
    named = os.environ.get("PLAYWRIGHT_BROWSERS_PATH")
    home = Path.home() if pwd is None else Path(pwd.getpwuid(os.getuid()).pw_dir)
    return Path(named) if named else home / ".cache" / "ms-playwright"


def site_browser() -> str:
    """The browser's program; the test is skipped in one line when this machine has none to drive."""
    named = os.environ.get("CHROME")
    if named:
        program = shutil.which(named)
        if program is None:
            pytest.fail(f"CHROME names no program: {named}", pytrace=False)
        if is_snap(program):
            pytest.fail(f"CHROME names a snap, which the tests cannot drive: {HOW}", pytrace=False)
        return program
    installed = playwright_chromium(browser_folder())
    if installed:
        return installed
    programs = [program for name in ON_PATH if (program := shutil.which(name))]
    for program in programs:
        if not is_snap(program):
            return program
    if programs:
        pytest.skip(f"{programs[0]} is a snap, which the tests cannot drive: {HOW}")
    pytest.skip(f"no Chrome or Chromium: {HOW}")
