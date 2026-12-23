"""The Claude terminal client and both Agent SDKs, unmodified, against a node front (CA11, CL-43).

Each session fixes a small repository through the real gate: sign-in on, `[features] claude_api` on,
a real key of one user. The engine's part is recorded (what it answers after each tool result); the
client's part is its own: prompts, tools, permissions and files. Every session runs under `strace`,
and its processes may connect to the node only (CL-44). Installed by
`tests/claude_sessions/install.sh DIR`; without `RAGON_CLAUDE_SESSIONS=DIR` the sessions skip.
`tests/claude_sessions/sessions.toml` lists them, and the sessions with a real model not yet run.
"""

import http.client
import json
import os
import shutil
import subprocess
import sys
import time
import tomllib
from pathlib import Path

import pytest

sys.path.insert(0, str(Path(__file__).parent / "fixtures"))
from recorded_engine import MODEL, chunks, completion
from smoke_node import BROKEN, CHECK, DONE, FIXED, GREEN, TASK, Node, run

from dreamference.audit.egress_audit import EgressAudit
from dreamference.audit.strace_parser import StraceParser
from dreamference.vllm_server.model_gate_service import ModelGateService

HERE = Path(__file__).parent
SESSIONS = tomllib.loads((HERE / "claude_sessions/sessions.toml").read_text())
SYSCALLS = "connect,sendto,sendmsg,sendmmsg,execve,write,writev"
RUN_TEST = "python3 test_calc.py"
ALLOWED = f"Bash({RUN_TEST})"
ASIDE = "Say what the function in calc.py returns."  # the subagent's prompt
SEEN = "It returns the sum."
AGAIN = "Run the test once more."
PAGE_S = 20
AGAIN_S = 3


class ClaudeNode(Node):
    """The front with the Messages API on, and an engine that follows one script a prompt."""

    def __init__(self, folder, script, on=True):
        super().__init__(folder, [], {"claude_api": on})
        self.address = self.url.removeprefix("http://").removesuffix("/v1")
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
        """What `ragon claude` has to set for a session (§9.1), here by hand until it exists."""
        return {
            "ANTHROPIC_BASE_URL": f"http://{self.address}",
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

    def node(self, script, on=True):
        self.nodes.append(ClaudeNode(self.folder, script, on))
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

    def was_mended(self, node, output):
        """The file is right, its test ran green in the client, and it talked to the node only."""
        assert self.calc.read_text() == FIXED, output
        assert GREEN in node.answers[TASK][-1], output
        seen = StraceParser.parse(self.trace.read_text(errors="replace"))
        assert "claude" in seen.processes, seen.processes
        assert (set(seen.destinations), seen.dns_names) == ({node.address}, {})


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

        A key can come before the page listens, so it is pressed again, but not at once: a second
        Enter must not answer the next page.
        """
        end, due = time.monotonic() + PAGE_S, time.monotonic()
        while not any(all(word in line for word in words) for line in self.lines()):
            assert time.monotonic() < end, "\n".join([f"never saw {words}", *self.lines()])
            if press and time.monotonic() >= due:
                self.call("send-keys", press)
                due = time.monotonic() + AGAIN_S
            time.sleep(0.1)

    def enter(self, text):
        """Types a prompt, and sends it once it is in the box."""
        self.call("send-keys", "-l", text)
        self.wait(text)
        self.call("send-keys", "Enter")

    def close(self):
        subprocess.run([*self.tmux, "kill-server"], capture_output=True, check=False)


def test_an_interactive_session_in_a_terminal(place):
    """First start, the trust question, the task, `/compact`, and one more prompt after it."""
    again = [place.fix()[-1]]
    node = place.node({TASK: (place.fix(), DONE), AGAIN: (again, "Still green.")})
    command = [place.claude, "--permission-mode", "acceptEdits", "--allowedTools", ALLOWED]
    terminal = Terminal(place, place.traced(*command), node.settings())
    try:
        terminal.wait("enter to continue")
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
