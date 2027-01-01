"""A node without accounts, and one whose accounts service is away: terminal, browser and phone (#6892).

No accounts, no account yet and an accounts service that does not answer are three states. The nodes are
tests/live_node.py's with the built `ragon`, `ragon web` and Telegram bridge; the model and Telegram's
servers are the stand-ins. Gated like tests/test_accounts_signin_browser.py.
"""

import json
import re
import threading
import time
from contextlib import ExitStack
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

import pytest
from ragon_stand_in import StandInModel

from tests.live_node import PASSWORD, AskPage, LiveNode, NodeWithoutAccounts, short_folder
from tests.test_accounts_page_browser import pytestmark  # noqa: F401 - the gate

NO_ACCOUNTS = "This node has no accounts."
ANSWER = "done"  # all that StandInModel says
PERSON = 7
TOKEN = "123456:" + "A" * 35


@pytest.fixture
def stack():
    with ExitStack() as made:
        yield made


@pytest.fixture
def node(stack, claim):
    """Makes the one node of a test, of the kind it asks for."""
    model = stack.enter_context(StandInModel())
    return lambda kind, *users: kind(stack, short_folder(stack) / "node", claim, model, users)


def read_by(model, question):
    """Whether the model read `question`."""
    return any(question in json.dumps(each["input"]) for each in model.requests)


def test_a_node_without_accounts_serves_the_terminal_and_signs_nobody_in(node, stack, claim):
    node = node(NodeWithoutAccounts)
    assert not node.accounts_listens()
    computer = node.computer()
    state = computer.status()
    assert state["reachable"] and not state["accounts"] and not state["setup"]
    computer.confirm()
    refused = computer.run("login", "--username", "ann", "--password-stdin", stdin=PASSWORD + "\n")
    assert refused.returncode == 1 and NO_ACCOUNTS in refused.stdout
    asked = computer.ask("asked without an account")
    assert asked.returncode == 0 and asked.stdout.strip() == ANSWER, asked.stderr
    assert read_by(node.model, "asked without an account")
    # The web page needs an account, so it opens for nobody here and says why.
    shown = AskPage(stack).do("open", url=node.serve_web(stack, claim()))
    assert shown["status"] == 401 and not shown["composer"] and not shown["form"]
    assert "This node has no Ragon account yet." in shown["text"]


def test_a_node_with_no_account_yet_is_not_one_without_accounts(node):
    state = node(LiveNode).computer().status()
    assert state["accounts"] and state["setup"] and not state["signedIn"]


def test_the_browser_says_that_the_accounts_service_is_away_and_goes_on_after(node, stack, claim):
    node = node(LiveNode, "alice")
    node.computer().sign_in("alice")
    url = node.serve_web(stack, claim())
    page = AskPage(stack)
    assert page.do("open", url=url)["form"]
    signed_in = page.do("signin", user="alice", password=PASSWORD)
    assert signed_in["composer"] and not signed_in["form"] and not signed_in["message"], signed_in
    shown = page.do("ask", text="asked before", answers=1)
    assert shown["answers"] == [ANSWER], shown
    assert read_by(node.model, "asked before")

    node.stop_accounts()
    assert not node.accounts_listens(), "the stopped accounts listener still answers"
    shown = page.do("open", url=url)
    assert shown["status"] == 401 and shown["form"] and not shown["composer"]
    shown = page.do("signin", user="alice", password=PASSWORD)
    assert "failed" not in shown and shown["form"] and not shown["composer"], shown
    assert shown["message"] == "authentication server unreachable", shown
    assert shown["answers"] == []

    node.start_accounts()
    shown = page.do("open", url=url)
    assert shown["status"] == 200 and shown["composer"] and not shown["form"], shown
    shown = page.do("ask", text="asked after", answers=1)
    assert shown["answers"] == [ANSWER], shown
    assert read_by(node.model, "asked after")


class Telegram(ThreadingHTTPServer):
    """Telegram's Bot API for one person's private chat: `say` is what they type, `heard` what they get."""

    daemon_threads = True

    def __init__(self):
        super().__init__(("127.0.0.1", 0), TelegramCall)
        self.root = f"http://127.0.0.1:{self.server_port}"
        self.updates, self.heard = [], []

    def __enter__(self):
        threading.Thread(target=self.serve_forever, daemon=True).start()
        return self

    def say(self, text):
        number = len(self.updates) + 1
        person = {"id": PERSON, "is_bot": False, "first_name": "Phone"}
        message = {"message_id": number, "from": person, "date": int(time.time()), "text": text}
        message["chat"] = {"id": PERSON, "type": "private"}
        self.updates.append({"update_id": number, "message": message})

    def wait_for(self, words, seconds=30):
        """The next finished message, which has to hold `words`."""
        end = time.monotonic() + seconds
        while not self.heard:
            assert time.monotonic() < end, f"the phone got nothing, not {words!r}"
            time.sleep(0.05)
        said = self.heard.pop(0)
        assert words in said, f"the phone got {said!r}, not {words!r}"
        return said


class TelegramCall(BaseHTTPRequestHandler):
    """One call of the bot."""

    def log_message(self, *_):
        return

    def do_POST(self):
        asked = json.loads(self.rfile.read(int(self.headers.get("Content-Length", 0))) or b"{}")
        method = self.path.removeprefix(f"/bot{TOKEN}/")
        result = True
        if method == "getMe":
            result = {"id": 55, "is_bot": True, "first_name": "Box", "username": "box_test_bot"}
        elif method == "getUpdates":
            time.sleep(0.1)
            first = asked.get("offset", 0)
            result = [each for each in self.server.updates if each["update_id"] >= first]
        elif method in ("sendMessage", "sendRichMessage"):
            assert asked["chat_id"] == PERSON
            self.server.heard.append(json.dumps(asked, ensure_ascii=False))
            result = {"message_id": 1000, "date": 0, "chat": {"id": PERSON, "type": "private"}}
        body = json.dumps({"ok": True, "result": result}).encode()
        self.send_response(200)
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    do_GET = do_POST  # noqa: N815


def test_a_phone_pairs_by_the_local_code_and_gets_the_answer(node, stack, claim):
    node = node(NodeWithoutAccounts)
    computer = node.computer()
    computer.confirm()
    node.serve_web(stack, claim())
    telegram = stack.enter_context(Telegram())
    chat = node.home / ".ragon" / "chat"
    (chat / "secrets").mkdir(parents=True)
    (chat / "secrets" / "telegram-bot-token").write_text(TOKEN + "\n")
    (chat / "telegram.json").write_text(json.dumps({"consented": 1, "users": []}))
    by_account = computer.run("pair", "telegram")
    assert by_account.returncode == 1 and NO_ACCOUNTS[:-1] in by_account.stdout
    served = ("--port", str(claim()), "--state-dir", str(node.home / "bridge"), "--api-root")
    bridge = computer.start("chat", "telegram", "serve", *served, telegram.root)
    stack.callback(bridge.stop)

    telegram.say("asked before the pairing")
    telegram.wait_for("This is a private Ragon.")
    paired = computer.run("chat", "telegram", "pair")
    assert paired.returncode == 0, paired.stderr
    telegram.say(re.search(r"/pair \d{8}\b", paired.stdout)[0])
    telegram.wait_for("Paired.")
    telegram.say("asked from the phone")
    said = json.loads(telegram.wait_for(ANSWER))
    assert ANSWER in (said.get("text"), (said.get("rich_message") or {}).get("markdown")), said
    assert read_by(node.model, "asked from the phone")
    assert not read_by(node.model, "asked before the pairing")
