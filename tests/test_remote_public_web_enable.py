"""`web public enable`: the gates, the typed notice, the order of the steps, and the way back."""

import datetime
import os
import socket
import ssl
import threading
import time
from pathlib import Path

import pytest
from conftest import only_its_user_reads
from cryptography import x509
from cryptography.hazmat.primitives import hashes, serialization
from cryptography.hazmat.primitives.asymmetric import ec
from cryptography.x509.oid import NameOID

from dreamference.accounts.accounts_store import AccountsStore
from dreamference.cli.dreamference_cli_controller import DreamferenceCLIController
from dreamference.node.node_settings import NodeSettings
from dreamference.remote import remote_public_web_service as service_module
from dreamference.remote.remote_public_acme_error import AcmeError
from dreamference.remote.remote_public_record import RemotePublicRecord
from dreamference.remote.remote_public_route import RemotePublicRoute
from dreamference.remote.remote_public_route_error import PublicRouteError
from dreamference.remote.remote_public_route_record import PublicRouteRecord
from dreamference.remote.remote_public_web_accounts import PublicWebAccounts
from dreamference.remote.remote_public_web_caa import wanted
from dreamference.remote.remote_public_web_certificate import PublicWebCertificate
from dreamference.remote.remote_public_web_enable import PublicWebEnable
from dreamference.remote.remote_public_web_first_notice import (
    CERTIFICATE_RISK,
    CONFIRMATION,
    RISK_PARAGRAPH,
    PublicWebFirstNotice,
)
from dreamference.remote.remote_public_web_launchd import (
    SLEEP_NOTE,
    TUNNEL_LABEL,
    PublicWebLaunchd,
)
from dreamference.remote.remote_public_web_notice import PublicWebNotice
from dreamference.remote.remote_public_web_service import PublicWebService
from dreamference.remote.remote_public_web_store import PublicWebStore
from dreamference.remote.remote_public_web_tunnel import PublicWebTunnel
from tests.public_web_acme_standin import BASE, StandInAuthority
from tests.test_remote_public_web_switch import BOX, NAME, Node

SPEC = Path(__file__).resolve().parent.parent / "specs" / "DREAMFERENCE_RAGON_PUBLIC_WEB.md"
PASSWORD = "a-long-enough-password"


def serving_pem(name: str = NAME) -> bytes:
    """A key and a self-signed certificate, as the store keeps them."""
    key = ec.generate_private_key(ec.SECP256R1())
    subject = x509.Name([x509.NameAttribute(NameOID.COMMON_NAME, name)])
    now = datetime.datetime.now(datetime.UTC)
    certificate = (
        x509.CertificateBuilder()
        .subject_name(subject)
        .issuer_name(subject)
        .public_key(key.public_key())
        .serial_number(x509.random_serial_number())
        .not_valid_before(now - datetime.timedelta(days=1))
        .not_valid_after(now + datetime.timedelta(days=89))
        .sign(key, hashes.SHA256())
    )
    encoding = serialization.Encoding.PEM
    return key.private_bytes(
        encoding, serialization.PrivateFormat.PKCS8, serialization.NoEncryption()
    ) + certificate.public_bytes(encoding)


def caa_is_right(name: str, *, staging: bool = False) -> None:
    """The name has both CAA records."""


class Page(Node):
    """A primary with a route, one account and a switch that is on; every step is recorded."""

    def __init__(self, tmp_path: Path, monkeypatch) -> None:
        super().__init__(tmp_path, monkeypatch)
        monkeypatch.setattr("sys.platform", "linux")
        self.monkeypatch = monkeypatch
        self.log: list[str] = []
        self.fail: str | None = None
        self.typed = CONFIRMATION
        self.terminal = True
        self.sign_in = ("alice", PASSWORD)
        (tmp_path / ".config/dreamference/config.toml").write_text(
            "[features]\npublic_web = true\n", encoding="utf-8"
        )
        RemotePublicRecord.write(PublicRouteRecord(BOX, NAME, True, None))
        store = AccountsStore(AccountsStore.default_path())
        store.create_user("alice", PASSWORD)
        store.create_user("shorty", "short")
        store.db.close()
        page = self

        class Service(self.switch.service):
            @classmethod
            def restart(cls) -> bool:
                page.log.append("restart")
                page.listening = page.settings.recorded_on() and page.restart_works
                return page.restart_works

            @staticmethod
            def answers_challenge(name, store) -> bool:
                page.log.append("challenge")
                return page.fail != "challenge"

            @staticmethod
            def presents(name, pem) -> bool:
                page.log.append("presents")
                return page.fail != "presents" and pem == page.store.serving(NAME, staging=True)

        class Certificate:
            due_now = True
            check_caa = staticmethod(caa_is_right)

            def due(self, name, *, staging=False):
                return self.due_now

            def obtain(self, name, *, staging=False):
                page.log.append("obtain")
                assert PublicWebTunnel.enabled() and page.settings.read() == (name, staging)
                assert (page.store.pending_folder() / name).is_file()
                if page.fail == "obtain":
                    raise AcmeError("the authority said no")
                if page.fail == "interrupt":
                    raise KeyboardInterrupt
                page.store.install(name, *self.pair(), staging=staging)

            @staticmethod
            def pair():
                key, begin, rest = serving_pem().partition(b"-----BEGIN CERTIFICATE-----")
                return key, begin + rest

        class Timer:
            @staticmethod
            def install() -> bool:
                page.log.append("timer")
                return page.fail != "timer"

        self.switch.service = Service
        self.certificate = Certificate()
        self.timer = Timer

    def enable(self, name: str | None = None, *, staging: bool = True) -> int:
        accounts = PublicWebAccounts(
            self.store,
            ask=lambda prompt: self.sign_in[0],
            ask_password=lambda prompt: self.sign_in[1],
            is_terminal=lambda: self.terminal,
        )
        notice = PublicWebFirstNotice(
            ask=lambda prompt: self.typed, is_terminal=lambda: self.terminal
        )
        return PublicWebEnable(self.switch, self.certificate, accounts, notice, self.timer).enable(
            name, staging=staging
        )

    def untouched(self) -> bool:
        return not (self.log or self.calls or self.settings.path.exists())

    def closed(self) -> bool:
        return self.settings.read() is None and not PublicWebTunnel.enabled() and not self.listening


@pytest.fixture
def page(tmp_path: Path, monkeypatch) -> Page:
    return Page(tmp_path, monkeypatch)


# -- the gates --------------------------------------------------------------------------------------


@pytest.mark.parametrize("text", ["", "[features]\npublic_web = false\n"])
def test_enable_does_nothing_while_the_switch_is_off(page: Page, tmp_path, capsys, text) -> None:
    (tmp_path / ".config/dreamference/config.toml").write_text(text, encoding="utf-8")
    assert page.enable() == 1
    assert "public_web = true" in capsys.readouterr().out
    assert page.untouched()


def test_enable_is_refused_at_airgapped_on_and_when_the_level_cannot_be_read(page, capsys) -> None:
    page.level = "on"
    assert page.enable() == 1
    assert "/airgapped is on" in capsys.readouterr().out

    def broken() -> str:
        raise OSError("no ragon")

    page.switch.airgapped = broken
    assert page.enable() == 1 and page.untouched()


def test_enable_is_refused_on_a_secondary(page: Page, capsys) -> None:
    page.monkeypatch.setattr(NodeSettings, "role", classmethod(lambda cls: "secondary"))
    assert page.enable() == 1 and page.untouched()
    assert "only the primary node" in capsys.readouterr().out


def test_enable_is_refused_off_linux_and_macos(page: Page, capsys) -> None:
    page.monkeypatch.setattr("sys.platform", "win32")
    assert page.enable() == 1 and page.untouched()
    assert "runs Linux or macOS" in capsys.readouterr().out


def test_a_mac_opens_the_page_with_agents_and_says_what_sleep_does(page: Page, capsys) -> None:
    page.monkeypatch.setattr("sys.platform", "darwin")
    taken: list[str] = []
    page.monkeypatch.setattr(
        PublicWebLaunchd,
        "install",
        classmethod(lambda cls, label, job: taken.append(label) or bool(cls.path(label))),
    )
    page.monkeypatch.setattr(PublicWebTunnel, "enabled", classmethod(lambda cls: bool(taken)))
    assert page.enable() == 0
    assert TUNNEL_LABEL in taken
    assert SLEEP_NOTE in capsys.readouterr().out


def test_enable_wants_the_route_and_its_name(page: Page, capsys) -> None:
    assert page.enable("other.example.test") == 1
    assert f"is for {NAME}" in capsys.readouterr().out
    RemotePublicRecord.forget()
    assert page.enable() == 1
    assert "web public setup" in capsys.readouterr().out
    assert page.untouched()


# -- somebody can sign in ----------------------------------------------------------------------------


@pytest.mark.parametrize(
    ("sign_in", "said"),
    [
        (("shorty", "short"), "shorter than 12"),
        (("alice", "wrong-but-long-enough"), "cannot sign in from the internet"),
        (("nobody", PASSWORD), "cannot sign in from the internet"),
    ],
)
def test_enable_wants_an_account_the_internet_sign_in_accepts(page, capsys, sign_in, said) -> None:
    page.sign_in = sign_in
    assert page.enable() == 1 and page.untouched()
    out = capsys.readouterr().out
    assert said in out and PASSWORD not in out and "I accept" not in out


def test_enable_is_refused_when_every_account_is_barred(page: Page, capsys) -> None:
    for user in ("alice", "shorty"):
        page.store.set_denied(user, True)
    assert page.enable() == 1 and page.untouched()
    assert "no account can sign in" in capsys.readouterr().out


def test_enable_is_refused_without_accounts_or_a_readable_bar_list(page: Page, capsys) -> None:
    page.store.set_denied("shorty", True)
    page.monkeypatch.setattr(
        PublicWebStore, "denied", lambda self: (_ for _ in ()).throw(OSError("bad disk"))
    )
    assert page.enable() == 1
    assert "accounts cannot be read" in capsys.readouterr().out
    AccountsStore.default_path().unlink()
    assert page.enable() == 1 and page.untouched()
    assert "no account can sign in" in capsys.readouterr().out


def test_a_pipe_cannot_open_the_page(page: Page, capsys) -> None:
    page.terminal = False
    assert page.enable() == 1 and page.untouched()
    assert "at a terminal" in capsys.readouterr().out


# -- the notice --------------------------------------------------------------------------------------


def test_the_notice_carries_the_risk_paragraph_of_the_spec_word_for_word() -> None:
    assert RISK_PARAGRAPH in SPEC.read_text(encoding="utf-8")
    text = PublicWebFirstNotice.text(NAME, staging=False)
    for part in (RISK_PARAGRAPH, CERTIFICATE_RISK, NAME, "Full Access", "relay box", "/airgapped"):
        assert part in text


def test_the_page_stays_off_without_the_typed_phrase(page: Page, capsys) -> None:
    page.typed = "yes"
    assert page.enable() == 1 and page.untouched()
    assert RISK_PARAGRAPH in capsys.readouterr().out
    page.typed = CONFIRMATION
    assert page.enable() == 0
    capsys.readouterr()
    page.typed = "not asked again"
    assert page.enable() == 0
    assert RISK_PARAGRAPH not in capsys.readouterr().out


def test_an_acceptance_of_another_text_or_through_a_link_asks_again(tmp_path: Path) -> None:
    path = tmp_path / "accepted"
    notice = PublicWebFirstNotice(path, ask=lambda _: CONFIRMATION, is_terminal=lambda: True)
    path.write_text("accepted 0000\n")
    assert not notice.accepted() and notice.confirm(NAME, staging=True) and notice.accepted()
    assert only_its_user_reads(path)
    link = tmp_path / "link"
    link.symlink_to(path)
    assert not PublicWebFirstNotice(link).accepted()


# -- opening ----------------------------------------------------------------------------------------


@pytest.mark.parametrize("was_on", [False, True])
def test_enable_refuses_a_name_without_the_nodes_caa_record(page: Page, capsys, was_on) -> None:
    records = [
        f'{NAME}. CAA 0 issue "letsencrypt.org; validationmethods=http-01; accounturi={BASE}/acct/1"',
        f'{NAME}. CAA 0 issuewild ";"',
    ]
    authority = StandInAuthority(lambda name, token: None, time.time)
    if was_on:
        assert page.enable() == 0
        page.log.clear()
    page.certificate = PublicWebCertificate(
        page.store, authority, airgapped=lambda: "off", directory=f"{BASE}/directory"
    )
    page.certificate.read_caa = lambda name: [[]]
    capsys.readouterr()
    assert page.enable() == 1
    said = capsys.readouterr().out
    assert all(record in said for record in records)
    assert not page.log
    assert not [url for _, url in authority.log if url.endswith("/newOrder")]
    if was_on:  # a page that is on is never closed by this refusal
        assert "The page that is on stays on." in said and page.settings.read() == (NAME, True)
    else:
        assert page.untouched()


@pytest.mark.xfail(strict=True, reason="bug #7188: enable refuses without the notice")
def test_a_refused_enable_of_a_page_that_is_on_sends_the_notice_once(page: Page, capsys) -> None:
    sent: list[str] = []
    stored = [False, True]

    def send(self: PublicWebNotice, text: str) -> bool:
        sent.append(text)
        return stored.pop(0)

    assert page.enable() == 0
    page.monkeypatch.setattr(PublicWebNotice, "send", send)
    authority = StandInAuthority(lambda name, token: None, time.time)
    page.certificate = PublicWebCertificate(
        page.store, authority, airgapped=lambda: "off", directory=f"{BASE}/directory"
    )
    page.certificate.read_caa = lambda name: [[]]
    capsys.readouterr()
    assert page.enable() == 1  # the outbox does not take it: said, and tried again
    assert "could not be stored" in capsys.readouterr().out
    assert (page.enable(), page.enable()) == (1, 1)
    assert len(sent) == 2 and "missing or different" in sent[1]
    assert page.settings.read() == (NAME, True)


@pytest.mark.xfail(strict=True, reason="bug #7188: enable asks the name servers twice")
def test_enable_uses_the_answer_it_checked(page: Page) -> None:
    """The name servers answer once; the page that was on is not closed over the second question."""
    assert page.enable() == 0
    later = time.time() + 70 * 86400
    challenges = page.store.challenge_folder()
    authority = StandInAuthority(lambda name, token: (challenges / token).read_text(), lambda: later)
    page.certificate = PublicWebCertificate(
        page.store,
        authority,
        airgapped=lambda: "off",
        clock=lambda: later,
        sleep=lambda seconds: None,
        directory=f"{BASE}/directory",
    )
    answers = [[wanted(f"{BASE}/acct/1")]]

    def once(name: str) -> list:
        if not answers:
            raise PublicRouteError("no name server answered")
        return answers.pop()

    page.certificate.read_caa = once
    assert page.enable() == 0
    assert len(authority.issued) == 1 and page.settings.read() == (NAME, True)


def test_enable_opens_the_route_first_and_then_gets_the_certificate(page: Page, capsys) -> None:
    page.switch.closed_marker.write_text("closed")
    assert page.enable() == 0
    assert page.log == ["restart", "challenge", "obtain", "restart", "presents", "timer"]
    assert page.settings.read() == (NAME, True)
    assert PublicWebTunnel.unit_path().read_text() == PublicWebTunnel.render_unit(BOX)
    assert page.store.names()["project"] == NAME
    assert not page.switch.closed_marker.exists()
    assert not (page.store.pending_folder() / NAME).exists()
    out = capsys.readouterr().out
    assert f"https://{NAME}" in out and "staging" in out


def test_enable_keeps_a_certificate_that_is_not_due(page: Page) -> None:
    assert page.enable() == 0 and page.switch.disable() == 0
    page.log.clear()
    page.certificate.due_now = False
    assert page.enable() == 0
    assert "obtain" not in page.log


def test_enable_of_a_page_that_is_on_closes_it_first(page: Page) -> None:
    assert page.enable() == 0
    page.calls.clear()
    assert page.enable() == 0
    assert ["systemctl", "--user", "stop"] in [call[:3] for call in page.calls]


def test_a_domain_of_your_own_stays_your_own(page: Page) -> None:
    page.store.save_names(None, NAME)
    assert page.enable() == 0
    assert page.store.names() == {"project": None, "own": NAME}


@pytest.mark.parametrize(
    ("fail", "said"),
    [
        ("challenge", "port 80"),
        ("obtain", "the authority said no"),
        ("presents", "does not present"),
        ("timer", "renewal timer"),
    ],
)
def test_any_failure_closes_the_page_again(page: Page, capsys, fail: str, said: str) -> None:
    page.fail = fail
    assert page.enable() == 1
    assert said in capsys.readouterr().out
    assert page.closed()


def test_a_tunnel_or_web_server_that_does_not_start_closes_the_page(page: Page, capsys) -> None:
    page.failing.add("restart")
    assert page.enable() == 1 and page.closed()
    assert "tunnel could not be started" in capsys.readouterr().out
    page.failing.clear()
    page.restart_works = False
    assert page.enable() == 1 and page.closed()
    assert "web server could not be restarted" in capsys.readouterr().out


def test_an_interrupted_enable_closes_the_page(page: Page) -> None:
    page.fail = "interrupt"
    with pytest.raises(KeyboardInterrupt):
        page.enable()
    assert page.closed()


def test_the_enable_command_reaches_the_code(monkeypatch) -> None:
    seen: list[tuple[str | None, bool]] = []
    monkeypatch.setattr(
        PublicWebEnable, "enable", lambda self, name, *, staging: seen.append((name, staging)) or 0
    )
    parser = DreamferenceCLIController.build_parser()
    for words in ([], ["--name", NAME, "--staging"]):
        args = parser.parse_args(["web", "public", "enable", *words])
        assert DreamferenceCLIController._web_public(args) == 0
    assert seen == [(None, False), (NAME, True)]


# -- the real probes, on a loopback listener ----------------------------------------------------------


class Listener:
    """Reads one PROXY header with the route's secret per connection, then answers."""

    def __init__(self, answer) -> None:
        self.server = socket.create_server(("127.0.0.1", 0))
        self.port = self.server.getsockname()[1]
        self.headers: list[bytes] = []
        self.answer = answer
        threading.Thread(target=self._serve, daemon=True).start()

    def _serve(self) -> None:
        while True:
            try:
                peer, _ = self.server.accept()
            except OSError:
                return
            with peer:
                try:
                    peer.settimeout(2)
                    head = peer.recv(16, socket.MSG_WAITALL)
                    self.headers.append(head + peer.recv(int.from_bytes(head[14:16], "big")))
                    self.answer(peer)
                except (OSError, ssl.SSLError):
                    continue


@pytest.fixture
def probes(tmp_path: Path, monkeypatch):
    if not Path("/proc/self/net/tcp").exists():
        pytest.skip("the owner of a port is read from Linux's /proc")
    monkeypatch.setenv("HOME", str(tmp_path))
    monkeypatch.setattr(service_module, "READY_WAIT_S", 0.0)
    monkeypatch.setattr(RemotePublicRoute, "read_route_secret", classmethod(lambda cls: "ab" * 32))
    monkeypatch.setattr(PublicWebService, "main_pid", classmethod(lambda cls: os.getpid()))
    made: list[Listener] = []

    def listen(answer, port_name: str) -> Listener:
        made.append(Listener(answer))
        monkeypatch.setattr(service_module, port_name, made[-1].port)
        return made[-1]

    yield listen
    for listener in made:
        listener.server.close()


def test_the_tls_probe_accepts_only_the_kept_certificate(probes, tmp_path: Path) -> None:
    pem = serving_pem()
    held = tmp_path / "held.pem"
    held.write_bytes(pem)
    context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    context.load_cert_chain(held)
    listener = probes(
        lambda peer: context.wrap_socket(peer, server_side=True).close(), "NODE_PUBLIC_PORT"
    )
    assert PublicWebService.presents(NAME, pem)
    assert listener.headers[0].endswith(b"ab" * 32)
    assert not PublicWebService.presents(NAME, serving_pem())
    assert not PublicWebService.presents(NAME, b"no certificate")


def test_the_port_80_probe_wants_the_fresh_answer(probes, tmp_path: Path) -> None:
    store = PublicWebStore(tmp_path / "web-public")
    requests: list[bytes] = []

    def answer(peer: socket.socket) -> None:
        requests.append(peer.recv(4096))
        token = requests[-1].split(b" ")[1].rpartition(b"/")[2].decode()
        body = (store.challenge_folder() / token).read_bytes()
        peer.sendall(b"HTTP/1.1 200 OK\r\n\r\n" + body)

    probes(answer, "NODE_HTTP_PORT")
    assert PublicWebService.answers_challenge(NAME, store)
    assert f"Host: {NAME}".encode() in requests[0]
    assert list(store.challenge_folder().iterdir()) == []
    probes(lambda peer: peer.sendall(b"HTTP/1.1 200 OK\r\n\r\nother"), "NODE_HTTP_PORT")
    assert not PublicWebService.answers_challenge(NAME, store)


def test_a_port_of_another_program_never_gets_the_secret(probes, monkeypatch) -> None:
    listener = probes(lambda peer: None, "NODE_PUBLIC_PORT")
    monkeypatch.setattr(PublicWebService, "main_pid", classmethod(lambda cls: os.getppid()))
    assert not PublicWebService.presents(NAME, serving_pem())
    monkeypatch.setattr(PublicWebService, "main_pid", classmethod(lambda cls: 0))
    assert not PublicWebService.presents(NAME, serving_pem())
    assert all(b"ab" * 32 not in header for header in listener.headers)


def test_no_probe_without_a_route_secret(probes, monkeypatch) -> None:
    listener = probes(lambda peer: None, "NODE_PUBLIC_PORT")
    monkeypatch.setattr(RemotePublicRoute, "read_route_secret", classmethod(lambda cls: None))
    assert not PublicWebService.presents(NAME, serving_pem())
    assert listener.headers == []


@pytest.mark.usefixtures("systemd_page")
def test_the_main_process_is_the_units(monkeypatch) -> None:
    for text, pid in ((b"812\n".decode(), 812), ("0\n", 0), ("", 0), (None, 0)):
        monkeypatch.setattr(
            PublicWebService, "_run", staticmethod(lambda argv, timeout, text=text: text)
        )
        assert PublicWebService.main_pid() == pid
