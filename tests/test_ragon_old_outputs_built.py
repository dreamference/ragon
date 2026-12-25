"""The built `ragon` changes what it sends the model when old outputs are masked or dropped.

The policy is tested in `ragon-rs/masking`; what nothing else covers is that codex-patches 0021
and 0026 call it. Here the built `ragon exec` runs against a stand-in model server on a free
loopback port that asks for one shell command after another, and the requests it receives are
the evidence: the older output is replaced in a later request, and a masked output's saved
copy holds it in full.
"""

import json
import os
import shutil
import subprocess
import sys
import tempfile
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

import pytest

from dreamference.runner.codex_branded_builder import CodexBrandedBuilder
from tests.built_ragon import built_here

RAGON = os.environ.get("RAGON_BIN") or CodexBrandedBuilder.executable_path()
MODEL = "stand-in/masking-model"
GATE = os.environ.get("RAGON_RELEASE_GATE") == "1"
LIMIT = 40_000

pytestmark = [
    pytest.mark.installed_binary,
    built_here(RAGON),
    pytest.mark.skipif(os.name != "posix", reason="the scripted commands are POSIX shell"),
]


@pytest.fixture(autouse=True)
def _need_built_ragon():
    """No built ragon: skip, or fail under the release gate (`RAGON_RELEASE_GATE=1`)."""
    if not Path(RAGON).exists():
        message = f"no built ragon at {RAGON}"
        if GATE:
            pytest.fail(message)
        pytest.skip(message)


def command(index: int, lines: int) -> str:
    return f"echo FIRST-{index}; seq 1 {lines}; echo LAST-{index}"


class Model(ThreadingHTTPServer):
    """Asks for `commands` one per request, reporting `tokens(number)` as the context's size."""

    def __init__(self, commands: list[str], tokens):
        super().__init__(("127.0.0.1", 0), Handler)
        self.commands = commands
        self.tokens = tokens
        self.turns: list[dict] = []
        self.issued = 0


class Handler(BaseHTTPRequestHandler):
    server: Model

    def log_message(self, *args):
        pass

    def do_GET(self):
        served = {"id": MODEL, "object": "model", "owned_by": "sglang", "max_model_len": 65536}
        body = json.dumps({"object": "list", "data": [served]}).encode()
        self.send_response(200 if self.path.startswith("/v1/models") else 404)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def do_POST(self):
        request = json.loads(self.rfile.read(int(self.headers.get("Content-Length", 0))) or b"{}")
        names = [tool.get("name") for tool in request.get("tools") or []]
        shell = next((n for n in ("exec_command", "shell_command") if n in names), None)
        if shell:
            self.server.turns.append(request)
        number = self.server.issued
        if shell and number < len(self.server.commands):
            self.server.issued += 1
            key = "cmd" if shell == "exec_command" else "command"
            item = {
                "type": "function_call",
                "id": f"fc_{number}",
                "call_id": f"call_{number}",
                "name": shell,
                "arguments": json.dumps({key: self.server.commands[number]}),
            }
        else:
            item = {
                "type": "message",
                "id": "msg_1",
                "role": "assistant",
                "content": [{"type": "output_text", "text": "done", "annotations": []}],
            }
        size = self.server.tokens(number)
        usage = {
            "input_tokens": size,
            "output_tokens": 5,
            "total_tokens": size + 5,
            "input_tokens_details": {"cached_tokens": 0},
            "output_tokens_details": {"reasoning_tokens": 0},
        }
        rid = f"resp_{number}"
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.end_headers()
        for event in (
            {"type": "response.created", "response": {"id": rid}},
            {"type": "response.output_item.done", "output_index": 0, "item": item},
            {
                "type": "response.completed",
                "response": {"id": rid, "status": "completed", "usage": usage},
            },
        ):
            self.wfile.write(f"data: {json.dumps(event)}\n\n".encode())
        self.wfile.flush()


@pytest.fixture
def account(request):
    """A throwaway home and folder outside /tmp, where `ragon` refuses to make its helpers."""
    if sys.platform == "win32":
        pytest.skip("POSIX only: the scratch home and the PATH of these tests")
    import pwd

    cache = Path(pwd.getpwuid(os.getuid()).pw_dir) / ".cache"
    cache.mkdir(exist_ok=True)
    base = Path(tempfile.mkdtemp(prefix="old-outputs-", dir=cache))
    request.addfinalizer(lambda: shutil.rmtree(base, ignore_errors=True))
    (base / "home").mkdir()
    (base / "work").mkdir()
    return base


def run(account: Path, model: Model, settings: str) -> list[dict]:
    """One `ragon exec` turn against `model`; the requests that offered the shell tool.

    `settings` is Ragon's own configuration file; the compaction limit is Codex's.
    """
    home = account / "home"
    (home / "config.toml").write_text(f"model_auto_compact_token_limit = {LIMIT}\n")
    (account / "ragon.toml").write_text(settings)
    threading.Thread(target=model.serve_forever, daemon=True).start()
    env = {
        "PATH": "/usr/bin:/bin:" + str(Path(RAGON).parent),
        "HOME": str(home),
        "CODEX_HOME": str(home),
        "DREAMFERENCE_VLLM_HOST": f"http://127.0.0.1:{model.server_address[1]}",
        "DREAMFERENCE_CONFIG_PATH": str(account / "ragon.toml"),
        "DREAMFERENCE_RAGON_GMAIL": "false",
        "NO_COLOR": "1",
    }
    try:
        done = subprocess.run(
            # The commands are this file's own `echo` and `seq`.
            [RAGON, "exec", "--skip-git-repo-check", "--dangerously-bypass-approvals-and-sandbox",
             "Run the commands."],
            cwd=account / "work",
            env=env,
            capture_output=True,
            text=True,
            timeout=170,
            stdin=subprocess.DEVNULL,
        )  # fmt: skip
    finally:
        model.shutdown()
        model.server_close()
    assert done.returncode == 0, (done.stdout + done.stderr)[-3000:]
    assert model.issued == len(model.commands), (done.stdout + done.stderr)[-3000:]
    return model.turns


def outputs(request: dict) -> dict[str, str]:
    return {
        item["call_id"]: item["output"] if isinstance(item["output"], str) else json.dumps(item)
        for item in request["input"]
        if item.get("type") == "function_call_output"
    }


def saved_copy(placeholder: str) -> str:
    """The file the placeholder tells the model to read."""
    named = placeholder.split("chars: ", 1)[1].split("]", 1)[0]
    return Path(named).read_text()


def test_a_masked_output_is_replaced_in_a_later_request_and_kept_on_disk(account):
    # Past 85 % of the limit (the high mark) from the third command on, never at the limit.
    model = Model([command(i, 400) for i in range(4)], lambda n: 36_000 if n >= 2 else 100)
    turns = run(
        account,
        model,
        "ragon_mask_tool_output = true\n[ragon_mask]\nmin_step = 1\nkeep_recent = 1\n",
    )
    first_time = outputs(turns[1])["call_0"]
    assert "LAST-0" in first_time and "\n200\n" in first_time, first_time
    last = outputs(turns[-1])
    assert "[output moved out of context" in last["call_0"], last["call_0"][:600]
    assert "\n200\n" not in last["call_0"]
    assert "\n200\n" in last["call_3"], "the newest output stays whole"
    copy = saved_copy(last["call_0"])
    assert "FIRST-0" in copy and "\n200\n" in copy and "LAST-0" in copy


def test_a_dropped_output_is_replaced_instead_of_a_summary(account):
    # Three big old outputs, then ten small ones that are kept; the limit is passed at the end.
    commands = [command(i, 3000) for i in range(3)] + [command(i, 200) for i in range(3, 13)]
    model = Model(commands, lambda n: 41_000 if n == len(commands) - 1 else 100)
    turns = run(
        account,
        model,
        "ragon_drop_old_outputs = true\n",
    )
    assert "\n2000\n" in outputs(turns[1])["call_0"]
    last = outputs(turns[-1])
    assert len(last) == len(commands), "a summary replaced the history: nothing was dropped"
    assert "\n2000\n" not in last["call_0"], last["call_0"][:600]
    assert "\n100\n" in last["call_12"], "the newest output stays whole"
    assert "dropped at compaction" in last["call_0"]


def test_a_long_output_reaches_the_model_as_a_digest_and_is_kept_whole(account):
    # A build's output: lines that only progress, one error in the middle.
    build = (
        'i=1; while [ $i -le 600 ]; do echo "   Compiling crate$i v0.1.0"; '
        '[ $i = 300 ] && echo "error[E0308]: mismatched types"; i=$((i+1)); done'
    )
    model = Model([build], lambda n: 100)
    turns = run(account, model, "[digest]\ninside = true\n")
    given = outputs(turns[1])["call_0"]
    assert "[digest] 601 lines" in given, given[:2000]
    assert "Compiling crate450 " not in given, given[:4000]
    assert "error[E0308]: mismatched types" in given, given[:4000]
    raw = Path(given.split("the full output is in ", 1)[1].split(" (read lines", 1)[0])
    assert account / "home" in raw.parents, raw
    kept = raw.read_text().splitlines()
    assert len(kept) == 601 and kept[449].endswith("crate449 v0.1.0"), (len(kept), kept[449])
