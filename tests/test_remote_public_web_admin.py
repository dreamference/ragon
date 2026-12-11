"""`ragon-admin web public enable|status|renew` (PUBLIC_WEB row PW3 wiring).

A stand-in authority, a fake `systemctl`, a fake monitor and a fake clock, and loopback sockets.
"""

import contextlib
import ipaddress
import socket
import socketserver
import stat
import subprocess
import threading
import time
from pathlib import Path

import pytest

from dreamference.audit.egress_audit import EgressAudit
from dreamference.cli.dreamference_cli_controller import DreamferenceCLIController
from dreamference.config.file_lock import FileLock
from dreamference.remote.remote_public_route import RemotePublicRoute
from dreamference.remote.remote_public_route_error import PublicRouteError
from dreamference.remote.remote_public_web_admin import PublicWebAdmin
from dreamference.remote.remote_public_web_notice import PublicWebNotice
from dreamference.remote.remote_public_web_responder import ChallengeResponder
from dreamference.remote.remote_public_web_rules import DAY_S
from dreamference.remote.remote_public_web_settings import PublicWebSettings
from dreamference.remote.remote_public_web_timer import (
    ALERT_UNIT,
    SERVICE_UNIT,
    TIMER_UNIT,
    PublicWebTimer,
)
from tests.test_remote_public_web_certificate import NAME, Rig


class FakeTimer(PublicWebTimer):
    installs = 0
    works = True

    @classmethod
    def install(cls) -> bool:
        cls.installs += 1
        return cls.works

    @classmethod
    def state(cls) -> str:
        return "active"


class FakeNotice(PublicWebNotice):
    def __init__(self) -> None:
        self.sent: list[str] = []
        self.works = True

    def send(self, text: str) -> bool:
        if self.works:
            self.sent.append(text)
        return self.works


LOOPBACK = str(ipaddress.IPv4Address(0x7F000001))
CLIENT = str(ipaddress.IPv4Address(0xCB007109))
_V2 = b"\r\n\r\n\x00\r\nQUIT\n"


class Listener:
    """A loopback server on its own thread; `behave(conn)` is the whole protocol of one connection."""

    def __init__(self, behave) -> None:
        self.sock = socket.socket()
        self.sock.bind((LOOPBACK, 0))
        self.sock.listen()
        self.sock.settimeout(0.2)
        self.port = int(self.sock.getsockname()[1])
        self.behave, self.stopped = behave, threading.Event()
        self.thread = threading.Thread(target=self._run, daemon=True)

    def _run(self) -> None:
        while not self.stopped.is_set():
            try:
                conn, _ = self.sock.accept()
            except OSError:
                continue
            with contextlib.suppress(OSError), conn:
                self.behave(conn)

    def __enter__(self) -> "Listener":
        self.thread.start()
        return self

    def __exit__(self, *_: object) -> None:
        self.stopped.set()
        self.thread.join(timeout=5)
        self.sock.close()


def _read_request(conn: socket.socket, *, proxy: bool = True) -> bytes:
    conn.settimeout(2)
    data = b""
    while len(data) < 16 or len(data) < 16 + int.from_bytes(data[14:16], "big"):
        chunk = conn.recv(1024)
        if not chunk:
            break
        data += chunk
    assert data.startswith(_V2), "the staging service is only ever spoken to through PROXY v2"
    data = data[16 + int.from_bytes(data[14:16], "big") :]
    while b"\r\n\r\n" not in data and (chunk := conn.recv(1024)):
        data += chunk
    return data


def staging_service(folder: Path):
    """The staging `ragon web serve` responder's protocol: PROXY v2, then GET of a challenge file."""

    def behave(conn: socket.socket) -> None:
        request = _read_request(conn, proxy=True)
        path = request.split(b" ", 2)[1].decode()
        name = path.rsplit("/", 1)[-1]
        target = folder / name
        if (
            path.startswith("/.well-known/acme-challenge/")
            and name.replace("-", "").replace("_", "").isalnum()
            and target.is_file()
        ):
            body = target.read_bytes()
            conn.sendall(b"HTTP/1.1 200 OK\r\nContent-Length: %d\r\n\r\n" % len(body) + body)
        else:
            conn.sendall(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n")

    return Listener(behave)


def free_port() -> int:
    with socket.socket() as probe:
        probe.bind((LOOPBACK, 0))
        return int(probe.getsockname()[1])


def proxied_get(
    port: int, path: str, *, method: str = "GET", proxy: bool = True
) -> tuple[int, bytes]:
    """One request over a real loopback socket, with the box's PROXY v2 header first (or without it)."""
    head = RemotePublicRoute.proxy_v2((CLIENT, 40000), (LOOPBACK, port)) if proxy else b""
    with socket.create_connection((LOOPBACK, port), timeout=5) as sock:
        sock.settimeout(5)
        sock.sendall(
            head + f"{method} {path} HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n".encode()
        )
        data = b""
        try:
            while chunk := sock.recv(4096):
                data += chunk
        except OSError:
            pass
    if not data:
        return 0, b""
    status = int(data.split(b" ", 2)[1])
    return status, data.split(b"\r\n\r\n", 1)[-1]


class Setup:
    def __init__(self, tmp_path: Path) -> None:
        self.rig = Rig(tmp_path)
        self.settings = PublicWebSettings(tmp_path / "web-public.toml")
        self.notice = FakeNotice()
        FakeTimer.installs, FakeTimer.works = 0, True
        self.admin = PublicWebAdmin(self.rig.certificate, self.settings, self.notice, FakeTimer)
        self.admin.responder_port = free_port()
        self.over_loopback = False
        self.fetched: list[str] = []
        plain_fetch = self.rig.fetch

        def fetch(name: str, token: str) -> str | None:
            if not self.over_loopback:
                return plain_fetch(name, token)
            status, body = proxied_get(
                self.admin.responder_port, f"/.well-known/acme-challenge/{token}"
            )
            if status != 200:
                return None
            self.fetched.append(body.decode())
            return body.decode()

        self.rig.authority.fetch = fetch


@pytest.fixture
def setup(tmp_path: Path) -> Setup:
    return Setup(tmp_path)


# -- enable ---------------------------------------------------------------------------------------


def test_enable_staging_gets_the_staging_certificate_then_records_the_setting(
    setup: Setup, capsys
) -> None:
    assert setup.admin.enable(NAME, staging=True) == 0
    assert setup.settings.read() == (NAME, True)
    assert setup.rig.store.serving(NAME, staging=True) is not None
    assert setup.rig.store.serving(NAME, staging=False) is None, (
        "no production certificate was asked for"
    )
    assert FakeTimer.installs == 1
    text = setup.settings.path.read_text()
    assert text == f'enabled = true\nname = "{NAME}"\nstaging = true\n'
    assert stat.S_IMODE(setup.settings.path.stat().st_mode) == 0o600
    out = capsys.readouterr().out
    assert "staging certificate" in out and "401" in out


def test_first_enable_answers_the_challenge_over_loopback_and_closes_the_responder(
    setup: Setup,
) -> None:
    # Clean node: no setting, no certificate. The authority stand-in fetches the answer over a real
    # loopback socket, so only a responder started by `enable` itself can satisfy it.
    setup.over_loopback = True
    assert not setup.settings.path.exists()
    assert setup.admin.enable(NAME, staging=True) == 0
    assert len(setup.fetched) == 1 and setup.fetched[0]
    with pytest.raises(OSError):
        socket.create_connection((LOOPBACK, setup.admin.responder_port), timeout=1)


def test_a_failed_issuance_closes_the_responder_and_leaves_the_page_off(setup: Setup) -> None:
    setup.over_loopback = True
    setup.rig.authority.knobs.fail_new_order = True
    original = setup.rig.certificate.obtain
    during: list[int] = []

    def spy(*args, **kwargs):
        during.append(proxied_get(setup.admin.responder_port, "/x")[0])
        return original(*args, **kwargs)

    setup.rig.certificate.obtain = spy  # type: ignore[method-assign]
    assert setup.admin.enable(NAME, staging=True) == 1
    assert during == [404], "the responder was answering while the attempt ran"
    assert not setup.settings.path.exists()
    with pytest.raises(OSError):
        socket.create_connection((LOOPBACK, setup.admin.responder_port), timeout=1)


def test_air_gap_closed_during_issuance_withholds_the_start_permission(setup: Setup) -> None:
    obtain = setup.rig.certificate.obtain

    def close_after_issuance(*args, **kwargs):
        issued = obtain(*args, **kwargs)
        setup.rig.airgap = "on"
        return issued

    setup.rig.certificate.obtain = close_after_issuance
    assert setup.admin.enable(NAME, staging=True) == 1
    assert setup.settings.read() is None
    assert not setup.settings.path.with_suffix(".resume").exists()


def test_on_or_unreadable_air_gap_never_binds_the_port(setup: Setup, capsys, monkeypatch) -> None:
    bound: list[int] = []
    real = socketserver.TCPServer.server_bind

    def spy(server):
        bound.append(1)
        real(server)

    monkeypatch.setattr(socketserver.TCPServer, "server_bind", spy)
    setup.rig.airgap = "on"
    assert setup.admin.enable(NAME, staging=True) == 1

    def unreadable() -> str:
        raise OSError("no")

    setup.rig.certificate.airgapped = unreadable
    assert setup.admin.enable(NAME, staging=True) == 1
    assert bound == [] and setup.rig.authority.log == []
    assert not setup.settings.path.exists()
    assert "air-gap level cannot be read" in capsys.readouterr().out


def test_an_insecure_challenge_folder_is_refused_before_binding(setup: Setup, monkeypatch) -> None:
    folder = setup.rig.store.challenge_folder()
    setup.rig.store.prepare(NAME, staging=True)
    folder.chmod(0o755)
    bound = []
    monkeypatch.setattr(socketserver.TCPServer, "server_bind", lambda _: bound.append(True))
    assert setup.admin.enable(NAME, staging=True) == 1
    assert bound == []
    assert setup.rig.authority.log == []


def test_the_responder_answers_only_the_challenge_and_only_on_loopback(setup: Setup) -> None:
    folder = setup.rig.store.challenge_folder()
    folder.mkdir(parents=True, exist_ok=True)
    (folder / "tok_1").write_text("answer")
    with ChallengeResponder(folder, 0) as responder:
        port = responder.port
        assert proxied_get(port, "/.well-known/acme-challenge/tok_1") == (200, b"answer")
        assert proxied_get(port, "/.well-known/acme-challenge/tok_1", method="HEAD")[0] == 200
        for path in ("/", "/.well-known/acme-challenge/nope", "/.well-known/acme-challenge/../x"):
            assert proxied_get(port, path)[0] == 404, path
        assert proxied_get(port, "/", method="POST")[0] == 405
        assert responder._server.server_address[0] == LOOPBACK  # type: ignore[union-attr]
        # PW-10: no PROXY header, no answer, not even for a good token.
        assert proxied_get(port, "/.well-known/acme-challenge/tok_1", proxy=False) == (0, b"")


def test_a_bad_proxy_header_is_closed_unanswered(setup: Setup) -> None:
    folder = setup.rig.store.challenge_folder()
    folder.mkdir(parents=True, exist_ok=True)
    with ChallengeResponder(folder, 0) as responder:
        good = RemotePublicRoute.proxy_v2((CLIENT, 1), (LOOPBACK, 80))
        for head in (
            b"\x00" * 16,
            good[:12] + b"\x20" + good[13:],
            good[:15] + b"\x01" + good[16:],
        ):
            with socket.create_connection((LOOPBACK, responder.port), timeout=5) as sock:
                sock.settimeout(5)
                sock.sendall(head + b"GET / HTTP/1.1\r\n\r\n")
                assert sock.recv(100) == b""


def test_the_responder_bounds_connections_and_deadlines_and_closes_sockets_on_exit(
    setup: Setup,
) -> None:
    folder = setup.rig.store.challenge_folder()
    folder.mkdir(parents=True, exist_ok=True)
    with contextlib.ExitStack() as sockets:
        with ChallengeResponder(folder, 0) as responder:

            def connect() -> socket.socket:
                return sockets.enter_context(
                    socket.create_connection((LOOPBACK, responder.port), timeout=5)
                )

            idle = [connect() for _ in range(16)]
            excess = connect()
            assert excess.recv(10) == b"", "a seventeenth idle connection is closed at accept"
            for sock in idle:
                sock.settimeout(13)
                assert sock.recv(10) == b"", "a silent connection is closed by the request deadline"
            assert proxied_get(responder.port, "/")[0] == 404
            stuck = connect()
            stuck.sendall(_V2)
        stuck.settimeout(2)
        with contextlib.suppress(ConnectionResetError):
            assert stuck.recv(10) == b"", "leaving the context closes accepted connections"


def test_a_port_held_by_the_nodes_own_responder_is_reused_and_any_other_holder_refused(
    setup: Setup, capsys
) -> None:
    setup.rig.store.prepare(NAME, staging=True)  # what the earlier staging enable left behind
    folder = setup.rig.store.challenge_folder()
    setup.settings.write(NAME, staging=True)
    permit = setup.settings.path.with_suffix(".resume")
    with staging_service(folder) as owner, permit.open("r+b", buffering=0) as active:
        FileLock.lock(active)
        active.truncate(0)  # the staging service spent its start permission before binding
        setup.admin.responder_port = owner.port
        setup.over_loopback = True
        assert setup.admin.enable(NAME, staging=False) == 0
        assert len(setup.fetched) == 1
        assert owner.thread.is_alive(), "the existing service was left running"
        assert list(folder.iterdir()) == [] or all(len(p.name) != 32 for p in folder.iterdir())
        assert active.read() == b"", "a live upgrade must leave the permission spent"
        assert setup.settings.read() == (NAME, False)
    assert setup.settings.read() is None, "a service exiting without clean shutdown stays off"
    calls = len(setup.rig.authority.log)
    # A stranger that answers 200 to anything, with the wrong body, is refused: nothing is issued.
    answered = threading.Event()

    def wrong(conn: socket.socket) -> None:
        _read_request(conn)
        conn.sendall(b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nwrong")
        answered.set()

    with Listener(wrong) as stranger:
        setup.admin.responder_port = stranger.port
        assert setup.admin.enable(NAME, staging=False) == 1
    assert answered.is_set()
    assert len(setup.rig.authority.log) == calls
    assert "cannot listen" in capsys.readouterr().out


def test_a_holder_that_dribbles_its_answer_is_cut_by_one_total_deadline(setup: Setup) -> None:
    setup.rig.store.prepare(NAME, staging=True)
    setup.rig.store.challenge_folder().mkdir(exist_ok=True)
    sent = threading.Event()

    def dribble(conn: socket.socket) -> None:
        _read_request(conn)
        conn.sendall(b"HTTP/1.1 200 OK\r\n")
        sent.set()
        for _ in range(40):
            conn.sendall(b"x")
            time.sleep(0.2)

    with Listener(dribble) as holder:
        setup.admin.responder_port = holder.port
        started = time.monotonic()
        assert setup.admin.enable(NAME, staging=False) == 1
        assert sent.is_set(), "the holder received the ownership probe"
        assert time.monotonic() - started < 5, "the whole answer is bounded"
    assert setup.rig.authority.log == []


def test_a_taken_port_refuses_the_enable_instead_of_skipping_the_responder(
    setup: Setup, capsys
) -> None:
    with socket.socket() as held:
        held.bind((LOOPBACK, 0))
        held.listen()
        setup.admin.responder_port = held.getsockname()[1]
        assert setup.admin.enable(NAME, staging=True) == 1
    assert not setup.settings.path.exists() and setup.rig.authority.log == []
    assert "cannot listen" in capsys.readouterr().out


def test_enable_production_uses_the_production_folder(setup: Setup) -> None:
    assert setup.admin.enable(NAME, staging=False) == 0
    assert setup.settings.read() == (NAME, False)
    assert setup.rig.store.serving(NAME, staging=False) is not None


def test_a_refused_or_failed_enable_leaves_the_page_off(setup: Setup, capsys) -> None:
    setup.rig.airgap = "on"
    assert setup.admin.enable(NAME, staging=True) == 1
    assert not setup.settings.path.exists() and FakeTimer.installs == 0
    assert "airgapped" in capsys.readouterr().out
    setup.rig.airgap = "off"
    setup.rig.authority.knobs.fail_new_order = True
    assert setup.admin.enable(NAME, staging=True) == 1
    assert not setup.settings.path.exists()
    assert setup.rig.store.serving(NAME, staging=True) is None


def test_a_bad_name_is_refused_before_anything_is_asked(setup: Setup) -> None:
    for bad in ("", "Alice.example.org", "10.0.0.1", "a b.example.org", "../x"):
        assert setup.admin.enable(bad, staging=True) == 2, bad
    assert not setup.settings.path.exists() and setup.rig.authority.log == []


def test_enable_reports_a_timer_that_did_not_start(setup: Setup, capsys) -> None:
    FakeTimer.works = False
    assert setup.admin.enable(NAME, staging=True) == 1
    assert "NOT installed" in capsys.readouterr().out


# -- the setting ------------------------------------------------------------------------------------


def test_the_setting_is_read_strictly(tmp_path: Path) -> None:
    settings = PublicWebSettings(tmp_path / "s.toml")
    assert settings.read() is None, "no file is off"
    settings.write(NAME, staging=False, enabled=False)
    assert settings.read() is None
    for bad in (
        "enabled = true\n",
        'enabled = true\nname = "Bad.Name"\n',
        "enabled = true\nname = 1\n",
        'enabled = true\nname = "a.example.org"\nstaging = "yes"\n',
        "not toml [",
    ):
        settings.path.write_text(bad)
        with pytest.raises(PublicRouteError):
            settings.read()
    link = tmp_path / "link.toml"
    link.symlink_to(settings.path)
    with pytest.raises(PublicRouteError):
        PublicWebSettings(link).read()
    with pytest.raises(PublicRouteError):
        settings.write("not a name", staging=False)


def test_stale_settings_cannot_authorize_renewal_until_explicit_enable(setup: Setup) -> None:
    setup.settings.write(NAME, staging=True)
    permit = setup.settings.path.with_suffix(".resume")
    permit.write_bytes(b"")  # a stopped process consumed the previous permission
    assert setup.settings.read() is None
    assert setup.admin.renew() == 0
    assert setup.rig.authority.log == []
    assert setup.admin.enable(NAME, staging=True) == 0
    assert permit.read_bytes() == b"1"
    assert setup.settings.read() == (NAME, True)


def test_an_untrusted_permission_is_never_followed_or_replaced(
    setup: Setup, tmp_path: Path
) -> None:
    target = tmp_path / "unrelated"
    target.write_bytes(b"untouched")
    setup.settings.path.with_suffix(".resume").symlink_to(target)
    assert setup.admin.enable(NAME, staging=True) == 1
    assert target.read_bytes() == b"untouched"
    assert setup.settings.read() is None


def test_a_setting_writable_by_others_never_authorizes_renewal(setup: Setup) -> None:
    setup.settings.write(NAME, staging=True)
    setup.settings.path.chmod(0o666)
    assert setup.admin.renew() == 0
    assert setup.rig.authority.log == []
    with pytest.raises(PublicRouteError):
        setup.settings.read()


def test_status_says_off_when_the_setting_is_unusable(setup: Setup, capsys) -> None:
    setup.settings.path.write_text("not toml [")
    assert setup.admin.status() == 0
    assert "off" in capsys.readouterr().out
    assert setup.admin.renew() == 0, "the timer does nothing for a page that is off"
    assert setup.rig.authority.log == []


# -- status -----------------------------------------------------------------------------------------


def test_status_when_off(setup: Setup, capsys) -> None:
    assert setup.admin.status() == 0
    assert "page is off" in capsys.readouterr().out


def test_status_puts_expired_first(setup: Setup, capsys) -> None:
    setup.admin.enable(NAME, staging=True)
    capsys.readouterr()
    setup.admin.status()
    first = capsys.readouterr().out.splitlines()
    assert first[0].startswith(f"certificate for {NAME}: valid")
    assert any("renewal timer: active" in line for line in first)
    setup.rig.authority.knobs.fail_new_order = True
    setup.rig.now += 91 * DAY_S
    setup.admin.renew()
    capsys.readouterr()
    setup.admin.status()
    assert capsys.readouterr().out.splitlines()[0].startswith("EXPIRED")


# -- renew and the notice channel --------------------------------------------------------------------


def expired(setup: Setup) -> None:
    setup.admin.enable(NAME, staging=True)
    setup.rig.authority.knobs.fail_new_order = True
    setup.rig.now += 91 * DAY_S


def test_renew_keeps_a_certificate_that_is_not_due_and_renews_one_that_is(
    setup: Setup, capsys
) -> None:
    setup.admin.enable(NAME, staging=True)
    before = setup.rig.store.serving(NAME, staging=True)
    assert setup.admin.renew() == 0 and setup.rig.store.serving(NAME, staging=True) == before
    setup.rig.now += 70 * DAY_S
    assert setup.admin.renew() == 0
    assert setup.rig.store.serving(NAME, staging=True) != before
    assert "renewed" in capsys.readouterr().out
    assert setup.notice.sent == []


def test_a_failing_renewal_exits_nonzero_so_the_alert_unit_runs(setup: Setup) -> None:
    setup.admin.enable(NAME, staging=True)
    setup.rig.authority.knobs.fail_new_order = True
    setup.rig.now += 70 * DAY_S
    assert setup.admin.renew() == 1
    assert setup.notice.sent == [], "20 days left: a warning, no notice"


def test_the_expiry_notice_goes_once_then_daily_until_a_valid_certificate(setup: Setup) -> None:
    expired(setup)
    assert setup.admin.renew() == 1
    assert len(setup.notice.sent) == 1 and NAME in setup.notice.sent[0]
    for _ in range(3):  # the timer runs every six hours: nothing more within the day
        setup.rig.now += 6 * 3600
        setup.admin.renew()
    assert len(setup.notice.sent) == 1
    setup.rig.now += DAY_S
    setup.admin.renew()
    assert len(setup.notice.sent) == 2, "the next day's notice"
    setup.rig.authority.knobs.fail_new_order = False
    assert setup.admin.renew() == 0, "a valid certificate is in use again"
    setup.rig.now += 5 * DAY_S
    setup.admin.renew()
    assert len(setup.notice.sent) == 2, "and the notices stop"


def test_a_notice_that_could_not_be_stored_is_not_recorded_and_retried(
    setup: Setup, capsys
) -> None:
    expired(setup)
    setup.notice.works = False
    assert setup.admin.renew() == 1
    assert "could not be stored" in capsys.readouterr().out
    setup.notice.works = True
    setup.admin.renew()
    assert len(setup.notice.sent) == 1, "sent at the next run, not lost"


def test_at_the_air_gap_nothing_reaches_the_authority_but_the_local_notice_still_goes(
    setup: Setup,
) -> None:
    expired(setup)
    setup.rig.airgap = "on"
    calls = len(setup.rig.authority.log)
    assert setup.admin.renew() == 0, "a refusal at the air-gap is expected, not a failure"
    assert len(setup.rig.authority.log) == calls
    assert len(setup.notice.sent) == 1


def test_the_certificate_state_survives_a_notice_record_failure(
    setup: Setup, capsys, monkeypatch
) -> None:
    expired(setup)

    def refuse(*_args, **_kwargs) -> None:
        raise PublicRouteError("read-only")

    monkeypatch.setattr(setup.rig.certificate, "notice_sent", refuse)
    assert setup.admin.renew() == 1
    assert "could not be recorded" in capsys.readouterr().out


# -- the notice channel's call -------------------------------------------------------------------------


def test_the_notice_channel_calls_the_monitor_and_trusts_only_its_exit_status(
    tmp_path: Path,
) -> None:
    monitor = tmp_path / "ragon-node-monitor"
    monitor.write_text("#!/bin/sh\n")
    calls: list[list[str]] = []
    code = [0]

    def run(argv, **_kwargs):
        calls.append(argv)
        return subprocess.CompletedProcess(argv, code[0], "", "")

    channel = PublicWebNotice(monitor, run)
    assert channel.send("x" * 1000)
    assert calls[0][:3] == [str(monitor), "notice-add", "--text"] and len(calls[0][3]) == 400
    code[0] = 1
    assert not channel.send("y")

    def boom(*_a, **_k):
        raise OSError("gone")

    assert not PublicWebNotice(monitor, boom).send("y")
    assert not PublicWebNotice(tmp_path / "missing", run).send("y"), (
        "no monitor: not recorded as sent"
    )


# -- the timer ----------------------------------------------------------------------------------------


def test_the_timer_units_run_the_renewal_and_alert_on_failure(tmp_path: Path, monkeypatch) -> None:
    monkeypatch.setenv("HOME", str(tmp_path))
    units = PublicWebTimer.units()
    service = units[SERVICE_UNIT]
    assert "ExecStart=%h/.local/bin/ragon-admin web public renew" in service
    assert f"OnFailure={ALERT_UNIT}" in service
    timer = units[TIMER_UNIT]
    assert "OnCalendar=*-*-* 00/6:41:00 UTC" in timer and "Persistent=true" in timer
    calls: list[list[str]] = []

    def run(argv):
        calls.append(argv)
        return subprocess.CompletedProcess(argv, 0, "active\n", "")

    monkeypatch.setattr(PublicWebTimer, "_run", staticmethod(run))
    assert PublicWebTimer.install()
    folder = tmp_path / ".config" / "systemd" / "user"
    assert sorted(path.name for path in folder.iterdir()) == sorted(units)
    assert ["systemctl", "--user", "enable", "--now", TIMER_UNIT] in calls
    assert PublicWebTimer.state() == "active"
    monkeypatch.setattr(
        PublicWebTimer,
        "_run",
        staticmethod(lambda argv: subprocess.CompletedProcess(argv, 1, "", "")),
    )
    assert not PublicWebTimer.install()


# -- the egress audit's declared exception (PW-27) ----------------------------------------------------------


def test_the_acme_exchange_is_declared_only_while_the_page_is_on(
    tmp_path: Path, monkeypatch
) -> None:
    monkeypatch.setenv("HOME", str(tmp_path))
    assert EgressAudit._public_web_exceptions() == []
    settings = PublicWebSettings()
    settings.write(NAME, staging=False)
    (line,) = EgressAudit._public_web_exceptions()
    assert (
        NAME in line
        and "Let's Encrypt" in line
        and "/airgapped on" in line
        and "staging" not in line
    )
    settings.write(NAME, staging=True)
    assert "staging" in EgressAudit._public_web_exceptions()[0]
    settings.write(NAME, staging=True, enabled=False)
    assert EgressAudit._public_web_exceptions() == []
    settings.path.write_text("not toml [")
    assert EgressAudit._public_web_exceptions() == [], "nothing is claimed that cannot be checked"


def test_declared_exceptions_include_the_page(tmp_path: Path, monkeypatch) -> None:
    monkeypatch.setenv("HOME", str(tmp_path))
    monkeypatch.setenv("CODEX_HOME", str(tmp_path / "codex"))
    monkeypatch.setattr(
        "dreamference.audit.egress_audit.shutil.which", lambda name: "/usr/bin/" + name
    )
    monkeypatch.setattr(
        "dreamference.audit.egress_audit.subprocess.run",
        lambda command, **_kw: subprocess.CompletedProcess(command, 1),
    )
    monkeypatch.setattr(EgressAudit, "SYSTEMD_SYSTEM_DIR", "/nonexistent/a")
    monkeypatch.setattr(EgressAudit, "SYSTEMD_RUNTIME_DIR", "/nonexistent/b")
    assert EgressAudit.declared_exceptions() == []
    PublicWebSettings().write(NAME, staging=False)
    assert len(EgressAudit.declared_exceptions()) == 1


# -- the command line -----------------------------------------------------------------------------------


def test_the_commands_parse_and_the_old_web_command_is_unchanged() -> None:
    parse = DreamferenceCLIController.build_parser().parse_args
    enable = parse(["web", "public", "enable", "--name", NAME, "--staging"])
    assert (enable.web_command, enable.public_command, enable.name, enable.staging) == (
        "public",
        "enable",
        NAME,
        True,
    )
    assert parse(["web", "public", "status"]).public_command == "status"
    assert parse(["web", "public", "renew"]).public_command == "renew"
    plain = parse(["web", "--port", "9000"])
    assert plain.port == 9000 and plain.web_command is None
    with pytest.raises(SystemExit):
        parse(["web", "public", "enable"])
