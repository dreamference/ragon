"""Signal for the messenger release tests: a scratch machine to set a bridge up on, and its phones.

The bridge, `ragon signal setup`, `ragon pair signal`, the web server and the accounts are the built
ones on `messenger_node`'s node. Only what a test cannot have is a stand-in here: the Signal network
behind signal-cli, and the system's programs (`sudo`, `systemctl`, `curl` ...), whose files and units
stay under one scratch folder. Setup itself finds that folder's `/var/lib` and `/run` where the real
ones are, through bwrap, so a bridge of this machine or another test's setup is never seen.

A message of the bridge counts only in the one chat it belongs to. One with another or a further
recipient, or an edit that names another chat, fails the wait that is on and the end of the block.

    with messenger_node.running(claim, tmp_path) as node, SignalHost(node) as host:
        phone = host.phone("+15550100001")
        with host.setup() as terminal:
            ...
        phone.say(question)
        phone.wait_for(answer)
"""

import json
import os
import re
import select
import shutil
import socketserver
import subprocess
import sys
import time
from contextlib import suppress
from itertools import count
from pathlib import Path
from threading import Condition, Thread

import pytest
from messenger_node import REFUSALS

CODE = "123456"  # what Signal texts to a new number
CAPTCHA = "signalcaptcha://signal-hcaptcha.test"
BRIDGE = "/usr/local/lib/ragon/ragon-signal"
# The folders of a machine that setup writes to.
OWNED = re.compile(r"/(var/lib|run|opt|etc/systemd|usr/local/lib)/")
ASKED_BY_SETUP = ["curl", "hostname", "id", "qrencode", "sha256sum", "sudo", "tar", "tesseract"]
OWN_DEVICE = 4
# What setup reads of a machine; all but the first two are there only once a bridge was installed.
SEEN_BY_SETUP = ["/var/lib", "/run", "/etc/systemd/system", "/opt/ragon", "/usr/local/lib/ragon"]
# How a message of the bridge can name where it goes.
DESTINATIONS = {
    "noteToSelf",
    "recipient",
    "recipients",
    "groupId",
    "groupIds",
    "username",
    "usernames",
}


def built_bridge(ragon):
    """The built `ragon-signal`, which is installed beside `ragon`."""
    bridge = Path(ragon).with_name("ragon-signal")
    assert bridge.is_file(), "the build has no ragon-signal beside ragon"
    return bridge


class Phone:
    """The Signal app of the person a bridge serves, seen from the bridge's account `number`.

    `linked`: the bridge is a device of the person's own account and the chat is Note to Self.
    """

    def __init__(self, host, number, *, linked=True):
        self.host, self.number, self.linked = host, number, linked
        self.person = f"person-of-{number[1:]}"
        self.registered = False
        self.waiting = []  # envelopes for the bridge while no signal-cli runs
        self.daemon = None  # the connection of the running signal-cli
        self.daemons = 0
        self.sent = {}  # id -> text, an edit replaces it
        self.strays = []  # messages and edits that went anywhere but to this chat alone
        self.answers = []  # what a test has seen answered so far
        self.requests = []  # every call of the bridge: (method, parameters)

    def say(self, text, *, person=None):
        """The person types `text`; another `person` can write to a dedicated number only."""
        now = time.time_ns() // 1_000_000
        envelope = {"sourceUuid": person or self.person, "sourceDevice": 1, "timestamp": now}
        message = {"message": text, "timestamp": now}
        if self.linked:
            message |= {"destinationNumber": self.number, "destinationUuid": self.person}
            envelope["syncMessage"] = {"sentMessage": message}
        else:
            envelope["dataMessage"] = message
        with self.host.changed:
            self.waiting.append({"method": "receive", "params": {"envelope": envelope}})
            self.deliver()

    def deliver(self):
        """Hands over what waits, as Signal does when the device is there."""
        while self.daemon and self.waiting:
            self.daemon.line({"jsonrpc": "2.0", **self.waiting.pop(0)})

    def chat(self):
        """What the person's chat shows now, oldest first."""
        return list(self.sent.values())

    def wait_for(self, text, *, seconds=30):
        """Until the chat shows a message that is `text`; a bridge's word of a failure ends it."""
        self.wait(lambda: text in self.chat(), f"no {text!r}", seconds)

    def wait(self, condition, missing, seconds=30):
        deadline = time.monotonic() + seconds
        with self.host.changed:
            while not condition():
                assert not self.strays, f"not to this chat alone: {self.strays!r}"
                said = " ".join(self.chat()).lower()
                left = deadline - time.monotonic()
                if left <= 0 or any(refusal in said for refusal in REFUSALS):
                    pytest.fail(f"{missing}; the chat shows {self.chat()!r}\n{self.host.logs()}")
                self.host.changed.wait(left)

    def call(self, request):
        """Answers one request of the bridge to signal-cli."""
        method, parameters = request["method"], request.get("params") or {}
        self.requests.append((method, parameters))
        if method == "listIdentities":
            known = {"uuid": self.person, "fingerprint": "fp", "trustLevel": "TRUSTED_VERIFIED"}
            return [known]
        if method != "send":
            return {}
        here = {"noteToSelf": True} if self.linked else {"recipient": [self.person]}
        number = next(self.host.numbers)
        edited = parameters.get("editTimestamp", number)
        known = edited == number or edited in self.sent
        if known and {to: parameters[to] for to in DESTINATIONS & set(parameters)} == here:
            self.sent[edited] = parameters["message"]
        else:
            self.strays.append(parameters)
        return {"timestamp": number}


class SignalHost(socketserver.ThreadingTCPServer):
    """A scratch machine for one node: its programs, its system files and its running bridges."""

    daemon_threads = True

    def __init__(self, node):
        super().__init__(("127.0.0.1", 0), Program)
        self.node, self.bridge = node, built_bridge(node.binary)
        self.folder = node.home.parent / "machine"
        self.root = self.folder / "root"
        self.changed = Condition()
        self.numbers = count(1000)
        self.phones, self.units, self.calls = {}, {}, []

    def __enter__(self):
        programs, kit = self.folder / "programs", self.folder / "kit"
        for folder in (programs, kit, *(self.root / seen[1:] for seen in SEEN_BY_SETUP[:3])):
            folder.mkdir(parents=True)
        (self.folder / "signal-port").write_text(str(self.server_address[1]))
        # Nothing but these is on PATH, so no program of the real machine can start.
        for name in ASKED_BY_SETUP:
            self.program(programs / name)
        (programs / "sh").symlink_to("/bin/sh")
        (programs / "ragon").symlink_to(self.node.binary)
        # `ragon signal setup` has the bridge beside it check signal-cli's signature first. No test
        # can sign the stand-in, so that one answer is one too; `install` then takes the built bridge.
        self.program(kit / "ragon-signal")
        try:
            os.link(self.node.binary, kit / "ragon")
        except OSError:
            shutil.copy2(self.node.binary, kit / "ragon")
        # Where `ragon pair signal` reads the node's own key.
        key = self.node.home / ".config/dreamference/service-key"
        key.write_text(self.node.service_key)
        key.chmod(0o600)
        Thread(target=self.serve_forever, daemon=True).start()
        return self

    def __exit__(self, kind, *_):
        for unit in list(self.units):
            self.stop(unit)
        self.shutdown()
        self.server_close()
        print(self.logs())
        if kind is None:
            strays = [stray for phone in self.phones.values() for stray in phone.strays]
            assert not strays, f"not to the chat of the question alone: {strays!r}"

    @staticmethod
    def program(path):
        """Puts a stand-in program at `path`."""
        path.parent.mkdir(parents=True, exist_ok=True)
        text = Path(__file__).with_name("signal_program.py").read_text()
        path.write_text(f"#!{sys.executable}\n{text}")
        path.chmod(0o755)
        return path

    def rooted(self, word):
        """The scratch place of a path of the machine; any other word as it is."""
        return str(self.root / word[1:]) if OWNED.match(word) else word

    def phone(self, number, *, linked=True):
        self.phones[number] = Phone(self, number, linked=linked)
        return self.phones[number]

    def logs(self):
        """The last lines of every bridge."""
        logs = sorted(self.folder.glob("*.log"))
        return "\n".join(f"{log.name}:\n{log.read_text()[-1500:]}" for log in logs)

    def setup(self, *arguments):
        """`ragon signal setup` on a terminal of the node's user."""
        env = {**self.node.env, "PATH": str(self.folder / "programs")}
        return Terminal(self.apart([self.folder / "kit/ragon", "signal", "setup", *arguments]), env)

    def apart(self, command):
        """`command`, which then finds this scratch machine's folders and accounts, not the real ones."""
        accounts = self.folder / "passwd"
        lines = Path("/etc/passwd").read_text().splitlines(keepends=True)
        accounts.write_text("".join(each for each in lines if not each.startswith("ragon-signal")))
        words = ["/usr/bin/bwrap", "--die-with-parent", "--dev-bind", "/", "/"]
        words += ["--ro-bind", str(accounts), "/etc/passwd"]
        for seen in SEEN_BY_SETUP:
            if Path(seen).is_dir():
                scratch = self.root / seen[1:]
                scratch.mkdir(parents=True, exist_ok=True)
                words += ["--bind", str(scratch), seen]
        # Most systems keep the addresses of their name servers in /run; without them not even
        # localhost is found.
        names = Path("/etc/resolv.conf").resolve()
        if names.is_file() and names.is_relative_to("/run"):
            words += ["--ro-bind", str(names.parent), str(names.parent)]
        return [*words, "--", *map(str, command)]

    def account(self, config):
        """The phone whose account the signal-cli folder `config` holds."""
        held = Path(self.rooted(config)) / "account"
        return self.phones[held.read_text()] if held.is_file() else None

    def signal_cli(self, arguments):
        """One command of signal-cli: its output and its exit code."""
        words = iter(arguments)
        options = {}
        for word in words:
            if word not in ("--config", "-a", "-o"):
                verb = [word, *words]
                break
            options[word] = next(words)
        folder, held = Path(self.rooted(options["--config"])), self.account(options["--config"])
        number = options.get("-a")
        if verb[0] in ("link", "register"):
            if verb[0] == "register" and "--captcha" not in verb:
                return "Captcha required for verification, use --captcha CAPTCHA\n", 1
            [number] = [n for n, phone in self.phones.items() if number in (n, None)]
            folder.mkdir(parents=True)
            (folder / "account").write_text(number)
            self.phones[number].registered = verb[0] == "link"
            return f"sgnl://linkdevice?uuid=test\nAssociated with: {number}\n", 0
        if held is None or number not in (held.number, None):
            return "User is not registered.\n", 1
        if verb[0] == "verify":
            held.registered = verb[1:] == [CODE]
        elif verb[0] == "listAccounts":
            return json.dumps([{"number": held.number, "aci": held.person}]) + "\n", 0
        elif verb[0] == "listDevices":
            return f"- Device 1:\n- Device {OWN_DEVICE} (this device):\n", 0
        return "", 0 if held.registered else 1

    def run(self, name, arguments, given):
        """What the program `name` does here: its output and its exit code."""
        self.calls.append([name, *arguments])
        if name != "sudo":
            answers = {"hostname": "box\n", "id": "box-user\n"}
            return answers.get(name, ""), 0
        if arguments[0] == "-u":
            command = arguments[2:]
            if command[0] == "env":
                command = [word for word in command[1:] if not re.match(r"[A-Z_]+=", word)]
            if Path(command[0]).name == "signal-cli":
                return self.signal_cli(command[1:])
            command = [self.rooted(word) for word in command]
            if "--signal-cli" in command:  # what `tar` unpacks on a real machine
                self.program(Path(command[command.index("--signal-cli") + 1]))
            if command[0] == "sh":  # `cat > FILE`
                command[2] = re.sub(r"/\S+", lambda path: self.rooted(path[0]), command[2])
            done = subprocess.run(command, input=given, capture_output=True, text=True, timeout=30)
            return done.stdout + done.stderr, done.returncode
        return self.as_root(arguments, given)

    def as_root(self, arguments, given):
        verb, place = arguments[0], Path(self.rooted(arguments[-1]))
        if verb == "systemctl" and arguments[1] in ("enable", "disable"):
            (self.enable if arguments[1] == "enable" else self.stop)(arguments[-1])
        elif verb == "tee":
            place.parent.mkdir(parents=True, exist_ok=True)
            place.write_text(given)
        elif arguments[:2] == ["install", "-d"]:
            place.mkdir(parents=True, exist_ok=True)
        elif verb == "install" and arguments[-1] == BRIDGE:
            place.parent.mkdir(parents=True, exist_ok=True)
            shutil.copy2(self.bridge, place)
        elif verb == "rm":
            # The real program, so that an option it does not know leaves everything where it is.
            words = [self.rooted(word) for word in arguments]
            paths = [word for word in words[1:] if not word.startswith("-")]
            assert all(Path(path).is_relative_to(self.root) for path in paths), paths
            done = subprocess.run(words, capture_output=True, text=True, timeout=30)
            return done.stdout + done.stderr, done.returncode
        return "", 0

    def enable(self, unit):
        """Starts the bridge from its unit file, with the unit's environment only."""
        text = (self.root / "etc/systemd/system" / unit).read_text()
        [start] = re.findall(r"^ExecStart=(.*)$", text, re.MULTILINE)
        [runtime] = re.findall(r"^RuntimeDirectory=(.*)$", text, re.MULTILINE)
        (self.root / "run" / runtime).mkdir(parents=True, exist_ok=True)
        self.start(unit, *[self.rooted(word) for word in start.split()][1:])

    def start(self, unit, *arguments):
        """Starts the built bridge with `arguments`, as a service that has no home."""
        env = {"PATH": os.defpath, "HOME": str(self.folder / "nonexistent")}
        with (self.folder / f"{unit}.log").open("a") as log:
            self.units[unit] = subprocess.Popen(
                [self.bridge, *arguments],
                env=env,
                stdin=subprocess.DEVNULL,
                stdout=log,
                stderr=log,
                start_new_session=True,
            )

    def stop(self, unit):
        """Stops it as systemd does, and says whether it went by itself."""
        if (process := self.units.pop(unit, None)) is None:
            return False
        process.terminate()
        try:
            process.wait(timeout=20)
        except subprocess.TimeoutExpired:
            process.kill()
            process.wait(timeout=5)
            return False
        return True


class Program(socketserver.StreamRequestHandler):
    """One started stand-in program."""

    def line(self, value):
        with suppress(OSError):
            self.wfile.write(json.dumps(value).encode() + b"\n")

    def handle(self):
        call = json.loads(self.rfile.readline())
        host, arguments = self.server, call["arguments"]
        if call["name"] != "signal-cli":
            output, code = host.run(call["name"], arguments, call["given"])
            return self.line({"output": output, "code": code})
        phone = host.account(arguments[arguments.index("--config") + 1])
        number = arguments[arguments.index("-a") + 1]
        if phone is None or not phone.registered or number != phone.number:
            return self.line({"output": "User is not registered.\n", "code": 1})
        with host.changed:
            self.line({"daemon": number})
            phone.daemon = self
            phone.daemons += 1
            phone.deliver()
            host.changed.notify_all()
        for line in self.rfile:
            request = json.loads(line)
            with host.changed:
                result = phone.call(request)
                self.line({"jsonrpc": "2.0", "id": request["id"], "result": result})
                host.changed.notify_all()
        with host.changed:
            if phone.daemon is self:
                phone.daemon = None
        return None


class Terminal:
    """A command on a terminal, answered as its user does: `answer` waits for the question."""

    def __init__(self, command, env):
        import pty

        self.screen, inside = pty.openpty()
        self.text = ""
        self.process = subprocess.Popen(
            command, env=env, stdin=inside, stdout=inside, stderr=inside, start_new_session=True
        )
        os.close(inside)

    def __enter__(self):
        return self

    def __exit__(self, kind, *_):
        if left := self.process.poll() is None:
            self.process.kill()
        self.process.wait(timeout=5)
        os.close(self.screen)
        assert kind or not left, "the command was left before it had ended"

    def read(self, seconds):
        """Reads what comes next; False once the command has ended."""
        if not select.select([self.screen], [], [], seconds)[0]:
            return True
        try:
            piece = os.read(self.screen, 65536)
        except OSError:  # how Linux says that no one has the terminal open any more
            piece = b""
        self.text += piece.decode(errors="replace").replace("\r\n", "\n")
        return bool(piece)

    def wait_for(self, question, seconds=60):
        """Reads up to `question` and returns the text before it."""
        deadline = time.monotonic() + seconds
        while question not in self.text:
            if time.monotonic() > deadline or not self.read(0.5):
                pytest.fail(f"no {question!r} on the terminal:\n{self.text[-3000:]}")
        before, _, self.text = self.text.partition(question)
        return before

    def answer(self, question, line):
        self.wait_for(question)
        os.write(self.screen, line.encode() + b"\n")

    def end(self, seconds=60):
        """The exit code and the text that was not read yet."""
        deadline = time.monotonic() + seconds
        while self.read(0.5):
            assert time.monotonic() < deadline, f"it does not end:\n{self.text[-3000:]}"
        return self.process.wait(timeout=5), self.text
