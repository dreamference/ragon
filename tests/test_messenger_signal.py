"""The checks of the Signal release tests' stand-ins (`messenger_signal`), without a built Ragon.

Each case plays a bridge that does one thing wrong, which the release tests must not pass. Tracker #6859.
"""

import json
import os
import socket
import subprocess
import sys
from pathlib import Path
from types import SimpleNamespace

import pytest
from messenger_signal import SignalHost, Terminal

pytestmark = pytest.mark.skipif(
    sys.platform != "linux", reason="the scratch machine is a Linux one"
)

OWN = "+15550100001"
ANSWER = "The model read question 0123456789ab"
REFUSED = (AssertionError, pytest.fail.Exception)


@pytest.fixture
def node(tmp_path):
    """What a scratch machine needs of a node: a home and the two programs' files."""
    home, programs = tmp_path / "home", tmp_path / "bin"
    (home / ".config/dreamference").mkdir(parents=True)
    programs.mkdir()
    for name in ("ragon", "ragon-signal"):
        (programs / name).write_text("")
    return SimpleNamespace(
        binary=str(programs / "ragon"), home=home, env={}, service_key="key-of-the-test"
    )


class Bridge:
    """A bridge's calls to signal-cli for `phone`."""

    def __init__(self, host, phone):
        folder = Path(host.rooted("/var/lib/ragon-signal/signal-cli"))
        folder.mkdir(parents=True)
        (folder / "account").write_text(phone.number)
        phone.registered = True
        self.link = socket.create_connection(host.server_address)
        self.lines = self.link.makefile("rb")
        arguments = ["--config", "/var/lib/ragon-signal/signal-cli", "-a", phone.number, "jsonRpc"]
        self.write({"name": "signal-cli", "arguments": arguments, "given": ""})
        assert json.loads(self.lines.readline()) == {"daemon": phone.number}

    def write(self, value):
        self.link.sendall(json.dumps(value).encode() + b"\n")

    def send(self, **parameters):
        self.write({"id": 1, "method": "send", "params": parameters})
        return json.loads(self.lines.readline())["result"]["timestamp"]


def place(phone):
    return {"noteToSelf": True} if phone.linked else {"recipient": [phone.person]}


@pytest.mark.parametrize("linked", [True, False])
def test_a_message_and_its_edit_in_the_chat_are_taken(node, linked):
    with SignalHost(node) as host:
        phone = host.phone(OWN, linked=linked)
        bridge = Bridge(host, phone)
        first = bridge.send(message="Working on it", **place(phone))
        bridge.send(message=ANSWER, editTimestamp=first, **place(phone))
        phone.wait_for(ANSWER, seconds=2)
        assert phone.chat() == [ANSWER]


@pytest.mark.parametrize("edit", [False, True], ids=["message", "edit"])
@pytest.mark.parametrize(
    ("linked", "wrong"),
    [
        (False, {"recipient": ["a-stranger"]}),
        (False, {"recipient": ["person-of-15550100001", "a-stranger"]}),
        (False, {"recipient": ["person-of-15550100001"], "noteToSelf": True}),
        (False, {"recipient": ["person-of-15550100001"], "groupId": "a-group"}),
        (False, {}),
        (True, {"recipient": ["a-stranger"]}),
        (True, {"noteToSelf": True, "recipient": ["a-stranger"]}),
        (True, {}),
    ],
)
def test_an_answer_that_goes_anywhere_else_is_not_taken(node, linked, wrong, edit):
    with pytest.raises(REFUSED), SignalHost(node) as host:
        phone = host.phone(OWN, linked=linked)
        bridge = Bridge(host, phone)
        if edit:
            wrong = {**wrong, "editTimestamp": bridge.send(message="Working", **place(phone))}
        bridge.send(message=ANSWER, **wrong)
        phone.wait_for(ANSWER, seconds=1)


def test_a_message_elsewhere_after_the_answer_fails_the_end_of_the_block(node):
    with pytest.raises(REFUSED), SignalHost(node) as host:
        phone = host.phone(OWN, linked=False)
        bridge = Bridge(host, phone)
        bridge.send(message=ANSWER, **place(phone))
        phone.wait_for(ANSWER, seconds=2)
        bridge.send(message=ANSWER, recipient=["a-stranger"])


def test_an_edit_of_no_message_is_not_taken(node):
    with pytest.raises(REFUSED), SignalHost(node) as host:
        phone = host.phone(OWN)
        Bridge(host, phone).send(message=ANSWER, editTimestamp=7, **place(phone))
        phone.wait_for(ANSWER, seconds=1)


def test_a_command_that_still_runs_fails_the_end_of_its_block():
    with pytest.raises(AssertionError), Terminal(["/bin/sleep", "60"], {}):
        pass
    with Terminal(["/bin/sh", "-c", "exit 3"], {}) as terminal:
        assert terminal.end()[0] == 3


def test_setup_sees_the_scratch_machine_and_not_the_real_one(node):
    bwrap = ["/usr/bin/bwrap", "--dev-bind", "/", "/", "true"]
    if not os.access(bwrap[0], os.X_OK) or subprocess.run(bwrap, capture_output=True).returncode:
        if os.environ.get("RAGON_RELEASE_GATE") == "1":
            pytest.fail("bwrap may not make a user namespace here")
        pytest.skip("bwrap may not make a user namespace here")
    with SignalHost(node) as host:
        for folder in ("var/lib/ragon-signal-work", "run/ragon-signal-work"):
            (host.root / folder).mkdir(parents=True)
        script = (
            "echo /var/lib/ragon-signal* /run/ragon-signal*; cat /etc/resolv.conf;"
            " touch /run/from-setup; exit 3"
        )
        command = host.apart(["/bin/sh", "-c", script])
        done = subprocess.run(command, capture_output=True, text=True, timeout=30)
        seen, _, names = done.stdout.partition("\n")
        assert seen == "/var/lib/ragon-signal-work /run/ragon-signal-work", done.stderr
        assert names == Path("/etc/resolv.conf").read_text(), "the name servers are not found"
        assert done.returncode == 3
        assert (host.root / "run/from-setup").is_file()
        assert not Path("/run/from-setup").exists()
