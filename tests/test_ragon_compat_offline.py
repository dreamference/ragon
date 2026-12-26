"""The Claude Code compatibility mode reads Claude Code's files and never reaches Anthropic.

`ragon --compat claude` translates `.claude/` and `CLAUDE.md` into `ragon`'s own configuration and
talks only to the local model server. Its code therefore has no reason to name an Anthropic host,
an Anthropic key variable or a Claude model: one appearing is a call home or a borrowed credential
on its way in (specs/DREAMFERENCE_RAGON_CLAUDE.md §8.1 and §13).
"""

import json
import os
import re
import subprocess
import threading
from pathlib import Path

import pytest

from dreamference.runner.codex_branded_builder import CodexBrandedBuilder
from tests.built_ragon import built_here
from tests.test_ragon_old_outputs_built import Handler, Model
from tests.test_ragon_old_outputs_built import account as old_account

ROOT = Path(__file__).resolve().parent.parent
COMPAT_SOURCES = sorted((ROOT / "ragon-rs" / "src").glob("compat*.rs"))

# A host, the key and token variables Claude Code reads, and model ids in their API and cloud forms.
FORBIDDEN = re.compile(
    r"anthropic\.com|claude\.ai|claude\.com"
    r"|ANTHROPIC_[A-Z_]+|CLAUDE_CODE_OAUTH_TOKEN"
    r"|\bclaude-(?:opus|sonnet|haiku|fable|instant|[0-9])[\w.-]*|\b(?:us|eu|apac)\.anthropic\.",
    re.IGNORECASE,
)


RAGON = os.environ.get("RAGON_BIN") or CodexBrandedBuilder.executable_path()
account = old_account  # the throwaway home and folder of the built-ragon tests


def _need_ragon():
    """No built ragon: skip, or fail under the release gate (`RAGON_RELEASE_GATE=1`)."""
    if not Path(RAGON).exists():
        if os.environ.get("RAGON_RELEASE_GATE") == "1":
            pytest.fail(f"no built ragon at {RAGON}")
        pytest.skip(f"no built ragon at {RAGON}")


def test_the_mode_has_its_source_files():
    names = {path.name for path in COMPAT_SOURCES}
    assert {
        "compat.rs",
        "compat_print.rs",
        "compat_hooks.rs",
        "compat_permissions.rs",
        "compat_mcp.rs",
    } <= names


def test_the_mode_names_no_anthropic_host_key_or_model():
    found = [
        f"{path.relative_to(ROOT)}:{number}: {match.group(0)}"
        for path in COMPAT_SOURCES
        for number, line in enumerate(path.read_text(encoding="utf-8").splitlines(), 1)
        for match in FORBIDDEN.finditer(line)
    ]
    assert not found, found


def test_the_pattern_catches_what_it_is_for():
    for text in (
        "https://api.anthropic.com/v1/messages",
        "claude.ai/login",
        'std::env::var("ANTHROPIC_API_KEY")',
        "CLAUDE_CODE_OAUTH_TOKEN",
        "claude-sonnet-4-5",
        "us.anthropic.claude-3-haiku",
    ):
        assert FORBIDDEN.search(text), text
    for text in (
        "Claude Code's settings",
        "ragon --compat claude",
        ".claude/settings.json",
        "CLAUDE.md",
    ):
        assert not FORBIDDEN.search(text), text


def _print_run(account, model, output_format):
    """`ragon --compat claude -p` against the stand-in model server `model`."""
    threading.Thread(target=model.serve_forever, daemon=True).start()
    home = account / "home"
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
        return subprocess.run(
            [RAGON, "--compat", "claude", "-p", "Say done.", "--output-format", output_format],
            cwd=account / "work", env=env, capture_output=True, text=True, timeout=170,
            stdin=subprocess.DEVNULL,
        )  # fmt: skip
    finally:
        model.shutdown()
        model.server_close()


@pytest.mark.installed_binary
@built_here(RAGON)
@pytest.mark.parametrize("output_format", ["text", "json", "stream-json"])
def test_print_mode_writes_the_answer_in_the_format_asked_and_exits_zero(account, output_format):
    _need_ragon()
    done = _print_run(account, Model([], lambda n: 100), output_format)
    assert done.returncode == 0, done.stdout + done.stderr
    if output_format == "text":
        assert done.stdout == "done\n", done.stdout + done.stderr
        return
    lines = [json.loads(line) for line in done.stdout.splitlines()]
    result = lines[-1]
    assert (result["type"], result["subtype"], result["is_error"]) == (
        "result",
        "success",
        False,
    ), result
    assert result["result"] == "done", result
    if output_format == "json":
        assert len(lines) == 1, done.stdout
    else:
        assert (lines[0]["type"], lines[0]["subtype"]) == ("system", "init"), lines[0]
        assert any(line["type"] == "assistant" for line in lines), done.stdout


class Refusing(Model):
    """Lists its model and refuses every request for an answer."""

    def __init__(self):
        super().__init__([], lambda n: 100)
        self.RequestHandlerClass = RefusingHandler


class RefusingHandler(Handler):
    def do_POST(self):  # noqa: N802
        self.rfile.read(int(self.headers.get("Content-Length", 0)))
        body = json.dumps(
            {"error": {"message": "refused by the stand-in", "type": "invalid_request_error"}}
        ).encode()
        self.send_response(400)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)


@pytest.mark.installed_binary
@built_here(RAGON)
def test_print_mode_exits_non_zero_and_says_why_when_the_run_fails(account):
    _need_ragon()
    done = _print_run(account, Refusing(), "json")
    assert done.returncode == 1, done.stdout + done.stderr
    result = json.loads(done.stdout.splitlines()[-1])
    assert result["is_error"] is True, result
    assert "refused by the stand-in" in " ".join(result["errors"]), result
