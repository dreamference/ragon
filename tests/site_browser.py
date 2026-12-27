"""The browser the site tests drive, the same choice for every one of them (tracker #1445).

`CHROME` when it is set, then the Chromium that Playwright installed for this user, then
google-chrome or chromium on the PATH. Never a snap: its confinement cuts the debugging pipe and
hides the test's own files, so a page that is right would look broken. Nor one that does not start,
as on a machine without its system libraries (tracker #1713).
"""

from __future__ import annotations

import functools
import os
import shutil
import subprocess
import tempfile
from pathlib import Path
from typing import NoReturn

import pytest

try:
    import pwd
except ImportError:  # Windows
    pwd = None  # type: ignore[assignment]

ON_PATH = ("google-chrome", "google-chrome-stable", "chromium", "chromium-browser")
HOW = "run `npx playwright install chromium`, or set CHROME to a Chrome or Chromium that is no snap"
LIBRARIES = "install its system libraries (`npx playwright install-deps chromium`)"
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


@functools.cache
def start_fault(program: str) -> str | None:
    """Why the browser does not start, in one line, or None. A slow start is left to the tests to judge."""
    with tempfile.TemporaryDirectory(ignore_cleanup_errors=True) as profile:
        flags = ("--headless=new", "--no-sandbox", f"--user-data-dir={profile}", "--dump-dom")
        try:
            ran = subprocess.run(
                [program, *flags, "about:blank"],
                stdin=subprocess.DEVNULL,
                capture_output=True,
                text=True,
                errors="replace",
                timeout=60,
                check=False,
            )
        except subprocess.TimeoutExpired:
            return None
        except OSError as error:
            return f"{program} does not start: {error.strerror}"
    if ran.returncode == 0:
        return None
    said = ran.stderr.strip().splitlines() or [f"exit {ran.returncode}"]
    return f"{program} does not start: {said[-1]}: {LIBRARIES}"


def _required() -> bool:
    """A gate that needs the browser: CI, or a run with RAGON_REQUIRE_CHROME=1 (tracker #2701)."""
    return (
        os.environ.get("RAGON_REQUIRE_CHROME") == "1" or os.environ.get("GITHUB_ACTIONS") == "true"
    )


def _none_to_drive(message: str) -> NoReturn:
    """No browser to drive: a skip on a developer machine, a failure where the gate requires one."""
    if _required():
        pytest.fail(message, pytrace=False)
    pytest.skip(message)


def site_browser() -> str:
    """The browser's program; the test is skipped in one line when this machine has none to drive.

    In CI, or with RAGON_REQUIRE_CHROME=1 (set it for a landing suite), a missing browser, or one
    that does not start, is a failure: a skipped render test must not let a red main land.
    """
    named = os.environ.get("CHROME")
    if named:
        program = shutil.which(named)
        if program is None:
            pytest.fail(f"CHROME names no program: {named}", pytrace=False)
        if is_snap(program):
            pytest.fail(f"CHROME names a snap, which the tests cannot drive: {HOW}", pytrace=False)
        if fault := start_fault(program):
            pytest.fail(f"CHROME names a browser that does not start: {fault}", pytrace=False)
        return program
    installed = playwright_chromium(browser_folder())
    programs = [program for name in ON_PATH if (program := shutil.which(name))]
    faults = []
    for program in ([installed] if installed else []) + [p for p in programs if not is_snap(p)]:
        fault = start_fault(program)
        if fault is None:
            return program
        faults.append(fault)
    if faults:
        _none_to_drive(faults[0])
    if programs:
        _none_to_drive(f"{programs[0]} is a snap, which the tests cannot drive: {HOW}")
    _none_to_drive(f"no Chrome or Chromium: {HOW}")
