"""The landing gate requires the browser that renders the site's header."""

from pathlib import Path

import pytest

pytest_plugins = ("pytester",)


def test_the_landing_gate_errors_when_the_header_cannot_render(
    pytester: pytest.Pytester, monkeypatch: pytest.MonkeyPatch
) -> None:
    pytester.syspathinsert(Path(__file__).parent)
    pytester.makepyfile(
        """
        from test_site_nav_overlap import chrome

        def test_render(chrome):
            pass
        """
    )
    monkeypatch.setenv("RAGON_REQUIRE_CHROME", "1")
    monkeypatch.delenv("CHROME", raising=False)
    monkeypatch.setenv("PLAYWRIGHT_BROWSERS_PATH", str(pytester.path / "no-browsers"))
    empty_path = pytester.path / "empty-path"
    empty_path.mkdir()
    monkeypatch.setenv("PATH", str(empty_path))
    monkeypatch.delenv("PYTEST_ADDOPTS", raising=False)
    result = pytester.runpytest_inprocess("-q", "-rs", "--color=no")
    result.assert_outcomes(errors=1)
    result.stdout.fnmatch_lines(["*no Chrome or Chromium*"])
