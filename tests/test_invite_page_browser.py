"""The page of an invite or reset link, in a real browser from the link to the sign-in (#3677).

The admin's real action makes the link, `ragon web serve` serves the page and asks the real
accounts service, and the outcome is read from that service. Gated like
tests/test_accounts_page_browser.py.
"""

import base64
import hashlib
import json
import os
import socket
import ssl
import subprocess
import sys
import time
import urllib.error
import urllib.request
from pathlib import Path

import pytest
from cryptography import x509
from cryptography.hazmat.primitives.serialization import Encoding, PublicFormat

from dreamference.vllm_server.model_gate_tls import ModelGateTls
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
TLS_DIR = ".local/share/dreamference/tls"


class Web:
    """`ragon web serve` in front of the node's accounts service; its output is kept."""

    def __init__(self, folder, lan=False):
        assert GATE, "RAGON_E2E_REQUIRE=1 but the binary, playwright or node is not usable"
        self.node = Primary(Path.home())
        self.home, self.output = folder / "web-home", folder / "web.log"
        self.home.mkdir()
        port = self.port = _free_port()
        self.base = f"http://127.0.0.1:{port}"
        accounts = str(self.node.server.server_address[1])
        command = [RAGON, "web", "serve", "--port", str(port), "--accounts-port", accounts]
        if lan:
            command.append("--lan")
            settings = self.home / ".config" / "dreamference" / "node-advertise.json"
            settings.parent.mkdir(parents=True)
            settings.write_text('{"advertise": true, "auth": "primary"}', encoding="utf-8")
            ModelGateTls.ensure(self.home / TLS_DIR, ModelGateTls.names())
        env = dict(os.environ, HOME=str(self.home), RAGON_ACCOUNTS_URL=self.node.base)
        with self.output.open("wb") as output:
            self.process = subprocess.Popen(command, env=env, stdout=output, stderr=output)

    def close(self):
        self.process.terminate()
        self.process.wait(timeout=20)
        self.node.close()

    def answer(self, url, data=None, **headers):
        """Status, headers and body of one request; waits until the server listens."""
        for _ in range(200):
            try:
                with urllib.request.urlopen(
                    urllib.request.Request(url, data=data, headers=headers), timeout=20
                ) as answer:
                    return answer.status, answer.headers, answer.read().decode()
            except urllib.error.HTTPError as error:
                return error.code, error.headers, error.read().decode()
            except urllib.error.URLError:
                time.sleep(0.1)
        raise AssertionError(self.output.read_text())

    def drive(self, action, link, **extra):
        link = link if "://" in link else self.base + link
        env = dict(os.environ, BASE=self.base, LINK=link, PASSWORD=PASSWORD)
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


@pytest.fixture
def lan_web(tmp_path):
    made = Web(tmp_path, lan=True)
    yield made
    made.close()


def _reset(web, name="ana"):
    return _link(web, "node.user.reset", name=name, handOver=True)["link"]


def _files_and_log(web):
    kept = [path.read_bytes() for path in web.home.rglob("*") if path.is_file()]
    return [web.output.read_bytes(), *kept]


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


@pytest.mark.parametrize("kind", ["invite", "reset"])
def test_a_link_from_before_the_fragment_still_opens_its_form(web, kind):
    """The released issuer wrote `?token=`; such a link is good until it expires (#3677)."""
    if kind == "invite":
        link, name = _link(web, "node.user.invite", role="user", expires="1d")["link"], "bea"
    else:
        link, name = _reset(web), ""
    secret = link.split("token=", 1)[1]
    seen = web.drive("set", f"/invite?token={secret}", NAME=name)
    fields = ["password", "repeat"] if kind == "reset" else ["name", "password", "repeat"]
    assert seen["form"] == fields and seen["signedIn"], seen
    # Out of the address at once: no later request, referrer, file or log line of the server has it.
    assert seen["address"] == f"{web.base}/invite"
    assert secret not in json.dumps(seen["asked"][1:]) and not any(seen["referrers"])
    assert not any(secret.encode() in data for data in _files_and_log(web))


@pytest.mark.parametrize("held", ["open", "redeem"])
def test_the_form_is_the_latest_links_while_an_earlier_answer_is_out(web, held):
    """Two resets in one tab: the late answer of the first never picks the account (#3909)."""
    web.node.store.create_user("cyd", "cyd-old-pass")
    seen = web.drive("second", _reset(web), SECOND=web.base + _reset(web, "cyd"), HOLD=held)
    assert seen["form"] == ["password", "repeat"], seen
    assert seen["kept"] == "", "a password typed for the first person stays in no form"
    assert "cyd" in seen["message"] and "ana" not in seen["message"], seen
    assert web.node.sign_in("cyd")[0] == 200
    if held == "open":
        assert web.node.sign_in("ana", "member-pass")[0] == 200


@pytest.mark.parametrize(
    "reply", ["null", "{}", '{"kind": "admin"}', '{"kind": ["invite"]}', '{"kind": "Reset"}', "x"]
)
def test_an_answer_that_names_no_known_kind_shows_no_form(web, reply):
    seen = web.drive("look", "/invite#token=any", REPLY=reply)
    assert seen["form"] == [] and seen["message"], seen


def _lan_address():
    with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as probe:
        probe.connect(("192.0.2.1", 9))  # chooses an interface, sends nothing
        return probe.getsockname()[0]


def test_another_machine_sets_a_password_over_https_only(lan_web):
    """Plain HTTP over the network is refused; the node's HTTPS address works (#3912)."""
    address = _lan_address()
    assert not address.startswith("127."), "this test needs a network interface"
    plain = f"http://{address}:{lan_web.port}"
    secret = _reset(lan_web).split("token=", 1)[1]
    assert lan_web.answer(f"{lan_web.base}/invite")[0] == 200  # this machine itself
    for link in (f"{plain}/invite#token={secret}", f"{plain}/invite?token={secret}"):
        seen = lan_web.drive("look", link)
        assert seen["status"] == 403 and seen["form"] == [], seen
        assert "new link" in seen["text"] and "?token" not in seen["address"], seen
        assert not any("/api/" in url for url in seen["asked"]), seen["asked"]
    body = json.dumps({"secret": secret, "password": PASSWORD}).encode()
    for step in ("open", "redeem"):
        status, _headers, said = lan_web.answer(
            f"{plain}/api/auth/invite/{step}",
            body,
            **{"Origin": plain, "Content-Type": "application/json"},
        )
        assert status == 403 and secret not in said
    # The address that Admin gives out, checked against the node's own authority.
    headers = lan_web.answer(f"{lan_web.base}/ragon/v1/ca.pem")[1]
    secure = headers["x-ragon-lan-web"]
    if sys.platform != "win32" and not Path("/etc/hostname").is_file():
        # The web server reads the machine's name only from that file (on Windows, from the system).
        # Without it there is no such address, and Admin makes no link (tracker #4025).
        assert secure is None
        return
    host = secure.removeprefix("https://").rsplit(":", 1)[0]
    context = ssl.create_default_context(cafile=lan_web.home / TLS_DIR / "ca.pem")
    with (
        socket.create_connection((address, lan_web.port), timeout=20) as raw,
        context.wrap_socket(raw, server_hostname=host) as checked,
    ):
        leaf = x509.load_der_x509_certificate(checked.getpeercert(binary_form=True))
    key = leaf.public_key().public_bytes(Encoding.DER, PublicFormat.SubjectPublicKeyInfo)
    pin = base64.b64encode(hashlib.sha256(key).digest()).decode()
    trusted = [
        f"--host-resolver-rules=MAP {host} {address}",
        f"--ignore-certificate-errors-spki-list={pin}",
    ]
    link = f"{secure}/invite#token={secret}"
    seen = lan_web.drive("set", link, BROWSER_ARGS=json.dumps(trusted))
    assert seen["form"] == ["password", "repeat"] and seen["signedIn"], seen
