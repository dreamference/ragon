"""Claude's terminal client, IDE extensions and Agent SDKs, unmodified, at a node front (CA11, CL-43).

Each session fixes a small repository through the real gate: sign-in on, `[features] claude_api` on,
a real key of one user. The engine's part is recorded (what it answers after each tool result); the
client's part is its own: prompts, tools, permissions and files. Every session runs under `strace`,
and its processes may connect to the node only (CL-44). Installed by
`tests/claude_sessions/install.sh DIR`; without `RAGON_CLAUDE_SESSIONS=DIR` the sessions skip.
The sessions `ragon claude` starts need a built `ragon` too, named by `RAGON_E2E_RAGON`, and those in
an IDE need `RAGON_CLAUDE_IDES=DIR`, installed by `tests/claude_sessions/install-ides.sh DIR`. There
the rule on connections is about Claude's own processes, not about the IDE's.
`tests/claude_sessions/sessions.toml` lists them, and the sessions with a real model not yet run.
"""

import http.client
import json
import os
import shlex
import shutil
import subprocess
import sys
import threading
import time
import tomllib
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from types import SimpleNamespace

import pytest

sys.path.insert(0, str(Path(__file__).parent / "fixtures"))
import recorded_engine
from claude_ides import JetBrains, VsCode
from recorded_engine import MODEL, chunks, completion
from smoke_node import BROKEN, CHECK, DONE, FIXED, GREEN, PASSWORD, TASK, USER, Node, run

from dreamference.audit.egress_audit import EgressAudit
from dreamference.audit.strace_parser import StraceParser
from dreamference.vllm_server.model_gate_service import ModelGateService

HERE = Path(__file__).parent
SESSIONS = tomllib.loads((HERE / "claude_sessions/sessions.toml").read_text())
SYSCALLS = "connect,sendto,sendmsg,sendmmsg,execve,write,writev"
RUN_TEST = "python3 -B test_calc.py"  # -B: a cached calc.py could hide an edit of the same second
ALLOWED = f"Bash({RUN_TEST})"
ASIDE = "Say what the function in calc.py returns."  # the subagent's prompt
SEEN = "It returns the sum."
AGAIN = "Run the test once more."
SETTINGS = {"node_id": "node-b", "name": "b", "accounts": True}
PAGE_S = 20
AGAIN_S = 3
SETTLE_S = 1


class ClaudeNode(Node):
    """The front with the Messages API on, and an engine that follows one script a prompt."""

    def __init__(self, folder, script, on=True, *, tls=False):
        super().__init__(folder, [], {**SETTINGS, "claude_api": on}, tls=tls)
        self.script = script  # prompt -> (the calls to make, what to say then)
        self.answers = {prompt: [] for prompt in script}  # what the client sent back for them
        self.prompts = []  # every request with tools, as (the prompt it is about, its messages)

    def chat(self, body):
        answer = chunks if body.get("stream") else completion
        messages = body["messages"]
        found = [
            (place, prompt)
            for place, message in enumerate(messages)
            for prompt in self.script
            if message["role"] == "user" and prompt in json.dumps(message["content"])
        ]
        if not body.get("tools") or not found:  # a side request, a title say
            return answer({"content": "calc"})
        place, prompt = found[-1]
        self.prompts.append((prompt, messages))
        results = [m["content"] for m in messages[place:] if m["role"] == "tool"]
        steps, words = self.script[prompt]
        if len(results) > len(self.answers[prompt]):
            self.answers[prompt] = [json.dumps(result) for result in results]
        if len(results) == len(steps):
            return answer({"content": words})
        name, given = steps[len(results)]
        assert name in [tool["function"]["name"] for tool in body["tools"]]
        call = {"name": name, "arguments": json.dumps(given)}
        call = {"index": 0, "id": f"call_{len(results)}", "type": "function", "function": call}
        return answer({"tool_calls": [call]}, finish="tool_calls")

    def settings(self):
        """The least a session needs, set by hand; `ragon claude` sets the whole block of §9.1."""
        return {
            "ANTHROPIC_BASE_URL": self.origin,
            "ANTHROPIC_AUTH_TOKEN": self.key,
            "ANTHROPIC_MODEL": MODEL,
            "ANTHROPIC_DEFAULT_HAIKU_MODEL": MODEL,
            "CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC": "1",
            # Without it an interactive session fetches the vendor's plugin list all the same.
            "CLAUDE_CODE_DISABLE_OFFICIAL_MARKETPLACE_AUTOINSTALL": "1",
        }


class Place:
    """A broken repository, a home of its own, and the clients."""

    def __init__(self, folder):
        self.clients = Path(os.environ["RAGON_CLAUDE_SESSIONS"]).resolve()
        found = list(self.clients.glob("npm/node_modules/@anthropic-ai/claude-code-linux-*/claude"))
        assert len(found) == 1, f"no client in {self.clients}"
        self.claude = str(found[0])
        for tool in ("strace", "tmux", "node"):
            assert shutil.which(tool), f"{tool} is not installed"
        # The client compares real paths with the folder it was started in.
        self.folder = folder.resolve()
        self.repo, self.home = self.folder / "repo", self.folder / "home"
        self.repo.mkdir()
        self.home.mkdir()
        self.calc = self.repo / "calc.py"
        self.calc.write_text(BROKEN)
        (self.repo / "test_calc.py").write_text(CHECK)
        self.trace = self.folder / "trace"
        self.nodes = []

    def node(self, script, on=True, *, tls=False):
        self.nodes.append(ClaudeNode(self.folder, script, on, tls=tls))
        return self.nodes[-1]

    def fix(self):
        """The calls that mend the repository: read the file, edit it, run its test."""
        old, new = "return a - b", "return a + b"
        return [
            ("Read", {"file_path": str(self.calc)}),
            ("Edit", {"file_path": str(self.calc), "old_string": old, "new_string": new}),
            ("Bash", {"command": RUN_TEST, "description": "Run the test"}),
        ]

    def traced(self, *command):
        return [*EgressAudit.strace_command(str(self.trace), SYSCALLS), *map(str, command)]

    def wrapper(self, *command):
        """A program that runs the command and its own arguments traced, each start in its own file."""
        program = self.folder / "traced"
        words = shlex.join(self.traced()), shlex.join(map(str, command))
        program.write_text(f'#!/bin/sh\nexec {words[0]}.$$ {words[1]} "$@"\n')
        program.chmod(0o755)
        return program

    def settle(self, node, **more):
        """The user's settings file as `ragon claude --settings` has it, in a folder they trust."""
        settings = self.home / ".claude/settings.json"
        settings.parent.mkdir()
        settings.write_text(json.dumps({"env": node.settings(), **more}))
        trusted = {str(self.repo): {"hasTrustDialogAccepted": True}}
        state = {"hasCompletedOnboarding": True, "projects": trusted}
        (self.home / ".claude.json").write_text(json.dumps(state))

    def was_mended(self, node, output, *linked):
        """The file is right, its test ran green in the client, and it talked to the node only.

        `linked` is what else on this machine it must have talked to: the IDE it runs in.
        """
        assert self.calc.read_text() == FIXED, output
        assert GREEN in node.answers[TASK][-1], output
        traces = [trace.read_text(errors="replace") for trace in self.folder.glob("trace*")]
        seen = StraceParser.parse("".join(traces))
        assert "claude" in seen.processes, seen.processes
        assert (set(seen.destinations), seen.dns_names) == ({node.address, *linked}, {})


@pytest.fixture
def place(tmp_path, monkeypatch):
    if "RAGON_CLAUDE_SESSIONS" not in os.environ:
        pytest.skip("the clients are not installed")
    lines = []
    monkeypatch.setattr(ModelGateService, "log", classmethod(lambda cls, line: lines.append(line)))
    here = Place(tmp_path)
    here.lines = lines
    yield here
    for node in here.nodes:
        node.stop()


def test_the_scripted_test_sees_an_edit_of_the_same_second(tmp_path):
    """Python's cache knows a file by its size and the second it changed; the edit keeps both."""
    calc = tmp_path / "calc.py"
    (tmp_path / "test_calc.py").write_text(CHECK)
    for source, green in ((BROKEN, False), (FIXED, True)):
        calc.write_text(source)
        os.utime(calc, (1_700_000_000, 1_700_000_000))
        done = run(shlex.split(RUN_TEST), tmp_path, tmp_path)
        assert (GREEN in done.stdout) is green, done.stdout + done.stderr


def one_prompt(place, task=TASK):
    options = ["-p", "--output-format", "json", "--permission-mode", "acceptEdits"]
    return place.traced(place.claude, *options, "--allowedTools", ALLOWED, "--", task)


def test_one_prompt_in_the_terminal(place):
    """`claude -p`: a tool error, a red test, the edit, a subagent, and the test green."""
    read, edit, test = place.fix()
    lost = ("Read", {"file_path": str(place.repo / "sum.py")})
    aside = {"description": "Look at calc.py", "prompt": ASIDE, "run_in_background": False}
    ask = ("Agent", {**aside, "subagent_type": "general-purpose"})
    steps = [lost, read, test, edit, ask, test]
    node = place.node({TASK: (steps, DONE), ASIDE: ([read], SEEN)})
    done = run(one_prompt(place), place.home, place.repo, node.settings())
    output = (done.stdout + done.stderr)[-3000:]
    assert done.returncode == 0, output
    result = json.loads(done.stdout)
    assert (result["result"], result["is_error"]) == (DONE, False), output
    assert result["permission_denials"] == [], output
    missing, text, red, _, said, _ = node.answers[TASK]
    assert "does not exist" in missing
    assert "return a - b" in text
    assert "AssertionError" in red and GREEN not in red
    assert SEEN in said
    assert "return a + b" in node.answers[ASIDE][0]
    place.was_mended(node, output)


def test_the_settings_can_come_from_the_users_settings_file(place):
    """The same client with nothing in its environment: the `env` block of its settings file is read.

    An IDE extension gets its settings this way (CL-36). This is the terminal client, not an IDE.
    """
    node = place.node({TASK: (place.fix(), DONE)})
    settings = place.home / ".claude/settings.json"
    settings.parent.mkdir()
    settings.write_text(json.dumps({"env": node.settings()}))
    done = run(one_prompt(place), place.home, place.repo)
    output = (done.stdout + done.stderr)[-3000:]
    assert done.returncode == 0, output
    place.was_mended(node, output)


class Ragon:
    """A built launcher whose user is signed in to the node and has Claude Code on PATH."""

    def __init__(self, place, node, switch):
        self.program, self.place, self.node = os.environ["RAGON_E2E_RAGON"], place, node
        config = place.home / ".config/dreamference/config.toml"
        config.parent.mkdir(parents=True)
        config.write_text(f"[features]\nclaude_api = {str(switch).lower()}\n")
        programs = place.home / "programs"
        programs.mkdir()
        (programs / "claude").symlink_to(place.claude)
        self.env = {
            "PATH": f"{programs}{os.pathsep}{os.environ['PATH']}",
            "DREAMFERENCE_VLLM_HOST": node.origin,
            # Of the user's own shell: neither may reach the session.
            "ANTHROPIC_API_KEY": "not-the-nodes",
            "CLAUDE_CODE_USE_BEDROCK": "1",
        }
        assert node.fingerprint is not None
        login = [
            self.program,
            "login",
            "--username",
            USER,
            "--password-stdin",
            "--fingerprint",
            node.fingerprint,
        ]
        done = subprocess.run(
            login,
            input=PASSWORD + "\n",
            env={"HOME": str(place.home), **self.env},
            capture_output=True,
            text=True,
            timeout=PAGE_S,
            check=False,
        )
        assert done.returncode == 0, done.stdout + done.stderr

    def keys(self):
        return [name for name in self.node.key_names() if name.startswith("claude-code-")]

    def run(self, command):
        return run(command, self.place.home, self.place.repo, self.env)


@pytest.fixture
def ragon(place, monkeypatch):
    # `ragon claude` hands the node's window to the client, which refuses to start in a tiny one.
    monkeypatch.setattr(recorded_engine, "WINDOW", 65536)
    if not os.access(os.environ.get("RAGON_E2E_RAGON", ""), os.X_OK):
        if os.environ.get("RAGON_E2E_REQUIRE") == "1":
            pytest.fail("RAGON_E2E_RAGON does not name a built ragon")
        pytest.skip("no built ragon")

    def start(switch=True):
        return Ragon(place, place.node({TASK: (place.fix(), DONE)}, tls=True), switch)

    return start


def test_a_session_started_by_ragon_claude(place, ragon):
    """One command, no setting by hand: the file is mended, and everything went to the node."""
    here = ragon()
    settings = place.home / ".claude/settings.json"
    settings.parent.mkdir()
    original = json.dumps(
        {"env": {"ANTHROPIC_API_KEY": "fixture-key", "CLAUDE_CODE_USE_BEDROCK": "1"}}
    )
    settings.write_text(original)
    options = ["-p", "--output-format", "json", "--permission-mode", "acceptEdits"]
    words = ["claude", *options, "--allowedTools", ALLOWED, "--", TASK]
    for turn in (1, 2):
        done = here.run(place.traced(here.program, *words))
        output = (done.stdout + done.stderr)[-3000:]
        assert done.returncode == 0, output
        assert json.loads(done.stdout)["result"] == DONE, output
        said = "Claude Code on b: the answers come from the node's own model"
        assert any(line.startswith(said) for line in done.stderr.splitlines()), output
        place.was_mended(here.node, output)
        assert len(here.keys()) == 1, f"one key for this machine, also in run {turn}"
        place.calc.write_text(BROKEN)
    assert settings.read_text() == original
    # A key that was revoked in between is replaced, not sent again and again.
    here.node.revoke_keys()
    done = here.run([here.program, *words])
    assert done.returncode == 0, (done.stdout + done.stderr)[-3000:]
    assert (place.calc.read_text(), len(here.keys())) == (FIXED, 2)


@pytest.mark.parametrize("options", [("--settings", "mine.json"), ("--settings=mine.json",)])
def test_ragon_claude_refuses_explicit_session_settings(place, ragon, options):
    """Refuse before launching the client or obtaining a node key."""
    here = ragon()
    client = place.home / "programs/claude"
    client.unlink()
    client.write_text("#!/bin/sh\nexit 42\n")
    client.chmod(0o700)
    done = here.run([here.program, "claude", *options, "-p", TASK])
    output = done.stdout + done.stderr
    assert done.returncode == 1, output
    assert "remove the session's --settings option" in output
    assert here.keys() == [] and here.node.prompts == []


def test_the_lines_of_ragon_claude_env_serve_any_client(place, ragon):
    here = ragon()
    export = shlex.join([here.program, "claude", "--env", "sh"])
    script = (
        f'lines=$({export}) || exit; eval "$lines" || exit; '
        'if [[ -v CLAUDE_CODE_USE_BEDROCK ]]; then echo "Bedrock flag survived" >&2; exit 1; fi; '
        'exec "$@"'
    )
    done = here.run(["bash", "-c", script, "bash", *one_prompt(place)])
    output = (done.stdout + done.stderr)[-3000:]
    assert done.returncode == 0, output
    place.was_mended(here.node, output)


class OtherProvider:
    """A local endpoint that stands for another provider and records what reaches it."""

    def __init__(self):
        requests = self.requests = []

        class Handler(BaseHTTPRequestHandler):
            def do_POST(self):
                self.rfile.read(int(self.headers.get("content-length", 0)))
                requests.append(self.path)
                self.send_response(400)  # the client does not try a 400 again
                self.send_header("content-length", "0")
                self.end_headers()

            def log_message(self, *args):
                pass

        self.server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self.address = f"127.0.0.1:{self.server.server_port}"
        threading.Thread(target=self.server.serve_forever, daemon=True).start()

    def chosen_by(self, how):
        """The `env` of a settings file that sends the client here."""
        url = f"http://{self.address}"
        if how == "address":
            return {"ANTHROPIC_BASE_URL": url}
        return {
            "CLAUDE_CODE_USE_BEDROCK": "1",
            "ANTHROPIC_BEDROCK_BASE_URL": url,
            "CLAUDE_CODE_SKIP_BEDROCK_AUTH": "1",
            "AWS_REGION": "us-east-1",
            "AWS_EC2_METADATA_DISABLED": "true",
        }

    def stop(self):
        self.server.shutdown()
        self.server.server_close()


@pytest.fixture
def other():
    provider = OtherProvider()
    yield provider
    provider.stop()


@pytest.mark.parametrize("how", ["bedrock", "address"])
def test_claude_env_never_leads_a_client_to_the_users_other_provider(place, ragon, other, how):
    """A caller that reads the exit status, takes the lines and starts the client (#1361)."""
    here = ragon()
    settings = place.home / ".claude/settings.json"
    settings.parent.mkdir()
    original = json.dumps({"env": other.chosen_by(how)})
    settings.write_text(original)
    export = shlex.join([here.program, "claude", "--env", "sh"])
    script = f'lines=$({export}) || exit; eval "$lines" || exit; exec "$@"'
    done = here.run(["bash", "-c", script, "bash", *one_prompt(place)])
    output = (done.stdout + done.stderr)[-3000:]
    assert other.requests == [], output
    assert done.returncode == 1 and here.node.prompts == [], output
    assert settings.read_text() == original


@pytest.mark.parametrize("how", ["bedrock", "address"])
def test_claude_env_stops_a_caller_that_evals_without_checking_status(place, ragon, other, how):
    """`eval "$(ragon claude --env)" && claude` fails before starting the client (#1850)."""
    here = ragon()
    settings = place.home / ".claude/settings.json"
    settings.parent.mkdir()
    original = json.dumps({"env": other.chosen_by(how)})
    settings.write_text(original)
    export = shlex.join([here.program, "claude", "--env", "sh"])
    script = f'eval "$({export})" && echo STARTED && exec "$@"'
    done = here.run(["bash", "-c", script, "bash", *one_prompt(place)])
    output = (done.stdout + done.stderr)[-3000:]
    assert "STARTED" not in done.stdout and other.requests == [], output
    assert done.returncode != 0 and here.node.prompts == [], output
    assert settings.read_text() == original


def test_claude_env_refuses_another_auth_token_in_user_settings(place, ragon):
    """A user-settings ANTHROPIC_AUTH_TOKEN other than this node's key is named and refused (#1850)."""
    here = ragon()
    settings = place.home / ".claude/settings.json"
    settings.parent.mkdir()
    original = json.dumps({"env": {"ANTHROPIC_AUTH_TOKEN": "sk-other-provider-token"}})
    settings.write_text(original)
    export = shlex.join([here.program, "claude", "--env", "sh"])
    script = f'eval "$({export})" && exec "$@"'
    done = here.run(["bash", "-c", script, "bash", *one_prompt(place)])
    output = (done.stdout + done.stderr)[-3000:]
    assert done.returncode != 0 and here.node.prompts == [], output
    assert "ANTHROPIC_AUTH_TOKEN" in done.stderr
    assert "sk-other-provider-token" not in output
    assert settings.read_text() == original


@pytest.mark.parametrize("shell", ["sh", "powershell"])
@pytest.mark.parametrize(
    "name",
    ["CLAUDE_CODE_USE_BEDROCK", "ANTHROPIC_API_KEY", "ANTHROPIC_AUTH_TOKEN", "ANTHROPIC_BASE_URL"],
)
def test_claude_env_prints_nothing_over_a_user_setting(place, ragon, shell, name):
    here = ragon()
    config = place.home / "client-config"
    config.mkdir()
    here.env["CLAUDE_CONFIG_DIR"] = str(config)
    settings = config / "settings.json"
    value = "http://127.0.0.1:9/fixture-value" if name.endswith("URL") else "fixture-value"
    if name.startswith("CLAUDE_CODE_USE_"):
        value = "true"  # any other word is off
    # With the byte order mark some Windows editors write; the client reads past it.
    original = "\ufeff" + json.dumps({"env": {name: value, "UNRELATED": "keep"}})
    settings.write_text(original, encoding="utf-8")
    done = here.run([here.program, "claude", "--env", shell])
    assert done.returncode == 1, done.stderr
    expected = "false\n" if shell == "sh" else "throw 'ragon claude --env failed'\n"
    assert done.stdout == expected
    for words in (name, "`ragon claude`", "take the setting out", str(settings)):
        assert words in done.stderr
    assert "fixture-value" not in done.stderr and "UNRELATED" not in done.stderr
    assert settings.read_text(encoding="utf-8") == original


def after_the_powershell_lines(env, lines):
    """ENV as PowerShell would have it after the lines of `--env powershell`."""
    env = dict(env)
    for line in lines.splitlines():
        if line.startswith("Remove-Item Env:"):
            env.pop(line.removeprefix("Remove-Item Env:").split()[0], None)
        else:
            name, value = line.removeprefix("$env:").split(" = ", 1)
            env[name] = value[1:-1].replace("''", "'")
    return env


@pytest.mark.parametrize("shell", ["sh", "powershell"])
@pytest.mark.parametrize("off", ["0", "false", "off"])
def test_claude_env_serves_a_user_who_turned_the_providers_off(place, ragon, shell, off):
    """A switch the client reads as off chooses no provider: the lines come and lead to the node."""
    here = ragon()
    settings = place.home / ".claude/settings.json"
    settings.parent.mkdir()
    providers = ["BEDROCK", "VERTEX", "FOUNDRY", "MANTLE"]
    providers += ["ANTHROPIC_AWS", "ANTHROPIC_GOOGLE_CLOUD"]
    switches = [f"CLAUDE_CODE_USE_{name}" for name in providers]
    switches.append("CLAUDE_CODE_PROVIDER_MANAGED_BY_HOST")
    original = json.dumps({"env": dict.fromkeys(switches, off)})
    settings.write_text(original)
    done = here.run([here.program, "claude", "--env", shell])
    assert done.returncode == 0 and "user settings" not in done.stderr, done.stderr
    env = here.env
    if shell == "sh":
        script = 'eval "$1" || exit; shift; exec "$@"'
        command = ["bash", "-c", script, "bash", done.stdout, *one_prompt(place)]
    else:
        command, env = one_prompt(place), after_the_powershell_lines(here.env, done.stdout)
    client = run(command, place.home, place.repo, env)
    output = (client.stdout + client.stderr)[-3000:]
    assert client.returncode == 0, output
    place.was_mended(here.node, output)
    assert settings.read_text() == original


@pytest.mark.parametrize("shell", ["sh", "powershell"])
def test_claude_env_is_unchanged_without_such_a_setting(place, ragon, shell):
    """Also over the file `ragon claude --settings` leaves: this node's address and key, the rest empty."""
    here = ragon()
    words = [here.program, "claude", "--env", shell]
    plain = here.run(words)
    assert plain.returncode == 0 and "user settings" not in plain.stderr, plain.stderr
    (saved,) = (place.home / ".ragon/claude-code").glob("*.json")
    node_key = json.loads(saved.read_text())["env"]["ANTHROPIC_AUTH_TOKEN"]
    settings = place.home / ".claude/settings.json"
    settings.parent.mkdir()
    env = {
        "ANTHROPIC_BASE_URL": f"{here.node.origin}/",
        "ANTHROPIC_AUTH_TOKEN": node_key,
        "CLAUDE_CODE_USE_BEDROCK": "",
    }
    settings.write_text(json.dumps({"env": env}))
    done = here.run(words)
    assert (done.returncode, done.stdout) == (0, plain.stdout), done.stderr
    assert "user settings" not in done.stderr, done.stderr


def test_claude_env_says_when_it_cannot_read_the_user_settings(place, ragon):
    here = ragon()
    settings = place.home / ".claude/settings.json"
    settings.parent.mkdir()
    settings.write_text('{"env": fixture-broken')
    done = here.run([here.program, "claude", "--env", "sh"])
    assert done.returncode == 0, done.stderr
    assert "export ANTHROPIC_BASE_URL=" in done.stdout
    assert "Could not check Claude Code's user settings" in done.stderr
    assert "fixture-broken" not in done.stderr
    assert settings.read_text() == '{"env": fixture-broken'


@pytest.mark.parametrize(
    "name", ["CLAUDE_CODE_PROVIDER_MANAGED_BY_HOST", "CLAUDE_CODE_OAUTH_TOKEN"]
)
def test_a_session_clears_the_users_provider_settings(place, ragon, name):
    here = ragon()
    settings = place.home / ".claude/settings.json"
    settings.parent.mkdir()
    original = json.dumps({"env": {name: "fixture-value"}})
    settings.write_text(original)
    options = ["-p", "--output-format", "json", "--permission-mode", "acceptEdits"]
    done = here.run(
        place.traced(here.program, "claude", *options, "--allowedTools", ALLOWED, "--", TASK)
    )
    output = (done.stdout + done.stderr)[-3000:]
    assert done.returncode == 0, output
    assert json.loads(done.stdout)["result"] == DONE, output
    place.was_mended(here.node, output)
    assert settings.read_text() == original
    (saved,) = (place.home / ".ragon/claude-code").glob("*.json")
    assert json.loads(saved.read_text())["env"].get(name) == "", name


def test_without_the_switch_ragon_claude_is_a_prompt_as_before(place, ragon):
    here = ragon(switch=False)
    done = here.run([here.program, "claude", "--env"])
    assert done.returncode != 0
    assert "ANTHROPIC" not in done.stdout + done.stderr
    assert here.keys() == [] and here.node.prompts == []


@pytest.mark.parametrize("language", ["python", "typescript"])
def test_an_agent_sdk_loop(place, language):
    node = place.node({TASK: (place.fix(), DONE)})
    command = {
        "python": [place.clients / "python/bin/python", HERE / "claude_sessions/loop.py"],
        "typescript": ["node", place.clients / "npm/loop.mjs"],
    }[language]
    done = run(place.traced(*command, TASK, ALLOWED), place.home, place.repo, node.settings())
    output = (done.stdout + done.stderr)[-3000:]
    assert (done.returncode, done.stdout.strip()) == (0, DONE), output
    place.was_mended(node, output)


def test_with_the_switch_off_the_front_answers_as_before(place):
    """The path goes on to the engine, which has no such route: no session, and nothing changed."""
    node = place.node({TASK: (place.fix(), DONE)}, on=False)
    client = http.client.HTTPConnection(node.address, timeout=PAGE_S)
    body = {"model": MODEL, "max_tokens": 8, "messages": [{"role": "user", "content": TASK}]}
    headers = {"Authorization": f"Bearer {node.key}", "anthropic-version": "2023-06-01"}
    client.request("POST", "/v1/messages", json.dumps(body), headers)
    answer = client.getresponse()
    assert (answer.status, json.loads(answer.read())) == (404, {"error": {"message": "no route"}})
    client.close()
    done = run(one_prompt(place), place.home, place.repo, node.settings())
    assert done.returncode != 0
    assert (place.calc.read_text(), node.prompts) == (BROKEN, [])


class Terminal:
    """A terminal of its own (`tmux`), driven by what is on its screen."""

    def __init__(self, place, command, settings):
        self.tmux = ["tmux", "-S", str(place.folder / "tmux")]
        env = {"HOME": place.home, "PATH": os.environ["PATH"], "TERM": "xterm-256color"}
        env |= {"LANG": "C.UTF-8", **settings}
        start = ["-f", "/dev/null", "new-session", "-d", "-x", "120", "-y", "50"]
        inside = ["env", "-i", *(f"{name}={value}" for name, value in env.items()), *command]
        self.call(*start, "-c", str(place.repo), *inside)

    def call(self, *words):
        done = subprocess.run([*self.tmux, *words], capture_output=True, text=True, check=False)
        assert done.returncode == 0, f"tmux {words[0]}: {done.stderr}"
        return done.stdout

    def lines(self):
        return self.call("capture-pane", "-p", "-J").splitlines()

    def wait(self, *words, press=None):
        """Waits for a line with all these words; `press` is a key that leads there.

        The key is sent once: a second one would wait in the terminal for the next page, and Enter
        on the trust question means "No, exit" (#2311). It goes out when the screen that asks for it
        has stood still for `SETTLE_S`, so that the page listens.
        """
        end, seen, since = time.monotonic() + PAGE_S, None, 0.0
        while True:
            lines = self.lines()
            if any(all(word in line for word in words) for line in lines):
                return
            assert time.monotonic() < end, "\n".join([f"never saw {words}", *lines])
            if lines != seen:
                seen, since = lines, time.monotonic()
            elif press and time.monotonic() - since >= SETTLE_S:
                self.call("send-keys", press)
                press = None
            time.sleep(0.1)

    def nudge(self, key):
        """Presses a key that answers nothing until the screen moves: the client listens then.

        For the first page, which can be drawn before the client reads its keys.
        """
        before, end = self.lines(), time.monotonic() + PAGE_S
        while self.lines() == before:
            assert time.monotonic() < end, "\n".join([f"{key} moved nothing", *before])
            self.call("send-keys", key)
            time.sleep(AGAIN_S if self.lines() == before else 0)

    def enter(self, text):
        """Types a prompt, and sends it once it is in the box."""
        self.call("send-keys", "-l", text)
        self.wait(text)
        self.call("send-keys", "Enter")

    def close(self):
        subprocess.run([*self.tmux, "kill-server"], capture_output=True, check=False)


# A stand-in client for the two pages in front of the trust question. It takes longer than any retry
# to draw that question; a key sent meanwhile waits in the terminal and answers it (#2311).
_SLOW_CLIENT = """
import sys, time, tty
tty.setcbreak(sys.stdin.fileno())
print("Press Enter to continue", flush=True)
sys.stdin.read(1)
time.sleep(5)
print("\\x1b[2J\\x1b[HTrust this folder?\\n> No, exit\\n  Yes, I trust this folder", flush=True)
import select
if select.select([sys.stdin], [], [], 0.5)[0]:
    sys.exit(1)
time.sleep(60)
"""


@pytest.mark.skipif(not shutil.which("tmux"), reason="needs tmux")
def test_a_slow_client_is_not_sent_a_second_key_for_one_page(tmp_path):
    place = SimpleNamespace(folder=tmp_path, home=tmp_path, repo=tmp_path)
    terminal = Terminal(place, [sys.executable, "-c", _SLOW_CLIENT], {})
    try:
        terminal.wait("Trust this folder?", press="Enter")
        time.sleep(1)
        assert any("Trust this folder?" in line for line in terminal.lines())
    finally:
        terminal.close()


def test_an_interactive_session_in_a_terminal(place):
    """First start, the trust question, the task, `/compact`, and one more prompt after it."""
    again = [place.fix()[-1]]
    node = place.node({TASK: (place.fix(), DONE), AGAIN: (again, "Still green.")})
    command = [place.claude, "--permission-mode", "acceptEdits", "--allowedTools", ALLOWED]
    terminal = Terminal(place, place.traced(*command), node.settings())
    try:
        terminal.wait("enter to continue")
        terminal.nudge("Down")
        terminal.wait("Press Enter to continue", press="Enter")
        terminal.wait("Trust this folder?", press="Enter")
        assert node.prompts == []
        terminal.wait("\u276f", "Yes, I trust this folder", press="Down")
        terminal.wait("accept edits on", press="Enter")
        terminal.enter(TASK)
        terminal.wait("●", DONE)
        whole = node.prompts[-1][1]
        assert [m["role"] for m in whole].count("tool") == 3
        terminal.enter("/compact")
        terminal.wait("Compacted")
        terminal.enter(AGAIN)
        terminal.wait("●", "Still green.")
        output = "\n".join(terminal.lines())
    finally:
        terminal.close()
    # The turns before `/compact` went out of the prompt, and the engine's summary of them went in.
    first = next(messages for prompt, messages in node.prompts if prompt == AGAIN)
    assert not [m for m in first if m["role"] == "tool"]
    assert DONE in json.dumps(first)
    assert GREEN in node.answers[AGAIN][0]
    place.was_mended(node, output)


@pytest.fixture
def ide(place):
    folder = os.environ.get("RAGON_CLAUDE_IDES")
    if not folder:
        pytest.skip("the IDEs are not installed")
    opened = []

    def start(kind):
        opened.append(kind(place, folder))
        return opened[-1]

    yield start
    for each in opened:
        each.close()


def test_a_session_in_the_vs_code_extension(place, ide):
    """The task in the extension's tab; the edit goes through, and the command is asked about."""
    node = place.node({TASK: (place.fix(), DONE)})
    place.settle(node)
    asked = ide(VsCode).ask(TASK, DONE)
    assert len(asked) == 1 and RUN_TEST in asked[0], asked
    place.was_mended(node, asked)


def test_a_session_the_jetbrains_plugin_opens(place, ide):
    """The plugin's key opens the client in the IDE's terminal, linked to the IDE."""
    node = place.node({TASK: (place.fix(), DONE)})
    place.settle(node, permissions={"defaultMode": "acceptEdits", "allow": [ALLOWED]})
    idea = ide(JetBrains)
    port = idea.ask(TASK, DONE)
    place.was_mended(node, idea.drawn()[-3000:], f"127.0.0.1:{port}")


# -- what has run -----------------------------------------------------------------------------------


def test_the_list_of_sessions_says_what_ran_and_what_did_not():
    names = {name for name in globals() if name.startswith("test_")}
    for session, test in SESSIONS["recorded"].items():
        assert test.split("[")[0] in names, session
    clients = {
        "terminal, one prompt",
        "terminal, interactive",
        "VS Code extension",
        "JetBrains plugin",
        "Agent SDK, Python",
        "Agent SDK, TypeScript",
    }
    assert set(SESSIONS["model"]) == clients
    for session, runs in SESSIONS["model"].items():
        assert set(runs) == {"linux", "macos", "windows"}, session
        for record in runs.values():
            assert record == "not yet" or (HERE.parent / record).is_file(), (session, record)
    # A client is in the workflow, or the list says why not.
    assert clients - set(SESSIONS["recorded"]) <= set(SESSIONS["missing"])
