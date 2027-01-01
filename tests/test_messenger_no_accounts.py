"""A chat on a node without accounts gets the model's answer, through the built `ragon`.

Telegram pairs with a code of `ragon chat telegram pair`; Signal answers Note to Self with the device
it was paired as before there were accounts. Only the messengers' services and the model are
stand-ins. Run with RAGON_MESSENGER_BIN pointing to a built release executable. Tracker #6870, and
#6862 for Signal's restart.
"""

import hashlib
import json
import os
import re
import secrets
import sys
import time
from contextlib import ExitStack, contextmanager
from pathlib import Path
from tempfile import TemporaryDirectory
from threading import Event

import messenger_node
import pytest
import test_messenger_round_trip as round_trip
from messenger_node import REFUSALS, MessengerNode, NodeEndpoint, TelegramApi, until

pytestmark = pytest.mark.installed_binary

NUMBER = "+15550100001"
STRANGER = 8
# signal-cli for one test: it hands over each line of `inbox` and keeps each request in `requests`.
# Only the one started last does, as a stopped bridge's may outlive it for a moment.
SIGNAL_CLI = """#!{python}
import json, os, sys, threading, time
from pathlib import Path

home = Path(__file__).parent
(home / "running").write_text(str(os.getpid()))


def deliver():
    done = home / "delivered"
    while (home / "running").read_text() == str(os.getpid()):
        lines = (home / "inbox").read_text().splitlines()
        for line in lines[int(done.read_text()) :]:
            done.write_text(str(int(done.read_text()) + 1))
            print(line, flush=True)
        time.sleep(0.05)


threading.Thread(target=deliver, daemon=True).start()
for line in sys.stdin:
    with (home / "requests").open("a") as requests:
        requests.write(line)
    call = json.loads(line)
    result = [] if call["method"] == "listIdentities" else {{"timestamp": time.time_ns() // 1000000}}
    reply = {{"jsonrpc": "2.0", "id": call["id"], "result": result}}
    if call["method"] == "send" and (home / "refuses").exists():
        # It may quote the whole call: the number, the message, and more.
        words = "refused: " + json.dumps(call["params"]) + " Bearer sk-ragon-hunter2hunter2hunter2"
        reply = {{"jsonrpc": "2.0", "id": call["id"], "error": {{"code": -1, "message": words}}}}
    print(json.dumps(reply), flush=True)
"""


class NoAccounts(NodeEndpoint):
    """The gate of a node without accounts, and the model."""

    def do_GET(self):  # noqa: N802
        if self.path == "/ragon/v1/info":
            self.reply(200, {"accounts": False})
        else:
            super().do_GET()


@contextmanager
def node_without_accounts(claim, tmp_path):
    """`messenger_node.running` for a node that never had accounts: nobody signs in."""
    binary = messenger_node.built_ragon()
    home = tmp_path / "home"
    (home / ".ragon" / "chat").mkdir(parents=True)
    config = home / ".config/dreamference/config.toml"
    config.parent.mkdir(parents=True)
    config.write_text("[chat]\n")
    with ExitStack() as stack:
        runtime = stack.enter_context(TemporaryDirectory(prefix="ragon-msg-"))
        server, port = stack.enter_context(
            round_trip.endpoint(claim, slow=False, handler=NoAccounts)
        )
        server.accounts = None
        server.gate_open, server.held, server.release = Event(), Event(), Event()
        server.gate_open.set()
        node = MessengerNode(stack, binary, home, server)
        node.env = {
            "PATH": os.defpath,
            "HOME": str(home),
            "CODEX_HOME": str(node.codex_home),
            "XDG_RUNTIME_DIR": runtime,
            "DREAMFERENCE_VLLM_HOST": f"http://localhost:{server.server_port}",
            "DREAMFERENCE_CONFIG_PATH": str(config),
            "DREAMFERENCE_RAGON_GMAIL": "false",
        }
        serve = ["web", "serve", "--port", str(port)]
        web = stack.enter_context(round_trip.foreground(binary, serve, home, node.env))
        round_trip.wait_for_web(web, node.codex_home / "web")
        node.web_port = port
        yield node


def test_a_telegram_chat_paired_with_a_local_code_gets_the_models_answer(claim, tmp_path):
    with node_without_accounts(claim, tmp_path) as node, TelegramApi() as telegram:
        node.start_telegram(telegram, claim())
        code = re.search(r"/pair (\S+)", node.ragon("chat", "telegram", "pair"))
        assert code, "`ragon chat telegram pair` gave no code"
        telegram.say(code[0])
        telegram.wait_for("Paired.")
        question = node.question()
        telegram.say(question)
        telegram.wait_for(node.reply_to(question))
        assert node.model_read(question)

        asked = len(node.server.requests)
        telegram.say(code[0], user=STRANGER)
        telegram.wait_for("That code is not valid.", user=STRANGER)
        refused = node.question()
        telegram.say(refused, user=STRANGER)
        telegram.wait_for("This is a private Ragon. Ask its owner to pair you.", user=STRANGER)
        question = node.question()
        telegram.say(question)
        telegram.wait_for(node.reply_to(question))
        assert not node.model_read(refused)
        assert not [body for _, body in telegram.sent if node.reply_to(refused) in str(body)]
        assert len(node.server.requests) > asked


class NoteToSelf:
    """The person's own Signal chat with the bridge, which is a linked device of the account."""

    def __init__(self, node, folder):
        self.node, self.folder = node, folder
        self.state = folder / "state"
        self.state.mkdir(parents=True)
        for name, text in (("inbox", ""), ("requests", ""), ("delivered", "0")):
            (folder / name).write_text(text)
        self.program = folder / "signal-cli"
        self.program.write_text(SIGNAL_CLI.format(python=sys.executable))
        self.program.chmod(0o755)
        self.bridge = MessengerNode(
            node.stack, str(Path(node.binary).with_name("ragon-signal")), node.home, node.server
        )
        self.bridge.env = node.env

    def set_up(self):
        """Leaves what 0.9.8's `ragon signal setup` left: the bridge's settings and its device."""
        linked = ["--linked", "--own-uuid", "me", "--own-device", "4"]
        names = ["--account", NUMBER, "--signal-cli", str(self.program), "--version", "0.14.9"]
        place = ["--state", str(self.state), "--port", str(self.node.web_port), "--node", "box"]
        self.bridge.ragon("init", *place, *names, *linked)
        token = secrets.token_hex(32)
        device = {"id": "0a1b2c3d", "name": "signal-bridge", "created": 1, "last_used": 1}
        device |= {"token_sha256": hashlib.sha256(token.encode()).hexdigest()}
        device |= {"kind": "bridge", "scope": "control"}
        devices = self.node.codex_home / "web" / "devices.json"
        devices.write_text(json.dumps([device]))
        cookie = self.state / "device-cookie"
        cookie.write_text(f"ragon_device={token}")
        cookie.chmod(0o600)

    def start(self):
        running = self.folder / "running"
        running.unlink(missing_ok=True)
        place = ["--state", str(self.state), "--runtime", str(self.folder)]
        started = self.bridge.start("serve", *place)
        until(running.exists, 20, "the bridge started no signal-cli")
        return started

    def say(self, text):
        now = time.time_ns() // 1_000_000
        message = {"destinationNumber": NUMBER, "destinationUuid": "me"}
        message |= {"message": text, "timestamp": now}
        envelope = {"sourceUuid": "me", "sourceDevice": 1, "timestamp": now}
        envelope["syncMessage"] = {"sentMessage": message}
        line = {"jsonrpc": "2.0", "method": "receive", "params": {"envelope": envelope}}
        with (self.folder / "inbox").open("a") as inbox:
            inbox.write(json.dumps(line) + "\n")

    def sent(self):
        """Every message of the bridge, oldest first."""
        calls = [json.loads(line) for line in (self.folder / "requests").read_text().splitlines()]
        return [call["params"].get("message", "") for call in calls if call["method"] == "send"]

    def wait_for(self, text, before=0):
        """Until the chat got `text` after its first `before` messages; a failure told ends it."""

        def came():
            said = self.sent()[before:]
            failed = [each for each in said if any(word in each.lower() for word in REFUSALS)]
            if failed and not any(text in each for each in said):
                pytest.fail(f"waited for {text!r}, the chat got: {failed!r}")
            return any(text in each for each in said)

        until(came, 45, f"no {text!r} in the chat")

    def ask(self, earlier=()):
        question = self.node.question()
        self.say(question)
        self.wait_for(self.node.reply_to(question))
        read = [r for r in self.node.server.requests if round_trip.model_saw_phone(r, question)]
        assert read, "the model did not read the question"
        lost = [each for each in earlier if not round_trip.model_saw_phone(read[-1], each)]
        assert not lost, "the chat went on in a new thread, without its earlier questions"
        return question


def test_a_signal_chat_with_its_old_device_gets_the_models_answer(claim, tmp_path):
    with node_without_accounts(claim, tmp_path) as node:
        signal = NoteToSelf(node, tmp_path / "signal")
        signal.set_up()
        bridge = signal.start()
        asked = [signal.ask()]
        asked.append(signal.ask(asked))
        bridge.close()
        signal.start()
        signal.ask(asked)

        # A revoked device gets no turn. `ragon web` cuts its open link within 30 s, and a bridge that
        # knows the air gap's level says that it has no answer.
        node.ragon("web", "revoke", "0a1b2c3d")
        log = node.home / "serve.log"
        refusal = "ragon web refused the bridge: HTTP error: 401"
        until(lambda: refusal in log.read_text(), 60, "the revoked device's link stayed open")
        refused, before = node.question(), len(signal.sent())
        signal.say(refused)
        until(lambda: len(signal.sent()) > before, 45, "the refused question was not told")
        assert node.reply_to(refused) not in "".join(signal.sent())
        assert not node.model_read(refused)
