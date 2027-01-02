"""Signal on a node with accounts, from `ragon signal setup` to the model's answer.

The built bridge, launcher, web server, accounts service and app-server; the Signal network, the
system's programs and the model are stand-ins (`messenger_signal`, `messenger_node`). Run with
RAGON_MESSENGER_BIN pointing to a built release executable that has its `ragon-signal` beside it.
Tracker #6859; of #6874 only the sidecar command itself, see there.
"""

import base64
import json
import sys
import urllib.request
from tempfile import TemporaryDirectory

import messenger_node
import pytest
import test_messenger_round_trip as round_trip
from messenger_node import PASSWORD, USER, MessengerNode, NodeEndpoint
from messenger_signal import CAPTCHA, CODE, SignalHost

pytestmark = [
    pytest.mark.installed_binary,
    pytest.mark.skipif(sys.platform != "linux", reason="the bridge is a systemd service on Linux"),
]

OWN = "+15550100001"
SECOND = "+15550100002"
MARK = "🐦 "  # how Ragon's words start in Note to Self


class AccountEndpoint(NodeEndpoint):
    """The node's gate, which also keeps whose session asked the model each question."""

    askers: dict  # question id -> account; the fixture below gives each test its own

    def answer(self, request):
        claims = self.headers["Authorization"].split(".")[1]
        name = json.loads(base64.urlsafe_b64decode(claims + "=="))["preferred_username"]
        self.askers[messenger_node.last_question(request)[1]] = name
        super().answer(request)


@pytest.fixture
def askers(monkeypatch):
    """Whose session asked: question id -> account."""
    monkeypatch.setattr(AccountEndpoint, "askers", {}, raising=False)
    monkeypatch.setattr(messenger_node, "NodeEndpoint", AccountEndpoint)
    return AccountEndpoint.askers


def ask(node, phone, askers):
    """One question from the phone: its only answer is what the model says to that question."""
    question = node.question()
    phone.say(question)
    expected = (MARK if phone.linked else "") + node.reply_to(question)
    answered(phone, expected)
    assert node.model_read(question)
    assert askers[messenger_node.QUESTION_ID.search(question)[0]] == USER


def answered(phone, expected):
    """Waits for the answer: the chat shows it after the earlier ones, with nothing in between."""
    phone.wait_for(expected)
    phone.answers.append(expected)
    assert phone.chat()[-len(phone.answers) :] == phone.answers


def nothing_left(host):
    """A refused setup started no unit and took back what it had made on the machine."""
    assert not any("enable" in call for call in host.calls), "a refused setup started a unit"
    assert ["sudo", "systemctl", "disable", "--now", "ragon-signal.service"] in host.calls
    assert ["sudo", "userdel", "ragon-signal"] in host.calls, "the system account is still there"
    assert not (host.root / "var/lib/ragon-signal").exists(), "the Signal keys are still there"
    left = [path for path in host.root.rglob("*") if not path.is_dir()]
    assert left == [], "a refused setup left files of the bridge"


def bindings(node):
    """The chats the signed-in user has bound: (kind, identity)."""
    bound = node.account("GET", "/ragon/v1/bindings")["bindings"]
    return [(each["chat_kind"], each["chat_identity"]) for each in bound]


def wait_for_link(host, name="ragon-signal"):
    """Until the bridge is at `ragon web`, by its binding: it has no other credential to use."""

    def linked():
        path = host.root / "run" / name / "status.json"
        status = json.loads(path.read_text()) if path.is_file() else {}
        return status.get("webConnected") and status["credential"] == "binding"

    messenger_node.until(linked, 30, "the bridge did not reach `ragon web` with its binding")
    assert not list((host.root / "var/lib" / name).glob("*cookie*"))


def test_setup_binds_a_linked_bridge_that_answers_in_note_to_self(claim, tmp_path, askers):
    with messenger_node.running(claim, tmp_path) as node, SignalHost(node) as host:
        phone = host.phone(OWN)
        for password in ("not-the-password", PASSWORD):
            assert bindings(node) == []
            with host.setup() as terminal:
                terminal.answer("Go ahead? [y/N]", "y")
                terminal.answer("disappear after one week? [Y/n]", "n")
                terminal.answer(f"Password for {USER} (to bind Signal {OWN} to it):", password)
                code, said = terminal.end()
            if password == PASSWORD:
                assert code == 0, said
                continue
            assert code == 1
            assert "The password is wrong." in said
            nothing_left(host)

        assert bindings(node) == [("signal", OWN)]
        wait_for_link(host)
        ask(node, phone, askers)
        ask(node, phone, askers)


def test_setup_registers_a_number_whose_owner_gets_the_models_answer(claim, tmp_path, askers):
    with messenger_node.running(claim, tmp_path) as node, SignalHost(node) as host:
        phone = host.phone(OWN, linked=False)
        with host.setup("--number", OWN) as terminal:
            terminal.answer("Go ahead? [y/N]", "y")
            terminal.answer("Paste the link:", CAPTCHA)
            terminal.answer(f"Signal sent a code to {OWN}. Type it:", CODE)
            terminal.answer(f"Password for {USER} (to bind Signal {OWN} to it):", PASSWORD)
            terminal.wait_for("in Signal within ten minutes:")
            phone.say(terminal.wait_for("The first account to send it").strip())
            phone.wait(lambda: phone.chat()[:1], "the bridge did not take its owner's code")
            assert phone.chat()[0].startswith("Paired.")
            code, said = terminal.end()
            assert code == 0, said
            assert "✅ Paired." in said

        assert bindings(node) == [("signal", OWN)]
        wait_for_link(host)
        stranger = node.question("Who are you?")
        phone.say(stranger, person="a-stranger")
        ask(node, phone, askers)
        ask(node, phone, askers)
        assert not node.model_read(stranger)


def second_user(node, claim, name):
    """`name` on the same node: an account, a home and a web server of their own."""
    node.server.store.create_user(name, PASSWORD)
    home = node.home.with_name(name)
    (home / ".ragon").mkdir(parents=True)
    for folder in (".config", ".local"):
        (home / folder).symlink_to(node.home / folder)
    # A short path: the web server's socket is in it.
    runtime = node.stack.enter_context(TemporaryDirectory(prefix="ragon-msg-"))
    other = MessengerNode(node.stack, node.binary, home, node.server)
    other.env = {
        **node.env,
        "HOME": str(home),
        "CODEX_HOME": str(other.codex_home),
        "XDG_RUNTIME_DIR": runtime,
    }
    other.ragon("login", "--username", name, "--password-stdin", stdin=PASSWORD + "\n")
    other.port = claim()
    accounts = str(node.server.accounts)
    serve = ["web", "serve", "--port", str(other.port), "--accounts-port", accounts]
    web = node.stack.enter_context(round_trip.foreground(node.binary, serve, home, other.env))
    round_trip.wait_for_web(web, other.codex_home / "web")
    return other


def bind(node, host, phone, state, port, *options):
    """What setup runs once a number is linked, with the built programs."""
    host.signal_cli(["--config", str(state / "signal-cli"), "-a", phone.number, "link"])
    pair = ["pair", "signal", "--identity", phone.number, "--out", str(state / "handed-over")]
    node.ragon(*pair, stdin=PASSWORD + "\n")
    program = host.program(state / "bin/signal-cli")
    settings = ["--account", phone.number, "--port", str(port), "--signal-cli", str(program)]
    settings += ["--linked", "--own-uuid", phone.person, "--own-device", "4", *options]
    handed = (state / "handed-over").read_text()
    for command in (["account-bind"], ["init", *settings]):
        words = ["-u", "bridge", str(host.bridge), *command, "--state", str(state)]
        output, code = host.run("sudo", words, handed)
        assert code == 0, output


def test_two_named_bridges_answer_each_from_the_account_of_its_own_user(claim, tmp_path, askers):
    with messenger_node.running(claim, tmp_path) as node, SignalHost(node) as host:
        second_account = "second-operator"
        other = second_user(node, claim, second_account)
        port = json.loads((node.codex_home / "web/server.json").read_text())["port"]
        people = []
        for user, name, number, web in (
            (node, "ragon-signal", OWN, port),
            (other, "ragon-signal-work", SECOND, other.port),
        ):
            state, runtime = host.root / "var/lib" / name, host.root / "run" / name
            state.mkdir(parents=True)
            runtime.mkdir(parents=True)
            phone = host.phone(number)
            instance = name.removeprefix("ragon-signal").strip("-") or "default"
            bind(user, host, phone, state, web, "--instance", instance)
            host.start(name, "serve", "--state", state, "--runtime", runtime)
            people.append((user, phone))
            wait_for_link(host, name)

        accounts = (USER, second_account)
        for _ in range(2):
            asked = [(phone, node.question()) for _, phone in people]
            for phone, question in asked:
                phone.say(question)
            for phone, question in asked:
                answered(phone, MARK + node.reply_to(question))
            for (user, _), (_, question), account in zip(people, asked, accounts, strict=True):
                number = messenger_node.QUESTION_ID.search(question)[0]
                assert askers[number] == account
                saved = [
                    each.home.name
                    for each, _ in people
                    for thread in (each.codex_home / "sessions").rglob("*.jsonl")
                    if number in thread.read_text()
                ]
                assert saved == [user.home.name], "the conversation is not only its own user's"
        assert bindings(node) == [("signal", OWN)]
        assert bindings(other) == [("signal", SECOND)]


def test_the_sidecar_command_on_linux_waits_for_its_settings_then_answers_and_starts_again(
    claim, tmp_path, askers
):
    """`ragon-signal sidecar` by itself on Linux, with settings that this test writes.

    Windows is where a node runs it, and nothing of that is shown here: not the supervisor, the native
    setup, the service's and the operator's profiles or the private folder. That is runs/6874.ps1.
    """

    def status():
        try:
            with urllib.request.urlopen(f"http://127.0.0.1:{port}/status", timeout=5) as answer:
                return json.loads(answer.read())["detail"]
        except OSError:
            return None

    with messenger_node.running(claim, tmp_path) as node, SignalHost(node) as host:
        phone, port = host.phone(OWN), claim()
        state = host.folder / "bridge-signal"
        state.mkdir(mode=0o700)
        web = json.loads((node.codex_home / "web/server.json").read_text())["port"]
        sidecar = ["sidecar", "--state", state, "--port", port]
        host.start("sidecar", *map(str, sidecar))
        messenger_node.until(status, 20, "the sidecar does not say how it is")
        assert status() == "awaiting setup"
        assert phone.daemons == 0
        bind(node, host, phone, state, web)
        up = "the sidecar did not start the bridge after its setup"
        messenger_node.until(lambda: status() == "running", 30, up)
        # It has no `status.json` to wait for: a question before the link is there is kept for it.
        first = node.question()
        phone.say(first)
        answered(phone, MARK + node.reply_to(first))
        ask(node, phone, askers)

        assert host.stop("sidecar"), "the sidecar did not stop when it was asked to"
        assert status() is None
        waiting = node.question("Are you back?")
        phone.say(waiting)
        host.start("sidecar", *map(str, sidecar))
        phone.wait_for(MARK + node.reply_to(waiting))
        phone.answers.clear()  # a word about the queue may stand before this one
        assert status() == "running"
        ask(node, phone, askers)
        assert phone.daemons == 2
