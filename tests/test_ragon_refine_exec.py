"""`ragon exec --refine` studies a task in a session of its own, then does it in a fresh one.

Runs the built binary against a stand-in model on loopback (src/refine.rs `around_exec` and
`run_study`): the first request is the read-only study step, the second a fresh session whose
prompt is the task followed by the study's description. A study that fails leaves the task to run
as given.

Runs with `RAGON_E2E_RAGON` (the release check suites) or `RAGON_BIN` naming a built binary, else
the installed one; with `RAGON_E2E_REQUIRE=1` a missing binary fails instead of skipping.
"""

import json
import os
import subprocess
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from typing import ClassVar

import pytest

from dreamference.runner.codex_branded_builder import CodexBrandedBuilder
from tests.built_ragon import built_here

RAGON = (
    os.environ.get("RAGON_E2E_RAGON")
    or os.environ.get("RAGON_BIN")
    or CodexBrandedBuilder.executable_path()
)
REQUIRE = os.environ.get("RAGON_E2E_REQUIRE") == "1"
MODEL = "stand-in-model"
TASK = "Make the widget counter stop at ten."
REFINED = "REFINED-DESCRIPTION: the counter must stop at 10 and never show 11."
STUDY_INTRO = "This is the first of two steps."
FINAL = "the counter now stops"

pytestmark = [pytest.mark.installed_binary, built_here(RAGON)]


class Model(BaseHTTPRequestHandler):
    """Answers each request with the next of `answers`; None is a refused request."""

    answers: ClassVar[list[str | None]] = []
    bodies: ClassVar[list[dict]] = []

    def log_message(self, *args: object) -> None:
        pass

    def do_GET(self) -> None:
        model = {"id": MODEL, "object": "model", "owned_by": "sglang", "max_model_len": 65536}
        body = json.dumps({"object": "list", "data": [model]}).encode()
        self.send_response(200 if self.path.startswith("/v1/models") else 404)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def do_POST(self) -> None:
        Model.bodies.append(json.loads(self.rfile.read(int(self.headers["Content-Length"]))))
        number = len(Model.bodies)
        text = Model.answers[min(number, len(Model.answers)) - 1]
        if text is None:
            body = json.dumps({"error": {"message": "stand-in refuses the study"}}).encode()
            self.send_response(400)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)
            return
        rid = f"resp_{number}"
        content = [{"type": "output_text", "text": text, "annotations": []}]
        item = {"type": "message", "id": f"msg_{number}", "role": "assistant", "content": content}
        usage = {"input_tokens": 1, "output_tokens": 1, "total_tokens": 2}
        events = [
            {"type": "response.created", "response": {"id": rid}},
            {"type": "response.output_item.done", "output_index": 0, "item": item},
            {"type": "response.completed", "response": {"id": rid, "usage": usage}},
        ]
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.end_headers()
        for event in events:
            self.wfile.write(f"data: {json.dumps(event)}\n\n".encode())
        self.wfile.flush()


@pytest.fixture
def server():
    Model.bodies, Model.answers = [], []
    httpd = ThreadingHTTPServer(("127.0.0.1", 0), Model)
    threading.Thread(target=httpd.serve_forever, daemon=True).start()
    yield httpd
    httpd.shutdown()


def exec_refined(
    server, tmp_path, prompt_args=(TASK,), *, piped=None
) -> subprocess.CompletedProcess:
    if not os.access(RAGON, os.X_OK):
        (pytest.fail if REQUIRE else pytest.skip)(f"no built ragon at {RAGON}")
    home, work = tmp_path / "home", tmp_path / "work"
    (home / ".ragon").mkdir(parents=True)
    work.mkdir()
    env = {
        "PATH": "/usr/bin:/bin",
        "HOME": str(home),
        "CODEX_HOME": str(home / ".ragon"),
        "DREAMFERENCE_VLLM_HOST": f"http://127.0.0.1:{server.server_address[1]}",
        "DREAMFERENCE_CONFIG_PATH": str(tmp_path / "none.toml"),
        "DREAMFERENCE_RAGON_GMAIL": "false",
        "NO_COLOR": "1",
    }
    return subprocess.run(
        [RAGON, "exec", "--refine", "--skip-git-repo-check", "-s", "workspace-write", *prompt_args],
        cwd=work,
        env=env,
        capture_output=True,
        text=True,
        timeout=240,
        input=piped,
        stdin=subprocess.DEVNULL if piped is None else None,
    )


def said(body: dict) -> str:
    """Every text of a request's input, one after another."""
    parts = []
    for item in body["input"]:
        parts += [c.get("text", "") for c in item.get("content") or [] if isinstance(c, dict)]
    return "\n".join(parts)


def test_a_read_only_study_comes_first_and_a_fresh_session_gets_its_description(server, tmp_path):
    Model.answers = [REFINED, FINAL]
    run = exec_refined(server, tmp_path)
    assert run.returncode == 0, run.stderr[-3000:]
    assert len(Model.bodies) == 2, run.stderr[-3000:]
    study, doing = said(Model.bodies[0]), said(Model.bodies[1])

    assert STUDY_INTRO in study and TASK in study
    assert "`sandbox_mode` is `read-only`" in study
    assert TASK in doing and REFINED in doing
    assert STUDY_INTRO not in doing, "the doing step is a fresh session, not the study continued"
    assert "`sandbox_mode` is `workspace-write`" in doing
    # Stdout carries the doing step's answer alone.
    assert run.stdout.strip() == FINAL


def test_a_failed_study_still_runs_the_task(server, tmp_path):
    Model.answers = [None, FINAL]
    run = exec_refined(server, tmp_path)
    assert run.returncode == 0, run.stderr[-3000:]
    assert "the study step wrote no description" in run.stderr
    assert len(Model.bodies) == 2, run.stderr[-3000:]
    doing = said(Model.bodies[1])
    assert TASK in doing
    assert STUDY_INTRO not in doing and REFINED not in doing
    assert run.stdout.strip() == FINAL


class HyphenPromptRejected(AssertionError):
    """The doing step treated the study's generated prompt as an option."""


_HYPHEN_PROMPT_XFAIL = pytest.mark.xfail(
    strict=True, raises=HyphenPromptRejected, reason="bug #5827: doing prompt parsed as an option"
)


@pytest.mark.parametrize(
    "prompt_args",
    [
        pytest.param((), id="implicit", marks=_HYPHEN_PROMPT_XFAIL),
        pytest.param(("-",), id="dash", marks=_HYPHEN_PROMPT_XFAIL),
        pytest.param(("--", "-"), id="literal"),
    ],
)
def test_hyphen_leading_stdin_reaches_the_doing_session(server, tmp_path, prompt_args):
    task = "- Keep the first bullet in the prompt.\n"
    Model.answers = [REFINED, FINAL]
    run = exec_refined(server, tmp_path, prompt_args, piped=task)
    assert STUDY_INTRO in said(Model.bodies[0])
    assert task.strip() in said(Model.bodies[0])
    if len(Model.bodies) == 1 and run.returncode == 2 and "unexpected argument" in run.stderr:
        raise HyphenPromptRejected(run.stderr[-3000:])
    assert run.returncode == 0, run.stderr[-3000:]
    assert len(Model.bodies) == 2, run.stderr[-3000:]
    assert any(
        part.get("text", "").startswith(task.strip())
        for item in Model.bodies[1]["input"]
        for part in item.get("content") or []
    )
    assert REFINED in said(Model.bodies[1])
