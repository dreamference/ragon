"""A node whose accounts service can be stopped and started again, for the tests of a restart and an outage.

Each `LiveNode` has a home of its own. The shipped code writes its role, its certificate and what its gate
says of it; the accounts service is its own process, as its unit starts it, and the gate is the shipped one.
Only the model server behind the gate is a stand-in. Built on `_gate` of tests/test_e2e_node_request.py.
"""

import json
import os
import shutil
import ssl
import subprocess
import sys
import tempfile
import time
import urllib.error
import urllib.request
from contextlib import ExitStack
from pathlib import Path

import pytest

from tests.test_accounts_page_browser import NODE, PLAYWRIGHT_DIR, RAGON, REQUIRED
from tests.test_e2e_node_request import _gate

REPO = Path(__file__).resolve().parents[1]
# The gate of the files that open no browser; tests/test_accounts_page_browser.py has the other files'.
NEEDS_RAGON = [
    pytest.mark.installed_binary,
    pytest.mark.skipif(not RAGON and not REQUIRED, reason="needs RAGON_E2E_RAGON"),
]
PASSWORD = "disposable-fixture-password"
# Runs in the node's home with the node's own code: its role, its accounts, its gate's files.
SET_UP = """
import json, sys
from pathlib import Path
from dreamference.accounts.accounts_store import AccountsStore
from dreamference.node.node_identity import NodeIdentity
from dreamference.node.node_settings import NodeSettings
from dreamference.vllm_server import model_gate
from dreamference.vllm_server.model_gate_tls import ModelGateTls
asked = json.loads(sys.argv[1])
node_id = NodeIdentity.ensure()
if asked["primary"]:
    NodeSettings.set_pinned_primary(asked["primary"])
elif asked["accounts"]:
    NodeSettings.set_self_primary()
    store = AccountsStore(AccountsStore.default_path())
    for name in asked["users"]:
        store.create_user(name, asked["password"])
gate = model_gate.GATE_DIR
(gate / "runtime").mkdir(parents=True)
tls = ModelGateTls.ensure(Path.home() / ".local/share/dreamference/tls", asked["names"])
assert ModelGateTls.stage(tls, gate)
model_gate.ModelGate.write_node_info()
model_gate.ModelGate.write_auth_settings()
print(json.dumps({"id": node_id, "gate": str(gate), "ca": str(tls / "ca.pem")}))
"""


def short_folder(stack):
    """A folder for the homes of one test: a socket in a home has 107 bytes for its whole path."""
    folder = Path(tempfile.mkdtemp(prefix="ln", dir="/tmp"))
    stack.callback(remove, folder)
    return folder


def in_use(folder):
    """Whether a program whose home is in `folder` still runs (Linux; elsewhere nobody is found)."""
    for each in Path("/proc").glob("[0-9]*/environ"):
        try:
            if f"HOME={folder}/".encode() in each.read_bytes():
                return True
        except OSError:
            continue  # another account's, or just ended
    return False


def remove(folder):
    """Removes the homes after the last helper that `ragon` started there, which would make them again."""
    end = time.monotonic() + 15
    while in_use(folder) and time.monotonic() < end:
        time.sleep(0.1)
    shutil.rmtree(folder, ignore_errors=True)


class LiveNode:
    """One node: `url` is its gate, `accounts` its accounts process, `model` what answers behind it."""

    with_accounts = True
    # Where a service manager starts the accounts service; None: this class starts it.
    unit_port = None
    # What its certificate says.
    names = ("localhost",)

    def __init__(self, stack, root, claim, model, users=(), primary=None):
        assert Path(RAGON).is_file(), "RAGON_E2E_RAGON is no file"
        self.home, self.model, self.primary = root, model, primary
        settings = root / ".config" / "dreamference" / "config.toml"
        settings.parent.mkdir(parents=True)
        switch = "true" if self.with_accounts else "false"
        settings.write_text(
            f"[accounts]\nenabled = {switch}\n[node]\nauth_enforce = {switch}\n", encoding="utf-8"
        )
        self.env = {
            "PATH": os.defpath,
            "HOME": str(root),
            "PYTHONPATH": str(REPO),
            "PYTHONDONTWRITEBYTECODE": "1",
        }
        asked = {
            "primary": primary.id if primary else None,
            "accounts": self.with_accounts,
            "users": list(users),
            "password": PASSWORD,
            "names": list(self.names),
        }
        made = json.loads(self.python("-c", SET_UP, json.dumps(asked)).splitlines()[-1])
        self.id, self.state, self.ca = made["id"], Path(made["gate"]), Path(made["ca"])
        if primary:
            pin = root / ".ragon" / "nodes" / primary.id / "ca.pem"
            pin.parent.mkdir(parents=True)
            pin.write_bytes(primary.ca.read_bytes())
        self.accounts_port, self.port = self.unit_port or claim(), claim()
        self.url = f"https://localhost:{self.port}"
        self.accounts = self.gate = None
        stack.callback(self.stop)
        if self.with_accounts and self.unit_port is None:
            self.start_accounts()
        self.start_gate()

    def python(self, *args):
        """Runs the node's own Python code in its home."""
        done = subprocess.run(
            [sys.executable, *args], env=self.env, capture_output=True, text=True, timeout=180
        )
        assert done.returncode == 0, done.stderr[-1500:]
        return done.stdout

    def start_accounts(self):
        """Starts the accounts service by the command of its unit and waits until it answers."""
        role = ["--secondary", "--primary-url", self.primary.url] if self.primary else []
        command = [
            "-m",
            "dreamference.accounts.accounts_service",
            "--port",
            str(self.accounts_port),
        ]
        with (self.home / "accounts.log").open("ab") as log:
            self.accounts = subprocess.Popen(
                [sys.executable, *command, *role], env=self.env, stdout=log, stderr=log
            )
        end = time.monotonic() + 30
        while not self.accounts_listens():
            if self.accounts.poll() is not None or time.monotonic() > end:
                pytest.fail(
                    "no accounts service: " + (self.home / "accounts.log").read_text()[-800:]
                )
            time.sleep(0.05)

    def accounts_listens(self):
        """Whether anything answers at the port of the accounts service."""
        try:
            urllib.request.urlopen(f"http://127.0.0.1:{self.accounts_port}/", timeout=10).close()
        except urllib.error.HTTPError:
            return True
        except OSError:
            return False
        return True

    def stop_accounts(self):
        if self.accounts is not None:
            self.accounts.terminate()
            self.accounts.wait(20)
            self.accounts = None

    def start_gate(self, app_server=None):
        """Opens the gate at the node's port; `app_server` is the socket that sessions are carried to."""
        gate = ExitStack()
        gate.enter_context(
            _gate(self.state, self.accounts_port, self.model.server_port, self.port, app_server)
        )
        self.gate = gate

    def stop_gate(self):
        if self.gate is not None:
            self.gate.close()
            self.gate = None

    def stop(self):
        try:
            self.stop_gate()
        finally:
            self.stop_accounts()

    def call(self, method, path, token=None, body=None):
        """Status and JSON answer of one request through the gate."""
        headers = {"Content-Type": "application/json"}
        if token:
            headers["Authorization"] = f"Bearer {token}"
        data = None if body is None else json.dumps(body).encode()
        request = urllib.request.Request(self.url + path, data, headers, method=method)
        trust = ssl.create_default_context(cafile=str(self.ca))
        try:
            with urllib.request.urlopen(request, timeout=20, context=trust) as answer:
                return answer.status, json.loads(answer.read() or b"{}")
        except urllib.error.HTTPError as refused:
            return refused.code, json.loads(refused.read() or b"{}")

    def sign_in(self, name):
        """The tokens of a new session of `name`."""
        grant = {"grant_type": "password", "username": name, "password": PASSWORD}
        status, tokens = self.call("POST", "/oauth/token", body={**grant, "client_id": "codex-cli"})
        assert status == 200, tokens
        return tokens

    def computer(self, folder=None):
        """A `ragon` that finds this node: in the node's own home, or in `folder` of another account."""
        return Computer(folder or self.home, self.url)

    def serve_web(self, stack, port):
        """Starts `ragon web` as the node's own account; the address of its page."""
        web = self.computer().start(
            "web", "serve", "--port", str(port), "--accounts-port", str(self.accounts_port)
        )
        stack.callback(web.stop)
        web.wait_for("Ragon web server on")
        return f"http://127.0.0.1:{port}/"


class NodeWithoutAccounts(LiveNode):
    with_accounts = False


class Computer:
    """A home with the built `ragon`, which looks for its model server at `url`."""

    def __init__(self, home, url):
        self.home, self.url = home, url
        home.mkdir(exist_ok=True)

    def run(self, *args, url=None, stdin=""):
        """Runs one command to its end."""
        return subprocess.run(
            [RAGON, *args],
            env=self.env(url),
            cwd=self.home,
            input=stdin,
            capture_output=True,
            text=True,
            timeout=90,
        )

    def start(self, *args):
        """Starts one command and goes on."""
        return Running([RAGON, *args], self.env(), self.home)

    def env(self, url=None):
        return {
            "PATH": os.defpath,
            "HOME": str(self.home),
            "TERM": "dumb",
            "XDG_RUNTIME_DIR": str(self.home),
            "DREAMFERENCE_VLLM_HOST": url or self.url,
        }

    def status(self):
        """What `ragon login status --json` says."""
        return json.loads(self.run("login", "status", "--json").stdout.strip().splitlines()[-1])

    def confirm(self, *login, stdin=""):
        """`ragon login` at the node, whose fingerprint its person compared."""
        shown = self.status()["firstTrust"]["fingerprint"]
        done = self.run("login", "--fingerprint", shown, *login, stdin=stdin)
        assert done.returncode == 0, done.stdout + done.stderr

    def sign_in(self, name):
        self.confirm("--username", name, "--password-stdin", stdin=PASSWORD + "\n")

    def ask(self, question, url=None):
        """Asks the model with `ragon exec`."""
        return self.run("exec", "--skip-git-repo-check", question, url=url)


class AskPage:
    """A browser that stays open; `do(step, ...)` is one step of ask_page_driver.js and what it saw."""

    def __init__(self, stack):
        modules = str(Path(PLAYWRIGHT_DIR) / "node_modules")
        self.driver = subprocess.Popen(
            [NODE, str(Path(__file__).with_name("ask_page_driver.js"))],
            env=dict(os.environ, NODE_PATH=modules),
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            text=True,
        )
        stack.callback(self.driver.wait, 20)
        stack.callback(self.driver.stdin.close)

    def do(self, step, **given):
        self.driver.stdin.write(json.dumps({"do": step, **given}) + "\n")
        self.driver.stdin.flush()
        line = self.driver.stdout.readline()
        assert line, "the browser ended"
        return json.loads(line)


class Running:
    """A program that goes on beside the test; `text` is all it printed."""

    def __init__(self, command, env, folder):
        self.log = folder / f"started-{time.monotonic_ns()}.log"
        with self.log.open("wb") as log:
            self.process = subprocess.Popen(
                command, env=env, cwd=folder, stdin=subprocess.DEVNULL, stdout=log, stderr=log
            )

    def text(self):
        return self.log.read_text(errors="replace")

    def wait_for(self, words, seconds=30):
        """Until the program printed `words`."""
        end = time.monotonic() + seconds
        while words not in self.text():
            if self.process.poll() is not None or time.monotonic() > end:
                pytest.fail(f"no {words!r}: {self.text()[-800:]}")
            time.sleep(0.05)

    def ended(self, seconds):
        """Whether the program ends well within `seconds`."""
        try:
            return self.process.wait(seconds) == 0
        except subprocess.TimeoutExpired:
            return False

    def stop(self):
        if self.process.poll() is None:
            self.process.terminate()
        self.process.wait(20)
