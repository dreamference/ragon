"""Phone messengers on a secondary node: refused there, answered on the primary (tracker #6871).

Two homes on this machine: the node of `messenger_node` is the primary, `Secondary` is a node paired
with it that still has a messenger set up from before. Run with RAGON_MESSENGER_BIN pointing to a
built release executable, `ragon-signal` beside it.
"""

import json
import subprocess
import time
import urllib.request

import messenger_node
import pytest
import test_messenger_round_trip as round_trip
from messenger_node import TelegramApi, until
from messenger_signal_phone import (
    SignalPhone,
    start_signal,
)

pytestmark = pytest.mark.installed_binary

# Every bridge command beside Telegram's and Signal's own.
OTHERS = ("discord setup", "wechat setup", "wecom setup", "kakao setup", "kakao relay on")
OTHERS += ("matrix group allow !r:x", "discord group allow 1/2", "wecom group allow g")
PRIMARY = "7c1e0c7a-58a4-4b0c-9a7e-0d7a54f6b001"
REFUSAL = "Phone bridges run only on the primary node, node-7c1e0c7a; run `ragon {}` there.\n"


def pair_with_primary(home):
    """Writes the role a node has in `home` once it is paired with its primary."""
    role = home / ".config" / "dreamference" / "node-advertise.json"
    role.parent.mkdir(parents=True, exist_ok=True)
    role.write_text(json.dumps({"primary": PRIMARY}))


class Secondary:
    """A home whose node is paired with another as its primary."""

    def __init__(self, node, home):
        self.node, self.home = node, home
        self.chat = home / ".ragon" / "chat"
        (self.chat / "secrets").mkdir(parents=True)
        pair_with_primary(home)
        self.env = {**node.env, "HOME": str(home), "CODEX_HOME": str(home / ".ragon")}
        self.env["DREAMFERENCE_CONFIG_PATH"] = str(
            home / ".config" / "dreamference" / "config.toml"
        )

    def run(self, command):
        return subprocess.run(
            [self.node.binary, *command.split()],
            env=self.env,
            stdin=subprocess.DEVNULL,
            capture_output=True,
            text=True,
            timeout=60,
        )

    def serve(self, binary, args):
        """Starts a bridge here as its service does, until the node ends."""
        service = round_trip.foreground(binary, args, self.home, self.env)
        return self.node.stack.enter_context(service)

    def files(self):
        """What is in the home: each path, with its bytes if it is a file."""
        found = sorted(self.home.rglob("*"))
        return {path: path.read_bytes() if path.is_file() else None for path in found}

    def refuses(self, command):
        """`ragon <command>` says where bridges run, exits 2 and changes no file."""
        before = self.files()
        done = self.run(command)
        assert (done.returncode, done.stderr) == (2, REFUSAL.format(command))
        assert self.files() == before


def status_of(port):
    """What the Telegram bridge on `port` says of itself; nothing before it listens."""
    try:
        with urllib.request.urlopen(f"http://127.0.0.1:{port}/status", timeout=5) as answer:
            return json.loads(answer.read())["detail"]
    except OSError:
        return ""


def test_paired_secondary_leaves_polling_on_primary(claim, tmp_path):
    with messenger_node.running(claim, tmp_path) as node, TelegramApi() as telegram:
        secondary = Secondary(node, tmp_path / "secondary")
        (secondary.chat / "secrets" / "telegram-bot-token").write_text(telegram.TOKEN + "\n")
        (secondary.chat / "telegram.json").write_text(json.dumps({"consented": 1, "users": [7]}))
        for command in ("chat telegram setup", "chat start", "chat serve"):
            secondary.refuses(command)
        told = secondary.run("chat status")
        line = "Phone bridges run on the primary node-7c1e0c7a.\n"
        assert (told.returncode, told.stdout) == (0, line)

        port = claim()
        serve = ["chat", "telegram", "serve", "--port", str(port), "--api-root", telegram.root]
        secondary.serve(node.binary, [*serve, "--state-dir", str(secondary.home / "state")])
        until(lambda: status_of(port), 30, "the secondary's bridge did not start")
        until(lambda: "secondary" in status_of(port), 5, "it does not say that it is off")
        assert not telegram.asked and not telegram.sent, "the secondary called Telegram"

        bridge = node.start_telegram(telegram, claim())
        node.pair("telegram", telegram)
        question = node.question()
        telegram.say(question)
        telegram.wait_for(node.reply_to(question))
        assert node.model_read(question)

        # With the primary's bridge away nobody takes its updates.
        bridge.close()
        telegram.forget_polls()
        telegram.say("Who is there?")
        asked = telegram.asked
        time.sleep(3)
        assert telegram.asked == asked, "the secondary took the primary's updates"
        assert status_of(port) == "off (secondary node)"


def test_signal_is_refused_on_a_secondary_and_answered_on_the_primary(claim, tmp_path):
    with (
        messenger_node.running(claim, tmp_path) as node,
        SignalPhone(tmp_path / "signal") as phone,
    ):
        secondary = Secondary(node, tmp_path / "secondary")
        for command in ("signal setup", "signal start"):
            secondary.refuses(command)
        start_signal(node, phone)
        question = node.question()
        phone.say(question)
        phone.wait_for(node.reply_to(question))
        assert node.model_read(question)


def test_every_other_messenger_is_refused_on_a_secondary(claim, tmp_path):
    with messenger_node.running(claim, tmp_path) as node:
        secondary = Secondary(node, tmp_path / "secondary")
        for command in OTHERS:
            secondary.refuses(f"chat {command}")


@pytest.mark.xfail(strict=True, reason="bug #6932: ragon-signal does not read the node's role")
def test_a_signal_service_left_on_a_secondary_does_not_connect(claim, tmp_path):
    with (
        messenger_node.running(claim, tmp_path) as node,
        SignalPhone(tmp_path / "signal") as phone,
    ):
        # The role is in the node's own home, for the service and for the `ragon web` it may ask.
        pair_with_primary(node.home)
        service = start_signal(node, phone)
        # BRIDGES_ON_PRIMARY 2.2: it stays up, says so in its status file and opens no connection.
        told = phone.folder / "run" / "status.json"
        until(
            lambda: phone.started or (told.is_file() and "primary" in told.read_text()),
            30,
            "the service neither connected nor said why not",
        )
        assert not phone.started, "the secondary connected to Signal"
        assert service.poll() is None
