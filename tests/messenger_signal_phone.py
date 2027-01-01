"""Signal on the shared messenger node (`messenger_node`): the built `ragon-signal` daemon.

Only signal-cli is a stand-in, as it needs a phone number: `SignalPhone` is the owner's phone behind
it, with `say` and `wait_for` like `TelegramApi`'s. The bridge is bound to the node's user with the
key the real accounts service gives a chat binding.

    with messenger_node.running(claim, tmp_path) as node, SignalPhone(tmp_path / "signal") as phone:
        start_signal(node, phone)
        phone.say(question)
"""

import json
import shlex
import socketserver
import sys
import time
from pathlib import Path
from queue import Empty, Queue
from threading import Event, Lock, Thread

import pytest
import test_messenger_round_trip as round_trip
from messenger_node import REFUSALS, USER, built_ragon

from dreamference.accounts.accounts_bindings import AccountsBindings

ACCOUNT = "+15550000"
OWNER = "owner"
# signal-cli as the daemon starts it: its lines go to and from the test's own `SignalPhone`.
CLI = """
import socket, sys, threading
phone = socket.create_connection(("127.0.0.1", int(sys.argv[1])))
def hear():
    for line in phone.makefile("rb"):
        sys.stdout.buffer.write(line)
        sys.stdout.buffer.flush()
threading.Thread(target=hear, daemon=True).start()
for line in sys.stdin.buffer:
    phone.sendall(line)
"""


class SignalPhone(socketserver.ThreadingTCPServer):
    """The owner's phone, reached through the stand-in signal-cli; `folder` is the bridge's state."""

    daemon_threads = True

    def __init__(self, folder):
        super().__init__(("127.0.0.1", 0), SignalCalls)
        self.folder = folder
        self.connected = Event()
        self.started = 0  # how many signal-cli a bridge has started
        self.sent = []  # the parameters of every message to the phone
        self.messages = Queue()
        self.lock = Lock()
        self.stamp = int(time.time() * 1000)

    def __enter__(self):
        Thread(target=self.serve_forever, daemon=True).start()
        return self

    def __exit__(self, *_):
        self.shutdown()
        self.server_close()

    def command(self):
        """An executable signal-cli of this phone."""
        program = self.folder / "signal-cli-stand-in"
        script = program.with_suffix(".py")
        script.write_text(CLI)
        words = shlex.join([sys.executable, "-I", str(script), str(self.server_address[1])])
        program.write_text(f"#!/bin/sh\nexec {words}\n")
        program.chmod(0o700)
        return program

    def tell(self, message):
        """One JSON-RPC line to the bridge."""
        with self.lock:
            self.line.write(json.dumps({"jsonrpc": "2.0", **message}).encode() + b"\n")
            self.line.flush()

    def say(self, text, *files):
        """The owner sends `text` with `files`: (name, content type, bytes), downloaded already."""
        assert self.connected.wait(30), "the bridge started no signal-cli"
        self.stamp = max(self.stamp + 1, int(time.time() * 1000))
        attachments = []
        for number, (name, kind, data) in enumerate(files):
            identity = f"{self.stamp}-{number}"
            stored = self.folder / "signal-cli" / "attachments" / identity
            stored.parent.mkdir(parents=True, exist_ok=True)
            stored.write_bytes(data)
            attachments.append(
                {"id": identity, "contentType": kind, "filename": name, "size": len(data)}
            )
        envelope = {"sourceUuid": OWNER, "sourceDevice": 1, "timestamp": self.stamp}
        envelope["dataMessage"] = {"message": text, "attachments": attachments}
        self.tell({"method": "receive", "params": {"envelope": envelope}})

    def wait_for(self, text, *, seconds=30):
        """The next message to the phone that holds `text`; one about a failure ends the wait."""
        deadline = time.monotonic() + seconds
        seen = []
        while True:
            try:
                message = self.messages.get(timeout=max(0, deadline - time.monotonic()))
            except Empty:
                pytest.fail(f"no {text!r} on the phone in {seconds} s, it got: {seen!r}")
            seen.append(message)
            said = message.get("message") or ""
            if text in said:
                return message
            if any(refusal in said.lower() for refusal in REFUSALS):
                pytest.fail(f"waited for {text!r}, the phone got: {seen!r}")


class SignalCalls(socketserver.StreamRequestHandler):
    """The daemon's calls to one signal-cli."""

    def handle(self):
        phone = self.server
        phone.line = self.wfile
        phone.started += 1
        phone.connected.set()
        for line in self.rfile:
            call = json.loads(line)
            result = {"timestamp": int(time.time() * 1000)}
            if call["method"] == "listIdentities":
                trust = {"fingerprint": "fp-owner", "trustLevel": "TRUSTED_VERIFIED"}
                result = [{"uuid": OWNER, **trust}]
            elif call["method"] == "send":
                message = call["params"]
                # A file is the bridge's own copy, which goes once the call is answered.
                message["files"] = [Path(f).read_bytes() for f in message.get("attachments", [])]
                phone.sent.append(message)
                phone.messages.put(message)
            phone.tell({"id": call["id"], "result": result})


def signal_binary():
    """The daemon's own executable, which an installation keeps beside `ragon`."""
    binary = Path(built_ragon()).with_name("ragon-signal")
    assert binary.is_file(), "no ragon-signal beside the built ragon"
    return str(binary)


def set_up_signal(node, phone):
    """Writes what `ragon signal setup` leaves: the settings, the owner and the account's binding."""
    phone.folder.mkdir(exist_ok=True)
    web = json.loads((node.codex_home / "web" / "server.json").read_text())
    settings = {"mode": {"kind": "dedicated"}, "account": ACCOUNT, "ownUuid": "bridge"}
    settings |= {"owner": {"aci": OWNER, "fingerprint": "fp-owner"}, "port": web["port"]}
    settings |= {"node": "box", "signalCli": str(phone.command()), "signalCliVersion": "0.14.9"}
    (phone.folder / "bridge.json").write_text(json.dumps(settings))
    store = node.server.store
    bound = AccountsBindings(store).bind(store.user_by_name(USER), "signal", ACCOUNT)
    binding = {"username": USER, "key": bound["key"], "identity": ACCOUNT}
    (phone.folder / "binding.json").write_text(json.dumps(binding))


def signal_service(phone):
    """The command line of the bridge's system unit."""
    runtime = phone.folder / "run"
    runtime.mkdir(exist_ok=True)
    return ["serve", "--state", str(phone.folder), "--runtime", str(runtime)]


def start_signal(node, phone):
    """Sets Signal up on `node` and starts the daemon as its unit does."""
    set_up_signal(node, phone)
    service = round_trip.foreground(signal_binary(), signal_service(phone), node.home, node.env)
    return node.stack.enter_context(service)
