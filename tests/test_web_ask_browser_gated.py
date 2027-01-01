"""The browser Ask paths on a real node (audit rows 63 and 64): gated, run by the release check.

Both need what this suite does not have: a node with a running app-server and a model. They run
when the release check sets the variables below; without them they skip.

* Row 63, RAGON_ASK_CHAT_URL / RAGON_ASK_CHAT_LOGIN / RAGON_ASK_CHAT_MODULES: the installed page's
  composer sends a message and shows the streamed answer, which survives a reload.
* Candidate Ask: RAGON_ASK_ENGINE_PORT, RAGON_E2E_RAGON and RAGON_E2E_PLAYWRIGHT_DIR
  start a fresh packaged web process with real accounts and the resident loopback engine.
* Row 64, RAGON_ASK_CONF_ARGS: the arguments of `scripts/ask_conformance_run.py` (the seeded
  node, its values, log and model proxy), run against the built release in a browser; the
  observations are then judged by `scripts/ask_conformance.py` and every `linux:browser` row
  must pass, including the trusted-action rows that end in a real receipt.
"""

from __future__ import annotations

import json
import os
import shlex
import socket
import subprocess
import sys
import urllib.request
from pathlib import Path

import pytest
from test_accounts_page_browser import PASSWORD
from test_accounts_page_browser import stack as accounts_stack  # noqa: F401

ROOT = Path(__file__).resolve().parents[1]


def _missing_candidate_fixture(message: str) -> None:
    if os.environ.get("RAGON_RELEASE_GATE") == "1":
        pytest.fail(message)
    pytest.skip(message)


def _node() -> str:
    return os.environ.get("RAGON_ASK_NODE", "node")


def _chat(
    url: str, login: str, modules: str, *, user: tuple[str, str] | None = None
) -> subprocess.CompletedProcess[str]:
    credentials = ["--password-stdin"] if user else ["--login", login]
    return subprocess.run(
        [
            _node(),
            str(ROOT / "scripts/qa/web_ask_chat_drive.mjs"),
            "--url",
            url,
            "--modules",
            modules,
            *credentials,
        ],
        input=json.dumps(user) if user else None,
        capture_output=True,
        text=True,
        timeout=900,
        cwd=ROOT,
    )


@pytest.mark.installed_binary
def test_the_web_composer_sends_and_shows_an_ask_turn_that_survives_a_reload(
    request: pytest.FixtureRequest, monkeypatch: pytest.MonkeyPatch
) -> None:
    if os.environ.get("RAGON_RELEASE_GATE") == "1":
        port = os.environ.get("RAGON_ASK_ENGINE_PORT", "")
        if not (port.isascii() and port.isdecimal() and 0 < int(port) <= 65535):
            pytest.fail("set RAGON_ASK_ENGINE_PORT to the candidate node's loopback engine port")
        engine = f"http://127.0.0.1:{port}"
        with urllib.request.urlopen(f"{engine}/v1/models", timeout=10) as response:
            models = json.load(response)["data"]
        assert any(model.get("owned_by") == "ragon-engine" for model in models)
        monkeypatch.setenv("DREAMFERENCE_VLLM_HOST", engine)
        stack = request.getfixturevalue("accounts_stack")
        run = _chat(
            stack["base"], "", os.environ["RAGON_E2E_PLAYWRIGHT_DIR"], user=("alice", PASSWORD)
        )
    else:
        url, login, modules = (
            os.environ.get(k)
            for k in ("RAGON_ASK_CHAT_URL", "RAGON_ASK_CHAT_LOGIN", "RAGON_ASK_CHAT_MODULES")
        )
        if not (url and login and modules):
            pytest.skip(
                "needs a node with a model: set RAGON_ASK_CHAT_URL, RAGON_ASK_CHAT_LOGIN, RAGON_ASK_CHAT_MODULES"
            )
        run = _chat(url, login, modules)
    assert run.returncode == 0, run.stdout[-600:] + run.stderr[-600:]
    assert "answer survives a reload" in run.stdout


@pytest.mark.installed_binary
def test_ask_ragon_in_admin_runs_review_and_confirm_on_the_real_node(tmp_path: Path) -> None:
    given = os.environ.get("RAGON_ASK_CONF_ARGS")
    if not given:
        _missing_candidate_fixture(
            "needs a seeded node with a model: set RAGON_ASK_CONF_ARGS (see scripts/ask_conformance_run.py)"
        )
    assert given
    out = tmp_path / "browser.jsonl"
    run = subprocess.run(
        [
            sys.executable,
            str(ROOT / "scripts/ask_conformance_run.py"),
            *shlex.split(given),
            "--platform",
            "linux",
            "--surface",
            "browser",
            "--out",
            str(out),
        ],
        capture_output=True,
        text=True,
        timeout=7200,
        cwd=ROOT,
    )
    assert out.is_file(), run.stdout[-600:] + run.stderr[-600:]
    judged = subprocess.run(
        [
            sys.executable,
            str(ROOT / "scripts/ask_conformance.py"),
            str(out),
            "--require",
            "linux:browser",
        ],
        capture_output=True,
        text=True,
        timeout=600,
        cwd=ROOT,
    )
    assert judged.returncode == 0, judged.stdout[-1500:] + judged.stderr[-500:]


@pytest.mark.installed_binary
def test_the_chat_driver_fails_when_no_node_answers() -> None:
    """The row 63 driver can fail: against a port nothing listens on it exits non-zero."""
    modules = os.environ.get("RAGON_BROWSER_E2E_MODULES")
    if not modules:
        pytest.skip("needs playwright: set RAGON_BROWSER_E2E_MODULES")
    # Reserve the port without listening, so Chromium sees a refusal and no other server can race us.
    with socket.socket() as reserved:
        reserved.bind(("127.0.0.1", 0))
        url = f"http://127.0.0.1:{reserved.getsockname()[1]}"
        run = _chat(url, f"echo {url}/login?code=none", modules)
    assert run.returncode == 1, run.stdout + run.stderr
    assert "net::ERR_CONNECTION_REFUSED" in run.stdout, run.stdout + run.stderr


@pytest.mark.installed_binary
def test_the_chat_driver_never_prints_the_sign_in_link_of_a_failed_navigation(
    tmp_path: Path,
) -> None:
    """A navigation error names its URL; the driver reports the stage, never the link."""
    package = tmp_path / "node_modules" / "playwright"
    package.mkdir(parents=True)
    (tmp_path / "package.json").write_text("{}")
    (package / "index.js").write_text(
        "const page = { setDefaultTimeout() {}, goto: async url => {"
        " throw new Error('net::ERR at ' + url); } };\n"
        "const context = { newPage: async () => page };\n"
        "exports.chromium = { launch: async () => ({"
        " newContext: async () => context, close: async () => {} }) };\n"
    )
    secret = "http://127.0.0.1:9/login?code=SECRET-ONE-TIME"
    run = _chat("http://127.0.0.1:9", f"echo {secret}", str(tmp_path))
    assert run.returncode == 1, run.stdout + run.stderr
    assert "SECRET-ONE-TIME" not in run.stdout + run.stderr
    assert "failed at the step" in run.stdout


def _quote(*words: str) -> str:
    """One command line for the driver's shell: cmd.exe rules on Windows, POSIX quoting elsewhere."""
    return subprocess.list2cmdline(list(words)) if sys.platform == "win32" else shlex.join(words)


@pytest.mark.installed_binary
def test_the_chat_driver_does_not_forward_the_login_commands_stderr(tmp_path: Path) -> None:
    """A login helper that prints the link on stderr, even on success, never reaches either stream.

    Independent markers show the helper ran and its link reached the navigation, so a login that
    fails for any other reason cannot satisfy the redaction asserts.
    """
    package = tmp_path / "node_modules" / "playwright"
    package.mkdir(parents=True)
    (tmp_path / "package.json").write_text("{}")
    visited = tmp_path / "visited.txt"
    ran = tmp_path / "helper-ran.txt"
    (package / "index.js").write_text(
        "const fs = require('fs');\n"
        "const page = { setDefaultTimeout() {}, goto: async url => {"
        f" fs.writeFileSync({str(visited)!r}, url); throw new Error('stop'); }} }};\n"
        "const context = { newPage: async () => page };\n"
        "exports.chromium = { launch: async () => ({"
        " newContext: async () => context, close: async () => {} }) };\n"
    )
    script = tmp_path / "login.js"
    script.write_text(
        f"require('fs').writeFileSync({str(ran)!r}, 'ran');\n"
        "console.error('diagnostic: http://127.0.0.1:9/login?code=SECRET-STDERR');\n"
        "console.log('http://127.0.0.1:9/login');\n"
    )
    run = _chat("http://127.0.0.1:9", _quote(_node(), str(script)), str(tmp_path))
    assert run.returncode == 1, run.stdout + run.stderr
    assert ran.read_text() == "ran", "the login helper never ran"
    assert visited.read_text() == "http://127.0.0.1:9/login", (
        "the helper's link did not reach the navigation"
    )
    assert "SECRET-STDERR" not in run.stdout + run.stderr


@pytest.mark.installed_binary
def test_the_chat_driver_keeps_the_network_error_code_but_not_the_link(tmp_path: Path) -> None:
    """A refused connection reports its code (ECONNREFUSED, net::ERR_*), still without the URL."""
    package = tmp_path / "node_modules" / "playwright"
    package.mkdir(parents=True)
    (tmp_path / "package.json").write_text("{}")
    (package / "index.js").write_text(
        "const page = { setDefaultTimeout() {}, goto: async url => {"
        " const e = new Error('page.goto: net::ERR_CONNECTION_REFUSED at ' + url); throw e; } };\n"
        "const context = { newPage: async () => page };\n"
        "exports.chromium = { launch: async () => ({"
        " newContext: async () => context, close: async () => {} }) };\n"
    )
    run = _chat(
        "http://127.0.0.1:9", "echo http://127.0.0.1:9/login?code=SECRET-CODE", str(tmp_path)
    )
    assert run.returncode == 1, run.stdout + run.stderr
    assert "ERR_CONNECTION_REFUSED" in run.stdout
    assert "SECRET-CODE" not in run.stdout + run.stderr


def test_an_unarmed_web_candidate_fails_instead_of_skipping(tmp_path: Path) -> None:
    """An omitted real-node fixture must make a candidate run fail."""
    receipt = tmp_path / "receipt.xml"
    env = {k: v for k, v in os.environ.items() if not k.startswith("RAGON_ASK_")}
    env["RAGON_RELEASE_GATE"] = "1"
    result = subprocess.run(
        [
            sys.executable,
            "-m",
            "pytest",
            "-q",
            "tests/test_web_ask_browser_gated.py::"
            "test_the_web_composer_sends_and_shows_an_ask_turn_that_survives_a_reload",
            "tests/test_web_ask_browser_gated.py::"
            "test_ask_ragon_in_admin_runs_review_and_confirm_on_the_real_node",
            f"--junitxml={receipt}",
        ],
        env=env,
        cwd=ROOT,
        capture_output=True,
        text=True,
        timeout=120,
        check=False,
    )
    assert receipt.is_file(), result.stdout
    assert result.returncode == 1, result.stdout
    assert "2 failed" in result.stdout, result.stdout
