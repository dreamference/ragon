"""Which browser the site tests take, and what they say when this machine has only a snap (#1445)."""

from __future__ import annotations

import sys
from pathlib import Path

import pytest
import site_browser

pytestmark = pytest.mark.skipif(sys.platform == "win32", reason="makes POSIX programs and links")

SKIPPED = pytest.skip.Exception
FAILED = pytest.fail.Exception


def _program(path: Path, text: str = "#!/bin/sh\nexit 0\n") -> str:
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(text, encoding="utf-8")
    path.chmod(0o755)
    return str(path)


@pytest.fixture
def machine(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> Path:
    """A machine with an empty PATH folder `bin`, no `CHROME` and no Playwright browser."""
    (tmp_path / "bin").mkdir()
    monkeypatch.setenv("PATH", str(tmp_path / "bin"))
    monkeypatch.setenv("PLAYWRIGHT_BROWSERS_PATH", str(tmp_path / "browsers"))
    monkeypatch.delenv("CHROME", raising=False)
    monkeypatch.delenv("RAGON_REQUIRE_CHROME", raising=False)
    monkeypatch.delenv("GITHUB_ACTIONS", raising=False)
    return tmp_path


def _snap(machine: Path, name: str) -> str:
    """As snapd installs one: a link in the PATH to the one `snap` program."""
    snap = machine / "usr" / "snap"
    if not snap.exists():
        _program(snap)
    link = machine / "bin" / name
    link.symlink_to(snap)
    return str(link)


def test_chrome_then_playwright_then_the_path(
    machine: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    plain = _program(machine / "bin" / "google-chrome")
    assert site_browser.site_browser() == plain
    _program(machine / "browsers" / "chromium-999" / "chrome-linux" / "chrome")
    newest = _program(machine / "browsers" / "chromium-1243" / "chrome-linux-arm64" / "chrome")
    _program(machine / "browsers" / "chromium_headless_shell-2000" / "chrome-linux" / "chrome")
    assert site_browser.site_browser() == newest
    named = _program(machine / "own" / "chrome")
    monkeypatch.setenv("CHROME", named)
    assert site_browser.site_browser() == named


def test_a_snap_is_passed_over_for_a_browser_that_is_none(machine: Path) -> None:
    _snap(machine, "google-chrome")
    plain = _program(machine / "bin" / "chromium")
    assert site_browser.site_browser() == plain


@pytest.mark.parametrize("kind", ["link", "script"])
def test_a_machine_with_only_a_snap_says_so_in_one_line(machine: Path, kind: str) -> None:
    if kind == "link":
        program = _snap(machine, "chromium")
    else:
        program = _program(
            machine / "bin" / "chromium-browser", '#!/bin/sh\nexec /snap/bin/chromium "$@"\n'
        )
    with pytest.raises(SKIPPED) as said:
        site_browser.site_browser()
    line = str(said.value)
    assert line.startswith(f"{program} is a snap") and "CHROME" in line and "\n" not in line


def test_a_machine_without_a_browser_says_what_to_install(machine: Path) -> None:
    with pytest.raises(SKIPPED, match="no Chrome or Chromium: run `npx playwright install"):
        site_browser.site_browser()


@pytest.mark.parametrize(
    ("name", "value"), [("RAGON_REQUIRE_CHROME", "1"), ("GITHUB_ACTIONS", "true")]
)
def test_a_gate_that_needs_the_browser_fails_on_a_machine_without_one(
    machine: Path, monkeypatch: pytest.MonkeyPatch, name: str, value: str
) -> None:
    monkeypatch.setenv(name, value)
    with pytest.raises(FAILED, match="no Chrome or Chromium"):
        site_browser.site_browser()
    _snap(machine, "chromium")
    with pytest.raises(FAILED, match="is a snap"):
        site_browser.site_browser()


def test_a_chrome_that_cannot_be_used_fails_and_is_not_skipped(
    machine: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    monkeypatch.setenv("CHROME", str(machine / "missing"))
    with pytest.raises(FAILED, match="CHROME names no program"):
        site_browser.site_browser()
    monkeypatch.setenv("CHROME", _snap(machine, "chromium"))
    with pytest.raises(FAILED, match="CHROME names a snap"):
        site_browser.site_browser()


LACKS_A_LIBRARY = """#!/bin/sh
echo "$0: error while loading shared libraries: libatk-1.0.so.0: cannot open shared object file" >&2
exit 127
"""


def test_a_browser_that_does_not_start_is_passed_over(machine: Path) -> None:
    _program(machine / "browsers" / "chromium-1243" / "chrome-linux" / "chrome", LACKS_A_LIBRARY)
    plain = _program(machine / "bin" / "chromium")
    assert site_browser.site_browser() == plain


@pytest.mark.parametrize("where", ["browsers/chromium-1243/chrome-linux64/chrome", "bin/chromium"])
def test_a_machine_whose_browser_does_not_start_says_why_in_one_line(
    machine: Path, monkeypatch: pytest.MonkeyPatch, where: str
) -> None:
    monkeypatch.delenv("GITHUB_ACTIONS", raising=False)
    program = _program(machine / where, LACKS_A_LIBRARY)
    with pytest.raises(SKIPPED) as said:
        site_browser.site_browser()
    line = str(said.value)
    assert line.startswith(f"{program} does not start") and "\n" not in line
    assert "libatk-1.0.so.0" in line and "npx playwright install-deps chromium" in line


def test_a_browser_that_does_not_start_is_a_failure_in_ci_and_when_named(
    machine: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    program = _program(machine / "bin" / "chromium", LACKS_A_LIBRARY)
    monkeypatch.setenv("GITHUB_ACTIONS", "true")
    with pytest.raises(FAILED, match=r"does not start.*libatk"):
        site_browser.site_browser()
    monkeypatch.delenv("GITHUB_ACTIONS")
    monkeypatch.setenv("CHROME", program)
    with pytest.raises(FAILED, match=r"does not start.*libatk"):
        site_browser.site_browser()


def test_every_site_test_that_starts_a_browser_takes_it_from_here() -> None:
    own = {"test_site_browser.py", "test_site_quality.py"}
    for path in Path(__file__).parent.glob("test_site_*.py"):
        text = path.read_text(encoding="utf-8")
        if path.name in own:
            continue
        assert "find_chrome" not in text, path.name
        assert not any(f'which("{name}")' in text for name in site_browser.ON_PATH), path.name
