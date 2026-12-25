"""The page of an invite or reset link, in a real browser from the link to the sign-in (#3677).

The admin's real action makes the link, `ragon web serve` serves the page and asks the real
accounts service, and the outcome is read from that service. Gated like
tests/test_accounts_page_browser.py.
"""

import json
import os
import subprocess
from pathlib import Path

import pytest

from tests.test_account_invite_page import Node as Primary
from tests.test_accounts_page_browser import (  # noqa: F401 - the gate and the shared helpers
    GATE,
    NODE,
    PLAYWRIGHT_DIR,
    RAGON,
    _free_port,
    pytestmark,
)

DRIVER = Path(__file__).with_name("invite_page_driver.js")
PASSWORD = "chosen-by-the-person"


class Web:
    """`ragon web serve` in front of the node's accounts service; its output is kept."""

    def __init__(self, folder):
        assert GATE, "RAGON_E2E_REQUIRE=1 but the binary, playwright or node is not usable"
        self.node = Primary(Path.home())
        self.home, self.output = folder / "web-home", folder / "web.log"
        self.home.mkdir()
        port = _free_port()
        self.base = f"http://127.0.0.1:{port}"
        accounts = str(self.node.server.server_address[1])
        command = [RAGON, "web", "serve", "--port", str(port), "--accounts-port", accounts]
        env = dict(os.environ, HOME=str(self.home), RAGON_ACCOUNTS_URL=self.node.base)
        with self.output.open("wb") as output:
            self.process = subprocess.Popen(command, env=env, stdout=output, stderr=output)

    def close(self):
        self.process.terminate()
        self.process.wait(timeout=20)
        self.node.close()

    def drive(self, action, link, **extra):
        env = dict(os.environ, BASE=self.base, LINK=self.base + link, PASSWORD=PASSWORD)
        env.update(extra, NODE_PATH=str(Path(PLAYWRIGHT_DIR) / "node_modules"))
        done = subprocess.run(
            [NODE, str(DRIVER), action], env=env, capture_output=True, text=True, timeout=120
        )
        assert done.returncode == 0, done.stderr[-1500:]
        return json.loads(done.stdout.strip().splitlines()[-1])


@pytest.fixture
def web(tmp_path):
    made = Web(tmp_path)
    yield made
    made.close()


def _link(web, action, **inputs):
    answer = web.node.admin.run(action, inputs, step_up=True)
    assert answer["ok"] is True, answer
    return answer["once"]


def test_an_invited_person_opens_the_link_sets_a_password_and_signs_in(web):
    once = _link(web, "node.user.invite", role="user", expires="1d")
    seen = web.drive("set", once["link"], NAME="bea")
    assert seen["status"] == 200 and seen["form"] == ["name", "password", "repeat"], seen
    assert "bea" in seen["message"] and seen["signedIn"], seen
    assert web.node.sign_in("bea")[0] == 200
    secret = once["link"].split("token=", 1)[1]
    # In no address the browser asked for or keeps, no referrer, no file of the server, no log.
    assert secret not in json.dumps(seen["asked"]) and secret not in seen["address"]
    assert not any(seen["referrers"]), seen["referrers"]
    kept = [path.read_bytes() for path in web.home.rglob("*") if path.is_file()]
    for text in (secret, PASSWORD):
        assert not any(text.encode() in data for data in [web.output.read_bytes(), *kept])
    # Nothing comes from another machine: the page works on a node without internet access.
    assert all(url.startswith(web.base) for url in seen["asked"]), seen["asked"]
    again = web.drive("look", once["link"])
    assert again["form"] == [] and "not valid" in again["message"], again


def test_a_reset_link_opens_the_page_and_the_person_signs_in(web):
    before = web.node.sign_in("ana", "member-pass")[2]["refresh_token"]
    once = _link(web, "node.user.reset", name="ana", handOver=True)
    seen = web.drive("set", once["link"])
    assert seen["status"] == 200 and seen["form"] == ["password", "repeat"], seen
    assert "ana" in seen["message"] and seen["signedIn"], seen
    assert not web.node.store.refresh_token_valid(before)


def test_the_short_code_is_typed_on_the_page(web):
    once = _link(web, "node.user.invite", role="user", expires="1d")
    seen = web.drive("code", "/invite", CODE=once["code"], NAME="bea")
    assert seen["form"] == ["name", "password", "repeat"] and seen["signedIn"], seen


def test_the_page_speaks_the_browsers_language(web):
    seen = web.drive("look", "/invite#token=never-made", LOCALE="de-DE")
    assert seen["lang"] == "de" and "ungültig" in seen["message"], seen
