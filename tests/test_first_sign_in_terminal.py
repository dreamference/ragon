"""The first sign-in of a computer, in the built terminal, by every method (tracker #5886, #6888).

The terminal is the candidate `ragon` on a pseudo terminal with an empty home. Its primary is real: the
accounts service with its store, the gate that serves it over TLS and refuses requests without a
credential, and `ragon web serve` with the page where a code is approved in a real browser. Stand-ins are
the model's words and, for the company row, the company's own sign-in provider.

Each row confirms the fingerprint, signs in on the first screen, ends the terminal and starts it again with
the same home. The sign-in holds when the second start asks for nothing, the service names the account for
the stored credential and the gate lets a question through to the model.

Gated like tests/test_accounts_signin_browser.py (RAGON_E2E_RAGON, RAGON_E2E_PLAYWRIGHT_DIR,
RAGON_E2E_REQUIRE=1); a PTY or ConPTY feeds pyte. `runs/5886.py <row>` runs one row.
"""

import json
import os
import re
import ssl
import sys
import time
import urllib.error
import urllib.request
from contextlib import ExitStack, contextmanager, suppress
from pathlib import Path
from typing import NamedTuple

import enterprise_fake_provider
import pytest
from ragon_stand_in import StandInModel

from dreamference.vllm_server import model_gate_auth
from dreamference.vllm_server.model_gate_tls import ModelGateTls
from tests import test_accounts_page_browser as page_browser
from tests.test_accounts_enterprise_links import Primary as CompanyPrimary
from tests.test_accounts_page_browser import PASSWORD, RAGON
from tests.test_accounts_signin_browser import _start, drive
from tests.test_accounts_signin_company_browser import provider_stub
from tests.test_e2e_node_request import _gate
from tests.test_ragon_session_with_stand_in import Terminal

pytestmark = page_browser.pytestmark

NODE_ID = "node-1"
USER = "alice"
COMPANY_USER = "dana"
PICKER = "Sign in with a device code"
OTHER_WAYS = "Esc: other ways to sign in"
COMPOSER = (
    "default · ~/project"  # the loaded session; the empty composer shows before the folder question
)
TRUST = "Trust this folder?"
CODE = re.compile(r"(?<![A-Z0-9-])[A-Z0-9]{4}-[A-Z0-9]{4}(?![A-Z0-9-])")


class Asked(NamedTuple):
    """One request to the accounts service: whose credential it carried and what was answered."""

    method: str
    path: str
    bearer: str
    status: int
    user_id: str | None
    error: str | None


class Primary:
    """A running primary; `asked` is everything its accounts service was asked."""

    def __init__(self, stack, oauth, model, port, ca):
        self.web, self.oauth, self.model = stack, oauth, model
        self.store = oauth.store
        self.url = f"https://localhost:{port}"
        self.ca = ca
        self.asked = []
        real = oauth.handle

        def handle(method, path, headers, body):
            answer = real(method, path, headers, body)
            bearer = headers.get("authorization", "").removeprefix("Bearer ")
            said = answer[2] if isinstance(answer[2], dict) else {}
            self.asked.append(
                Asked(
                    method,
                    path,
                    bearer,
                    answer[0],
                    said.get("user_id") or said.get("sub"),
                    said.get("error"),
                )
            )
            return answer

        oauth.handle = handle

    @property
    def fingerprint(self):
        """The authority's fingerprint as the terminal writes it: the first 20 digits in fours."""
        digits = ModelGateTls.fingerprint(self.ca.read_bytes()).replace(":", "").upper()
        return "-".join(digits[at : at + 4] for at in range(0, 20, 4))

    def call(self, method, path, token, body=None):
        """Status and answer of one request through the gate."""
        request = urllib.request.Request(
            self.url + path,
            data=None if body is None else json.dumps(body).encode(),
            method=method,
            headers={"Authorization": f"Bearer {token}", "Content-Type": "application/json"},
        )
        trust = ssl.create_default_context(cafile=str(self.ca))
        try:
            with urllib.request.urlopen(request, timeout=20, context=trust) as answer:
                return answer.status, json.loads(answer.read() or b"{}")
        except urllib.error.HTTPError as refused:
            return refused.code, json.loads(refused.read() or b"{}")

    def session(self, name=USER):
        """A session of `name` on another computer."""
        grant = {"grant_type": "password", "username": name, "password": PASSWORD}
        status, answer = self.call("POST", "/oauth/token", "", {**grant, "client_id": "codex-cli"})
        assert status == 200, f"set-up: no session, {status}"
        return answer["access_token"]


class WindowsTerminal(Terminal):
    """The same terminal screen driver connected to a Windows pseudoconsole."""

    def __init__(self, ragon, folder, env):
        # Keep the fixture in the non-admin sandbox so the Windows setup does not
        # provision system accounts. This setting lives only in the test process.
        super().__init__(ragon, folder, env, "-c", 'windows.sandbox="unelevated"')
        self._screen.write_process_input = self.child.send

    @staticmethod
    def _spawn(ragon, folder, env, args):
        from tests.first_sign_in_conpty import ConPty

        child = ConPty(str(Path(ragon).resolve(strict=True)), args, folder, env, 60, 200)
        return child, TimeoutError, EOFError

    def text(self):
        """Read the screen with a canonical separator in the displayed project path."""
        return re.sub(
            r"(?<=default · )(?:~|[a-zA-Z]:)\\(?:[^\n]*\\)?project(?=\s|$)",
            "~/project",
            super().text(),
        )


class Computer:
    """A computer that never ran Ragon: an empty home and no credential in its environment."""

    def __init__(self, folder, primary):
        self.home, self.primary = folder / "computer", primary
        self.codex_home = self.home / ".ragon"
        (self.home / "project").mkdir(parents=True)
        runtime = folder / "run"
        runtime.mkdir(mode=0o700)
        self.env = {
            "PATH": os.defpath,
            "HOME": str(self.home),
            "TERM": "xterm-256color",
            "LANG": "C.UTF-8",
            "XDG_RUNTIME_DIR": str(runtime),
            "DREAMFERENCE_VLLM_HOST": primary.url,
        }
        if sys.platform == "win32":
            local = self.home / "AppData" / "Local"
            roaming = self.home / "AppData" / "Roaming"
            local.mkdir(parents=True)
            roaming.mkdir()
            self.env.update(
                {
                    key: os.environ[key]
                    for key in ("SystemRoot", "SystemDrive", "USERNAME")
                    if key in os.environ
                }
            )
            self.env.update(
                USERPROFILE=str(self.home),
                LOCALAPPDATA=str(local),
                APPDATA=str(roaming),
                TEMP=str(runtime),
                TMP=str(runtime),
                # Existing integration guard: keep certificate import out of the account's
                # root store. The fingerprint prompt and Ragon's on-disk pin still run.
                RAGON_TEST_CASE_FILE=str(folder / "first-sign-in"),
            )
        self.shown = []  # every screen a test waited for

    @contextmanager
    def terminal(self):
        """`ragon` started by a person in an empty folder; ended on leaving."""
        terminal_type = WindowsTerminal if sys.platform == "win32" else Terminal
        terminal = terminal_type(RAGON, self.home / "project", self.env)
        try:
            yield terminal
        finally:
            self.shown.append(terminal.text())
            terminal.child.close(force=True)

    def leave(self, terminal):
        """Ends a session as its person does; the program and its app-server are gone after it."""
        terminal.submit("/quit")
        end = time.monotonic() + 20
        while terminal.child.isalive() and time.monotonic() < end:
            with suppress(terminal.timeout_error, terminal.eof_error):
                terminal.child.read_nonblocking(65536, timeout=0.2)
        assert not terminal.child.isalive(), "the terminal did not end"

    def see(self, terminal, *texts, seconds=40):
        """Until the screen holds one of `texts`; returns the screen."""
        terminal.wait_for(
            lambda: any(text in terminal.text() for text in texts), " or ".join(texts), seconds
        )
        self.shown.append(terminal.text())
        return terminal.text()

    def first_screen(self, terminal):
        """Confirms the primary's fingerprint and returns at the password form."""
        shown = self.see(terminal, "Trust it? [y/N]")
        assert self.primary.fingerprint in shown, "the terminal shows another fingerprint"
        assert not (self.codex_home / "auth.json").exists()
        terminal.child.send("y\r")
        self.see(terminal, OTHER_WAYS)

    def other_ways(self, terminal):
        """Opens the picker from the password form."""
        terminal.child.send("\x1b")
        self.see(terminal, PICKER)

    def credential(self):
        """The stored sign-in, or None."""
        file = self.codex_home / "auth.json"
        return json.loads(file.read_text()) if file.exists() else None

    def to_composer(self, terminal):
        """Passes the notices after a sign-in and the question about the folder, up to the composer."""
        shown = self.see(terminal, COMPOSER, TRUST, "to continue", PICKER)
        for _ in range(4):
            assert PICKER not in shown, "the terminal asks for a sign-in again"
            if COMPOSER in shown:
                return
            terminal.child.send("\r")
            passed = shown
            terminal.wait_for(lambda old=passed: terminal.text() != old, "next screen", 40)
            terminal.pause(1)
            shown = self.see(terminal, COMPOSER, TRUST, "to continue", PICKER)
        pytest.fail(f"no composer:\n{shown}")

    def ask(self, terminal, question):
        """Whether the model was asked `question`, which the gate passes only with a credential."""
        terminal.submit(question)
        wanted = json.dumps(question)[1:-1]
        end = time.monotonic() + 20
        while time.monotonic() < end:
            terminal.pause(0.5)
            if any(wanted in json.dumps(each) for each in self.primary.model.requests):
                return True
            if "401" in terminal.text():
                break
        self.shown.append(terminal.text())
        return False


@contextmanager
def running(claim, tmp_path, monkeypatch, company=False, name="localhost"):
    """The primary with one local account, or with the company's provider and only its admin.

    `name` is what the primary calls itself; its computers reach it as localhost.
    """
    # A revoked key may pass the gate until its next look at the service, a minute later.
    monkeypatch.setattr(model_gate_auth, "CACHE_TTL_S", 0.0)
    with ExitStack() as stack:
        node = None
        if company:
            monkeypatch.setattr(enterprise_fake_provider, "NOW", time.time())
            node = CompanyPrimary(tmp_path / "accounts.db")
        users = [] if company else [USER]
        web, process, service = _start(claim, tmp_path, users, node and node.oauth)
        stack.callback(service.shutdown)
        stack.callback(process.wait, timeout=20)
        stack.callback(process.terminate)
        if company:
            idp, web["idp"], web["seen"] = provider_stub(claim, node, web["base"])
            stack.callback(idp.shutdown)
        oauth = web["oauth"]
        oauth.signer.node_id = NODE_ID
        oauth.device.verification_uri = web["base"] + "/device"
        state = tmp_path / "gate"
        state.mkdir()
        tls = ModelGateTls.ensure(tmp_path / "tls", ["localhost"])
        assert ModelGateTls.stage(tls, state)
        itself = {"node_id": NODE_ID, "primary_id": NODE_ID, "name": "box", "primary_name": "box"}
        (state / "node.json").write_text(
            json.dumps({**itself, "issuer": oauth.signer.issuer, "accounts": True})
        )
        (state / "auth.json").write_text(json.dumps({"enforce": True}))
        model = stack.enter_context(StandInModel())
        port = stack.enter_context(_gate(state, service.server_address[1], model.server_port))
        # As on a real node, whose issuer is the address its computers find: https://<name>.local:8000.
        oauth.signer.issuer = oauth.device.issuer = f"https://{name}:{port}"
        yield Primary(web, oauth, model, port, tls / "ca.pem")


@pytest.fixture
def primary(claim, tmp_path, monkeypatch):
    with running(claim, tmp_path, monkeypatch) as made:
        yield made


@pytest.fixture
def company_primary(claim, tmp_path, monkeypatch):
    with running(claim, tmp_path, monkeypatch, company=True) as made:
        yield made


@pytest.fixture
def computer(tmp_path):
    """Makes the computer that signs in at a primary."""
    return lambda primary: Computer(tmp_path, primary)


def choose(computer, terminal, number):
    """Opens the password form or picks another sign-in method."""
    computer.first_screen(terminal)
    if number != "1":
        computer.other_ways(terminal)
        if isinstance(terminal, WindowsTerminal):
            terminal.pause(0.5)
        terminal.child.send(number)


def shown_code(computer, terminal, number="3"):
    """The one-time code on the terminal's own screen, whose link leads to the primary's page."""
    choose(computer, terminal, number)
    terminal.wait_for(lambda: CODE.search(terminal.text()), "one-time code", 40)
    primary = computer.primary
    link = f"{primary.url}/codex/device"
    assert link in terminal.text(), "the terminal names another page"

    class Stay(urllib.request.HTTPRedirectHandler):
        def redirect_request(self, *_):
            return None

    trust = ssl.create_default_context(cafile=str(primary.ca))
    opener = urllib.request.build_opener(urllib.request.HTTPSHandler(context=trust), Stay)
    with pytest.raises(urllib.error.HTTPError) as sent:
        opener.open(link, timeout=20)
    assert sent.value.headers["Location"] == primary.web["base"] + "/device"
    return CODE.search(terminal.text())[0]


def signed_in(computer, terminal):
    """The stored credential after the first sign-in reached the composer: kind, record, account."""
    computer.to_composer(terminal)
    stored = computer.credential()
    assert stored, "the terminal went on but stored no sign-in"
    tokens = stored.get("tokens") or {}
    found = {"session": tokens.get("access_token"), "key": stored.get("OPENAI_API_KEY")}
    kept = {kind: value for kind, value in found.items() if value}
    assert len(kept) == 1, f"stored credentials: {sorted(kept)}"
    bound = json.loads((computer.codex_home / "primary.json").read_text())
    assert bound["primary_id"] == NODE_ID
    authority = ModelGateTls.fingerprint(computer.primary.ca.read_bytes()).replace(":", "")
    assert bound["authority_sha256"].lower() == authority.lower()
    computer.leave(terminal)
    return kept


def holds_after_a_restart(computer, name):
    """A new terminal with the same home is signed in as `name` without being told anything."""
    primary = computer.primary
    primary.asked.clear()
    primary.model.requests.clear()
    with computer.terminal() as again:
        computer.to_composer(again)
        question = f"first question {os.urandom(6).hex()}"
        assert computer.ask(again, question), f"the gate kept the question back:\n{again.text()}"
        computer.leave(again)
    (bearer,) = signed_in_bearers(computer)
    used = [each for each in primary.asked if each.bearer == bearer and each.status == 200]
    account = primary.store.user_by_name(name)["user_id"]
    assert account in {each.user_id for each in used}, "the service did not name the account"


def signed_in_bearers(computer):
    stored = computer.credential()
    tokens = stored.get("tokens") or {}
    return {value for value in (tokens.get("access_token"), stored.get("OPENAI_API_KEY")) if value}


def leaks_nothing(computer, logs, *secrets):
    """No secret stands on a screen, in the services' `logs` or in a file beside the stores that keep them."""
    tokens = computer.credential().get("tokens") or {}
    kept = [tokens.get("access_token"), tokens.get("refresh_token")]
    wanted = [value.encode() for value in (*secrets, *kept) if value]
    assert wanted
    stores = {"auth.json", "accounts.db", "accounts.db-wal"}
    written = {"a screen": "".join(computer.shown), "a service's log": "".join(logs.readouterr())}
    found = [name for name, text in written.items() if any(s in text.encode() for s in wanted)]
    for file in computer.home.parent.rglob("*"):
        if (
            file.is_file()
            and file.name not in stores
            and any(s in file.read_bytes() for s in wanted)
        ):
            found.append(file.name)
    assert not found, f"a secret stands in {sorted(set(found))}"


def test_a_first_sign_in_by_password_holds_after_a_restart(primary, computer, capfd):
    computer = computer(primary)
    with computer.terminal() as terminal:
        choose(computer, terminal, "1")
        computer.see(terminal, "Password:")
        terminal.child.send(USER + "\t")
        computer.see(terminal, USER)
        terminal.child.send(PASSWORD + "\r")
        assert set(signed_in(computer, terminal)) == {"session"}
    holds_after_a_restart(computer, USER)
    leaks_nothing(computer, capfd, PASSWORD)


def test_a_first_sign_in_by_one_time_code_holds_after_a_restart(primary, computer, capfd):
    computer = computer(primary)
    with computer.terminal() as terminal:
        code = shown_code(computer, terminal)
        done = drive(primary.web, "device-approve", USER_CODE=code)
        browser = json.loads(done["storage"]["ragon.session"])
        assert done["afterSignin"] == ["device"] and done["requestInfo"]
        assert set(signed_in(computer, terminal)) == {"session"}
    holds_after_a_restart(computer, USER)
    leaks_nothing(computer, capfd, PASSWORD, browser["access_token"], browser["refresh_token"])


def test_a_first_sign_in_by_api_key_holds_until_the_key_is_revoked(primary, computer, capfd):
    elsewhere = primary.session()
    status, made = primary.call("POST", "/ragon/v1/users/me/keys", elsewhere, {"name": "fresh"})
    assert status == 200, status
    computer = computer(primary)
    with computer.terminal() as terminal:
        choose(computer, terminal, "4")
        computer.see(terminal, "API key")
        terminal.child.send(made["key"])
        terminal.pause(1)
        terminal.child.send("\r")
        assert signed_in(computer, terminal) == {"key": made["key"]}
    holds_after_a_restart(computer, USER)
    leaks_nothing(computer, capfd, made["key"])

    status, _ = primary.call("DELETE", "/ragon/v1/users/me/keys/fresh", elsewhere)
    assert status == 200
    primary.asked.clear()
    primary.model.requests.clear()
    with computer.terminal() as refused:
        computer.to_composer(refused)
        assert not computer.ask(refused, "is the revoked key still good")
    asked = [each for each in primary.asked if each.bearer == made["key"]]
    assert asked and not [each for each in asked if each.user_id], "the revoked key was not refused"


def test_a_first_sign_in_by_the_company_account_holds_after_a_restart(
    company_primary, computer, capfd
):
    primary, computer = company_primary, computer(company_primary)
    web = primary.web
    with computer.terminal() as terminal:
        code = shown_code(computer, terminal, "5")
        done = drive(web, "device-company", USER_CODE=code, FIRST_NAME=COMPANY_USER)
        assert web["seen"], "the browser never went to the company's provider"
        assert done["code"].replace("-", "") == code.replace("-", "") and done["requestInfo"]
        assert set(signed_in(computer, terminal)) == {"session"}
    assert primary.store.user_by_name(COMPANY_USER)["role"] == "user"
    holds_after_a_restart(computer, COMPANY_USER)
    leaks_nothing(computer, capfd, PASSWORD)


def polls(primary):
    """What the terminal was told each time it asked whether its code is approved."""
    return [each for each in primary.asked if each.path.endswith("deviceauth/token")]


@pytest.mark.parametrize("end", ["denied", "expired"])
def test_a_code_that_is_denied_or_runs_out_signs_nobody_in(primary, computer, end):
    computer = computer(primary)
    with computer.terminal() as terminal:
        code = shown_code(computer, terminal)
        primary.asked.clear()
        if end == "denied":
            drive(primary.web, "device-deny", USER_CODE=code)
            terminal.wait_for(
                lambda: any(
                    poll.status == 400 and poll.error == "access_denied" for poll in polls(primary)
                ),
                "device denial",
                40,
            )
        else:
            terminal.wait_for(
                lambda: any(poll.status == 403 for poll in polls(primary)),
                "pending code",
                40,
            )
            later = time.time() + 24 * 3600
            primary.oauth.device.clock = lambda: later
            terminal.wait_for(
                lambda: any(poll.status == 404 for poll in polls(primary)),
                "expired code",
                40,
            )
            if PICKER not in terminal.text():
                terminal.child.send("\x1b")
        computer.see(terminal, PICKER)
    assert polls(primary) and all(each.status != 200 for each in polls(primary))
    assert computer.credential() is None
    assert not primary.model.requests
    with computer.terminal() as again:
        computer.see(again, OTHER_WAYS)
        computer.other_ways(again)
        computer.see(again, PICKER)
