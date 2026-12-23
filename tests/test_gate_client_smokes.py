"""Four real clients, unmodified, against a node front with a recorded back end (CA16, CL-58, CL-59).

The upstream Codex CLI, Cline, Continue and OpenHands each run one scripted task through the gate:
read a file, edit it, run its test. The engine's part is recorded (what it answers after each tool
result), the client's part is its own: its prompt, its tools, its parser and its files. Installed
by `tests/client_smokes/install.sh DIR`; without `RAGON_CLIENT_SMOKES=DIR` the file skips.
"""

import json
import os
import sys
from pathlib import Path

import pytest

sys.path.insert(0, str(Path(__file__).parent / "fixtures"))
from recorded_engine import MODEL
from smoke_node import BROKEN, CHECK, DONE, FIXED, GREEN, TASK, Node, run

CLIENTS = Path(os.environ.get("RAGON_CLIENT_SMOKES", "/nonexistent"))
PROGRAMS = CLIENTS / "npm/node_modules/.bin"
RISK = {"security_risk": "LOW", "summary": "work on calc.py"}

if not CLIENTS.is_dir():
    assert "RAGON_CLIENT_SMOKES" not in os.environ, f"no clients in {CLIENTS}"
    pytest.skip("the clients are not installed", allow_module_level=True)


def codex(node, home):
    settings = home / ".codex" / "config.toml"
    settings.parent.mkdir()
    settings.write_text(
        f'model = "{MODEL}"\nmodel_provider = "node"\n[model_providers.node]\nname = "node"\n'
        f'base_url = "{node.url}"\nwire_api = "responses"\nenv_key = "NODE_KEY"\n'
    )
    options = ["exec", "--skip-git-repo-check", "--dangerously-bypass-approvals-and-sandbox"]
    return [PROGRAMS / "codex", *options], {"NODE_KEY": node.key}


def cline(node, home):
    sign_in = ["auth", "-p", "openai", "-k", node.key, "-m", MODEL, "-b", node.url]
    assert run([PROGRAMS / "cline", *sign_in], home, home).returncode == 0
    options = ["-P", "openai", "-m", MODEL, "--auto-approve", "true", "--json"]
    return [PROGRAMS / "cline", *options], {"CLINE_TRUST_WORKSPACE": "1"}


def continue_cli(node, home):
    settings = home / "config.yaml"
    settings.write_text(
        "name: node\nversion: 1.0.0\nschema: v1\nmodels:\n  - name: node\n    provider: openai\n"
        f"    model: {MODEL}\n    apiBase: {node.url}\n    apiKey: {node.key}\n"
        "    roles: [chat]\n    capabilities: [tool_use]\n"
    )
    return [PROGRAMS / "cn", "-p", "--auto", "--config", settings], {
        "CONTINUE_TELEMETRY_ENABLED": "0"
    }


def openhands(node, home):
    options = ["--headless", "--json", "--override-with-envs", "-t"]
    return [CLIENTS / "python/bin/openhands", *options], {
        "LLM_API_KEY": node.key,
        "LLM_BASE_URL": node.url,
        "LLM_MODEL": f"openai/{MODEL}",
    }


def steps(client, repo):
    """The calls the engine makes: read the file, edit it, run the test, with the client's tools."""
    calc = str(repo / "calc.py")
    patch = "*** Begin Patch\n*** Update File: calc.py\n@@\n-    return a - b\n+    return a + b\n"
    old, new = "return a - b", "return a + b"
    run = "python3 test_calc.py"
    return {
        codex: [
            ("exec_command", {"cmd": "cat calc.py"}),
            ("exec_command", {"cmd": f"apply_patch <<'EOF'\n{patch}*** End Patch\nEOF"}),
            ("exec_command", {"cmd": run}),
        ],
        cline: [
            ("read_files", {"files": [{"path": calc}]}),
            ("editor", {"path": calc, "old_text": old, "new_text": new}),
            ("run_commands", {"commands": [run]}),
            ("submit_and_exit", {"summary": DONE, "verified": True}),
        ],
        continue_cli: [
            ("Read", {"filepath": calc}),
            ("Edit", {"file_path": calc, "old_string": old, "new_string": new}),
            ("Bash", {"command": run}),
        ],
        openhands: [
            ("file_editor", {"command": "view", "path": calc, **RISK}),
            (
                "file_editor",
                {"command": "str_replace", "path": calc, "old_str": old, "new_str": new, **RISK},
            ),
            ("terminal", {"command": run, **RISK}),
            ("finish", {"message": DONE, "summary": "done"}),
        ],
    }[client]


@pytest.mark.parametrize("gaps", [True, False], ids=["on", "off"])
@pytest.mark.parametrize("client", [codex, cline, continue_cli, openhands])
def test_a_client_reads_edits_and_runs_a_test_through_the_node(client, gaps, tmp_path):
    repo, home = tmp_path / "repo", tmp_path / "home"
    for folder in (repo, home):
        folder.mkdir()
    (repo / "calc.py").write_text(BROKEN)
    (repo / "test_calc.py").write_text(CHECK)
    node = Node(tmp_path, steps(client, repo), {"openai_api_gaps": gaps})
    try:
        command, more = client(node, home)
        done = run([*command, TASK], home, repo, more)
    finally:
        node.stop()
    output = (done.stdout + done.stderr)[-3000:]
    assert done.returncode == 0, output
    assert (repo / "calc.py").read_text() == FIXED, output
    read, _, tested = [json.dumps(result) for result in node.results[:3]]
    assert "return a - b" in read
    assert GREEN in tested
    assert node.asked == [step[0] for step in node.steps]
    route = "/v1/responses" if client is codex else "/v1/chat/completions"
    assert {path for path, _, body in node.engine.seen if body is not None} == {route}
