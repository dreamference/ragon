"""A packaged launcher registers the real router and handles a failing helper."""

import json
import os
import subprocess
import sys
import threading
from collections.abc import Iterator
from http.server import ThreadingHTTPServer
from pathlib import Path
from typing import ClassVar

import pytest

from tests.built_ragon import scratch_folder
from tests.test_automation_run_one_real_app_server import StandIn, event
from tests.test_code_index_search import indexed_code_workspace

pytestmark = [
    pytest.mark.installed_binary,
    pytest.mark.skipif(sys.platform != "linux", reason="Linux indexer and launcher proof"),
]
_CALL_ID = "fixture-code-def"


class CodeModel(StandIn):
    """Ask the exec session for one real code_def, then acknowledge its result."""

    turns: ClassVar[list[dict]] = []
    request_tool: ClassVar[bool] = False

    def do_POST(self) -> None:  # noqa: N802 - BaseHTTPRequestHandler protocol
        assert self.path.startswith("/v1/responses"), self.path
        body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        self.turns.append(body)
        response_id = f"resp_{len(self.turns)}"
        if self.request_tool and len(self.turns) == 1:
            item = {
                "type": "function_call",
                "id": "fc_fixture",
                "call_id": _CALL_ID,
                "name": "code_def",
                "arguments": json.dumps({"name": "select_amethyst_palette"}),
            }
        else:
            item = {
                "type": "message",
                "role": "assistant",
                "id": "msg_fixture",
                "content": [{"type": "output_text", "text": "Indexed fixture complete."}],
            }
        payload = b"".join(
            (
                event("response.created", response={"id": response_id}),
                event("response.output_item.done", item=item),
                event(
                    "response.completed",
                    response={"id": response_id, "status": "completed", "output": [item]},
                ),
            )
        )
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.send_header("Content-Length", str(len(payload)))
        self.end_headers()
        self.wfile.write(payload)


@pytest.fixture
def model() -> Iterator[ThreadingHTTPServer]:
    """Run only the fixture's endpoint on an ephemeral loopback port."""
    CodeModel.turns = []
    CodeModel.request_tool = False
    with ThreadingHTTPServer(("127.0.0.1", 0), CodeModel) as server:
        thread = threading.Thread(target=server.serve_forever)
        thread.start()
        try:
            yield server
        finally:
            server.shutdown()
            thread.join()


@pytest.fixture
def launcher() -> Path:
    """Refuse an absent packaged launcher when the receipt selects these tests."""
    binary = os.environ.get("RAGON_BIN")
    if not binary:
        if os.environ.get("RAGON_RELEASE_GATE") == "1":
            pytest.fail("the code index release proof requires RAGON_BIN")
        pytest.skip("set RAGON_BIN to the packaged launcher")
    path = Path(binary).absolute()
    assert path.is_file() and os.access(path, os.X_OK), path
    return path


@pytest.fixture
def fixture_home() -> Iterator[Path]:
    """Keep the test's helpers, homes and state outside the install and repository."""
    import shutil

    root = scratch_folder("code-session-")
    try:
        yield root
    finally:
        shutil.rmtree(root)


def _exec(
    launcher: Path,
    base: Path,
    repo: Path,
    env: dict[str, str],
    server: ThreadingHTTPServer,
) -> subprocess.CompletedProcess[str]:
    for directory in ("config", "cache", "runtime", "state", "codex"):
        (base / directory).mkdir(mode=0o700, parents=True, exist_ok=True)
    env = {
        **env,
        "PATH": os.defpath,
        "CODEX_HOME": str(base / "codex"),
        "XDG_CONFIG_HOME": str(base / "config"),
        "XDG_CACHE_HOME": str(base / "cache"),
        "XDG_RUNTIME_DIR": str(base / "runtime"),
        "XDG_STATE_HOME": str(base / "state"),
        "DREAMFERENCE_VLLM_HOST": f"http://127.0.0.1:{server.server_port}",
        # Read the already built fixture without offering the session any host indexers.
        "RAGON_CODE_TOOLS_DIR": str(base / "no-tools"),
        "RAGON_CODE_INDEXERS_DIR": str(base / "no-indexers"),
    }
    result = subprocess.run(
        [launcher, "exec", "--json", "--skip-git-repo-check", "-C", repo, "Look up the fixture."],
        cwd=base,
        env=env,
        stdin=subprocess.DEVNULL,
        capture_output=True,
        text=True,
        timeout=120,
        check=False,
    )
    assert result.returncode == 0, (result.stdout, result.stderr)
    return result


def test_packaged_exec_returns_code_def_to_the_model(
    launcher: Path, fixture_home: Path, model: ThreadingHTTPServer
) -> None:
    """A plain function call flows through the launcher and MCP to the real router."""
    repo, env = indexed_code_workspace(fixture_home)
    env["RAGON_CODE_BIN"] = str(
        Path(env["HOME"]) / ".local/share/dreamference/ragon/bin/ragon-code"
    )
    # The pinned writer used this private cache. The MCP child derives the same path from HOME.
    cache = Path(env["HOME"], ".cache/codebase-memory-mcp")
    cache.parent.mkdir()
    Path(env["CBM_CACHE_DIR"]).rename(cache)
    env["CBM_CACHE_DIR"] = str(cache)
    CodeModel.request_tool = True
    result = _exec(launcher, fixture_home, repo, env, model)
    assert len(CodeModel.turns) >= 2, result.stdout
    assert any(
        tool.get("type") == "function" and tool.get("name") == "code_def"
        for tool in CodeModel.turns[0]["tools"]
    )
    outputs = [
        item.get("output")
        for turn in CodeModel.turns[1:]
        for item in turn.get("input", [])
        if item.get("call_id") == _CALL_ID and item.get("type") == "function_call_output"
    ]
    assert len(outputs) == 1, outputs
    text = json.dumps(outputs[0])
    assert "palette.py:3" in text and "select_amethyst_palette" in text, text
    assert "approval" not in result.stdout.lower(), result.stdout


class _MissingHelperDiagnosticError(AssertionError):
    """Only the failure under test may satisfy the strict expected failure."""


@pytest.mark.xfail(
    strict=True,
    raises=_MissingHelperDiagnosticError,
    reason="issue #7161 C08: helper failure is silent",
)
def test_packaged_exec_reports_a_failing_helper_and_keeps_running(
    launcher: Path, fixture_home: Path, model: ThreadingHTTPServer
) -> None:
    """An absent helper is optional, but a broken executable needs one local diagnostic."""
    base = fixture_home
    home = base / "home"
    home.mkdir()
    helper = base / "fixture-code-helper"
    calls = home / "fixture-helper-calls"
    env = {"HOME": str(home), "RAGON_CODE_BIN": str(helper)}
    absent = _exec(launcher, base, home, env, model)
    assert len(CodeModel.turns) == 1
    assert not calls.exists()
    assert "fixture helper cannot open its index" not in absent.stderr

    helper.write_text(
        "#!/bin/sh\n"
        'printf \'%s\\n\' "$1" >> "$HOME/fixture-helper-calls"\n'
        "printf '%s\\n' 'fixture helper cannot open its index' >&2\n"
        "exit 3\n",
        encoding="utf-8",
    )
    helper.chmod(0o700)
    broken = _exec(launcher, base, home, env, model)
    assert len(CodeModel.turns) == 2
    assert "prompt-block" in calls.read_text(encoding="utf-8").splitlines()
    diag = base / "state/dreamference/logs/code-index.log"
    log = diag.read_text(encoding="utf-8") if diag.is_file() else ""
    diagnostics = [
        line
        for line in (broken.stderr + "\n" + log).splitlines()
        if "fixture helper cannot open its index" in line
    ]
    if not diagnostics:
        raise _MissingHelperDiagnosticError(
            "the packaged launcher gave no local helper failure diagnostic"
        )
    assert len(diagnostics) == 1, diagnostics
    # The helper's own error is in the line: without it nobody can tell what to repair.
    assert "fixture helper cannot open its index" in diagnostics[0]


def test_packaged_session_that_dies_later_prints_nothing(
    launcher: Path, fixture_home: Path, server: ThreadingHTTPServer
) -> None:
    """The TUI has the screen by then, so a late failure of the session process stays off stderr."""
    base = fixture_home
    home = base / "home"
    home.mkdir()
    helper = base / "fixture-code-helper"
    died = base / "session-died"
    helper.write_text(
        f"#!/bin/sh\ncase $1 in\nsession) sleep 0.3; : > '{died}'; exit 3 ;;\nesac\n",
        encoding="utf-8",
    )
    helper.chmod(0o700)
    result = _exec(
        launcher, base, home, {"HOME": str(home), "RAGON_CODE_BIN": str(helper)}, server
    )
    assert died.exists(), "the session did not die while the launcher ran"
    assert "code index helper failed" not in result.stderr
