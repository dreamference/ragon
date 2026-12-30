"""Tests for the MCP server's web tools: they run `ragon-search` and `ragon-fetch`, here stand-ins."""

import json
import os
import re
import shutil
import stat
import subprocess
import sys
from pathlib import Path

import pytest

from dreamference.mcp_server import web_tools
from dreamference.mcp_server.web_tools import WebTools

REPO = Path(__file__).resolve().parent.parent


def _find_win_sh() -> str | None:
    if os.name != "nt":
        return None
    found = shutil.which("sh")
    if found:
        return found
    git_exe = shutil.which("git")
    if not git_exe:
        return None
    cand = Path(git_exe).resolve().parents[1] / "bin" / "sh.exe"
    return str(cand) if cand.is_file() else None


@pytest.fixture
def bindir(tmp_path, monkeypatch):
    """A directory that is the whole PATH, and a way to put a stand-in program in it."""
    sh_exe = _find_win_sh()
    monkeypatch.setattr(web_tools, "BINARY_DIRS", ())
    monkeypatch.setenv("PATH", str(tmp_path))
    monkeypatch.setattr(WebTools, "airgapped_level", classmethod(lambda cls: "off"))

    def install(name: str, body: str) -> Path:
        if os.name == "nt":
            cmd_path = tmp_path / f"{name}.cmd"
            if body.strip() == "while :; do :; done":
                cmd_path.write_text("@echo off\r\n:loop\r\ngoto loop\r\n", encoding="utf-8")
                return cmd_path
            assert sh_exe is not None, "Git for Windows sh.exe is required for stand-ins"
            sh_path = tmp_path / f"{name}.sh"
            sh_path.write_text("#!/bin/sh\n" + body, encoding="utf-8")
            cmd_path.write_text(f'@"{sh_exe}" "{sh_path}" %*\r\n', encoding="utf-8")
            return cmd_path
        path = tmp_path / name
        path.write_text("#!/bin/sh\n" + body, encoding="utf-8")
        path.chmod(path.stat().st_mode | stat.S_IXUSR)
        return path

    install.dir = tmp_path
    return install


def argv_echo(name: str, out: Path) -> str:
    """A script body that records its arguments, one per line, and prints a fixed object."""
    return f'printf "%s\\n" "$@" > \'{out.as_posix()}\'\n'


def test_the_tools_pass_on_what_the_programs_print_unchanged(bindir):
    reply = {"query": "q", "result_count": 1, "answers": [], "results": [{"url": "https://a.dev"}]}
    bindir("ragon-search", f"echo '{json.dumps(reply)}'\n")
    assert WebTools.search("q") == reply


def test_search_sends_its_options_as_the_program_takes_them(bindir):
    out = bindir.dir / "argv"
    bindir("ragon-search", argv_echo("s", out) + 'echo "{}"\n')
    WebTools.search("-rf docs", 3, "social", "pt", "week")
    assert out.read_text(encoding="utf-8").split("\n")[:-1] == [
        "--json", "-n", "3", "-c", "social", "-l", "pt", "-t", "week", "--", "-rf docs",
    ]  # fmt: skip
    WebTools.search("x")
    assert "-l" not in out.read_text(encoding="utf-8") and "-t" not in out.read_text(
        encoding="utf-8"
    )


def test_fetch_clamps_the_limit_and_adds_the_source_to_cite(bindir):
    out = bindir.dir / "argv"
    page = {"url": "u", "final_url": "https://example.org/final", "status": 200, "text": "t"}
    bindir("ragon-fetch", argv_echo("f", out) + f"echo '{json.dumps(page)}'\n")
    outcome = WebTools.fetch("u", 10**9)
    assert outcome == {**page, "source": "https://example.org/final"}
    assert out.read_text(encoding="utf-8").split("\n")[:5] == [
        "--json",
        "--max-chars",
        "100000",
        "--",
        "u",
    ]


def test_a_program_that_reports_an_error_has_its_wording_returned_as_it_is(bindir):
    wording = "SearXNG could not reach any search engine: brave: blocked"
    bindir("ragon-search", f"echo '{json.dumps({'error': wording})}'\nexit 1\n")
    assert WebTools.search("q") == {"error": wording}


def test_a_missing_program_is_said_with_what_installs_it(bindir):
    for outcome in (WebTools.search("q"), WebTools.fetch("https://example.org")):
        assert "is not installed" in outcome["error"] and "codex build" in outcome["error"]


def test_a_program_that_prints_nothing_readable_is_said_with_its_exit(bindir):
    bindir("ragon-fetch", "echo oops >&2\nexit 3\n")
    outcome = WebTools.fetch("https://example.org")
    assert outcome["url"] == "https://example.org"
    assert "exit 3" in outcome["error"] and "oops" in outcome["error"]


def test_a_program_that_takes_too_long_is_stopped_and_said(bindir, monkeypatch):
    monkeypatch.setattr(web_tools, "PROCESS_TIMEOUT_S", 0.3)
    bindir("ragon-search", "while :; do :; done\n")
    assert "took longer" in WebTools.search("q")["error"]


def test_at_air_gap_on_or_with_an_empty_query_nothing_is_run(bindir, monkeypatch):
    marker = bindir.dir / "ran"
    for name in ("ragon-search", "ragon-fetch"):
        bindir(name, f"touch '{marker.as_posix()}'\necho '{{}}'\n")
    assert WebTools.search("   ")["error"] == "empty query"
    monkeypatch.setattr(WebTools, "airgapped_level", classmethod(lambda cls: "on"))
    for outcome in (WebTools.fetch("https://example.org"), WebTools.search("q")):
        assert outcome["airgapped"] == "on" and outcome["error"] == web_tools.AIRGAPPED_ON_MESSAGE
    assert not marker.exists()


def test_a_program_beside_ragon_is_found_when_path_does_not_name_it(bindir, monkeypatch):
    monkeypatch.setenv("PATH", str(bindir.dir / "nowhere"))
    monkeypatch.setattr(web_tools, "BINARY_DIRS", (str(bindir.dir),))
    bindir("ragon-search", "echo '{\"result_count\": 0}'\n")
    assert WebTools.search("q") == {"result_count": 0}


def test_the_fields_the_tools_hand_back_are_the_ones_the_programs_document():
    """Parity pin: the MCP page keys are the program's `--json` keys, plus the `source` to cite."""
    source = REPO / "ragon-web-rs" / "src" / "bin" / "ragon-fetch.rs"
    if not source.is_file():
        pytest.skip("a release install has no ragon-web-rs sources")
    documented = re.search(r"Emit JSON \(([^)]*)\)", source.read_text(encoding="utf-8"))
    assert documented, "ragon-fetch's --json help no longer lists its fields"
    fields = {name.strip() for name in documented.group(1).split(",")}
    assert fields == {"url", "final_url", "status", "content_type", "title", "text", "truncated"}
    assert "source" in (web_tools.__doc__ or "") and "source" in WebTools.fetch.__doc__


def _under_an_ansi_locale(tmp_path, program: str, code: str) -> str:
    """Runs `code` in an interpreter whose locale encoding is not UTF-8, beside a program that prints UTF-8.

    `argv[1]` of the code is the folder that holds the program; its name is `program`.
    """
    (tmp_path / "bin").mkdir()
    stand_in = tmp_path / "bin" / program
    body = '{"text": "K\\303\\266ln \\342\\200\\223 \\346\\235\\261", "rows": [{"detail": "fn K\\303\\266ln"}]}'
    stand_in.write_text(f"#!/bin/sh\nprintf '{body}'\n", encoding="ascii")
    stand_in.chmod(stand_in.stat().st_mode | stat.S_IXUSR)
    env = {
        **os.environ,
        "LC_ALL": "C",
        "PYTHONUTF8": "0",
        "PYTHONCOERCECLOCALE": "0",
        "PYTHONPATH": str(REPO),
        "PATH": str(tmp_path / "bin") + os.pathsep + os.environ.get("PATH", ""),
    }
    guard = "import locale, sys\nassert 'utf' not in locale.getpreferredencoding(False).lower()\n"
    done = subprocess.run(
        [sys.executable, "-c", guard + code, str(tmp_path)], env=env, capture_output=True, check=False
    )
    assert done.returncode == 0, done.stderr.decode("utf-8", "replace")
    return done.stdout.decode("ascii")


@pytest.mark.skipif(os.name == "nt", reason="the stand-in program is a shell script")
@pytest.mark.xfail(strict=True, reason="bug #6232: web results are read in the locale encoding")
def test_utf8_output_survives_an_ansi_locale(tmp_path):
    code = (
        "from dreamference.mcp_server.web_tools import WebTools\n"
        "print(ascii(WebTools._run('ragon-fetch', [], {})['text']))\n"
    )
    out = _under_an_ansi_locale(tmp_path, "ragon-fetch", code)
    assert out.strip() == ascii("K\u00f6ln \u2013 \u6771")


@pytest.mark.skipif(os.name == "nt", reason="the stand-in program is a shell script")
@pytest.mark.xfail(strict=True, reason="bug #6232: code search results are read in the locale encoding")
def test_code_search_output_survives_an_ansi_locale(tmp_path):
    code = (
        "from dreamference.mcp_server import code_index_search\n"
        "code_index_search.INSTALL_DIR = sys.argv[1]\n"
        "rows = code_index_search.CodeIndexSearch.search('loader')\n"
        "print(ascii([row['symbol'] for row in rows or []]))\n"
    )
    out = _under_an_ansi_locale(tmp_path, "ragon-code", code)
    assert out.strip() == ascii(["K\u00f6ln"])
