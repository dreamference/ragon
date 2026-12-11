"""The public route's follow-up (PUBLIC_WEB PW1).

CLI wiring, the redeploy that keeps the route, the box log's seven days, the tunnel unit's forwards and
a node listener that reads the PROXY header.

Stand-ins only: the SSH seam is replaced, `logrotate -d` (when installed) only parses, the listener is a
loopback socket in the test. Real haproxy, real rsyslog and a real box stay later rows.
"""

import contextlib
import io
import json
import os
import shutil
import socket
import subprocess
import tarfile
import threading
from pathlib import Path

import pytest

from dreamference.cli.dreamference_cli_controller import main
from dreamference.remote import (
    RemoteAccess,
    RemoteBox,
    RemotePublicRoute,
    RemoteSettings,
    RemoteTunnel,
)
from dreamference.remote.remote_box import HAPROXY_CONFIG
from dreamference.remote.remote_public_record import RemotePublicRecord
from dreamference.remote.remote_public_route import (
    BOX_LOG_FILE,
    LOGROTATE_FILE,
    NODE_HTTP_PORT,
    NODE_PUBLIC_PORT,
    PREVIOUS_SUFFIX,
    PUBLIC_HTTP_TUNNEL_PORT,
    PUBLIC_READY_MARK,
    PUBLIC_REMOVED_MARK,
    PUBLIC_TUNNEL_PORT,
    ROUTE_MARK,
    RSYSLOG_DROP_IN,
)
from dreamference.remote.remote_public_route_error import PublicRouteError
from dreamference.remote.remote_public_route_record import PublicRouteRecord
from dreamference.remote.remote_settings import BOX_RELAY_DIR, BOX_TUNNEL_USER

BOX = "relay.example.org"
PUBLIC = "home.example.net"
KEY = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIGolden0000000000000000000000000000000000000"
GOLDEN = Path(__file__).parent / "golden" / "public_route"


def _golden(name: str, text: str) -> None:
    path = GOLDEN / name
    if os.environ.get("RAGON_UPDATE_GOLDEN"):
        path.write_text(text)
    assert text == path.read_text(), f"{name} differs from its golden file"


def _done(argv, out="", code=0, err=""):
    return subprocess.CompletedProcess(argv, code, out, err)


def _seam(monkeypatch, out=PUBLIC_READY_MARK):
    calls = []

    def fake(cls, argv, input_bytes=None, timeout=600):
        calls.append((argv, input_bytes))
        return _done(argv, out="" if len(calls) == 1 else out)

    monkeypatch.setattr(RemoteBox, "_run", classmethod(fake))
    return calls


def _archive(data: bytes) -> dict[str, str]:
    """The staged archive's files by name."""
    with tarfile.open(fileobj=io.BytesIO(data)) as archive:
        return {
            member.name: archive.extractfile(member).read().decode()
            for member in archive.getmembers()
            if member.isfile()
        }


def _remembered_box(monkeypatch):
    """A node whose `remote setup` ran for BOX (HOME is the test's own)."""
    RemoteSettings.write({"dns_name": BOX, "ssh": "relay-alias"})


# -- the box log's seven days ----------------------------------------------------------------------------


def test_the_log_rules_match_their_golden_files():
    _golden("rsyslog.conf", RemotePublicRoute.rsyslog_config())
    _golden("logrotate.conf", RemotePublicRoute.logrotate_config())
    _golden(
        "setup-no-box-log.sh", RemotePublicRoute.setup_script("/tmp/ragon-stage-x", box_log=False)
    )


def test_the_logrotate_rule_keeps_the_log_for_seven_days_and_no_longer():
    text = RemotePublicRoute.logrotate_config()
    assert "daily" in text and "rotate 6" in text and "maxage 7" in text and BOX_LOG_FILE in text
    assert "compress" in text and "create 0640" in text
    assert "ifempty" in text and "notifempty" not in text  # a quiet day still rotates (PW-48)


@pytest.mark.skipif(shutil.which("logrotate") is None, reason="logrotate is not installed")
def test_logrotate_parses_the_rule(tmp_path):
    rule = tmp_path / "rule"
    rule.write_text(
        RemotePublicRoute.logrotate_config().replace(BOX_LOG_FILE, str(tmp_path / "h.log"))
    )
    rule.chmod(0o644)
    done = subprocess.run(
        ["logrotate", "-d", "-s", str(tmp_path / "state"), str(rule)],
        capture_output=True,
        text=True,
        check=False,
    )
    assert "6 rotations" in done.stdout + done.stderr, done.stderr


def test_the_rsyslog_rule_takes_haproxy_lines_to_their_own_file_and_stops():
    text = RemotePublicRoute.rsyslog_config()
    assert '$programname == "haproxy"' in text and BOX_LOG_FILE in text
    assert text.index("omfile") < text.index("stop")
    assert "48-" in RSYSLOG_DROP_IN  # read before the distribution's own 49-haproxy rule


def test_setup_installs_the_retention_before_haproxys_configuration_is_replaced():
    lines = RemotePublicRoute.setup_script("/tmp/ragon-stage-x").splitlines()

    def at(needle):
        return next(i for i, line in enumerate(lines) if needle in line)

    replace = at('install -m 0644 "$stage"/haproxy.cfg')
    assert at(f'"$stage"/rsyslog.conf {RSYSLOG_DROP_IN}') < replace
    assert at(f'"$stage"/logrotate.conf {LOGROTATE_FILE}') < replace
    assert at("rsyslogd -N1") < replace and at("logrotate -d") < replace
    refused = lines[at("rsyslogd -N1") : at("rsyslogd -N1") + 2]
    assert "exit 1" in " ".join(refused) and "restore_rules" in " ".join(refused)
    assert "rsyslog=installed" in "\n".join(lines)


def test_no_box_log_setup_takes_the_old_rules_and_logs_away_and_installs_nothing():
    text = RemotePublicRoute.setup_script("/tmp/ragon-stage-x", box_log=False)
    assert f"rm -f {RSYSLOG_DROP_IN} {LOGROTATE_FILE} {BOX_LOG_FILE} {BOX_LOG_FILE}.*" in text
    assert (
        "rsyslog.conf" not in text.replace(RSYSLOG_DROP_IN, "")
        and "apt-get install -y -q rsyslog" not in text
    )


@pytest.mark.parametrize("box_log", [True, False])
def test_the_setup_script_is_valid_bash(box_log, tmp_path):
    path = tmp_path / "s.sh"
    path.write_text(RemotePublicRoute.setup_script("/tmp/ragon-stage-x", box_log=box_log))
    assert subprocess.run(["bash", "-n", str(path)], check=False).returncode == 0


def test_setup_stages_the_log_rules_only_with_the_log(monkeypatch):
    calls = _seam(monkeypatch)
    assert RemotePublicRoute.setup(BOX, PUBLIC, KEY) is True
    names = _archive(calls[0][1])
    assert "rsyslog.conf" in names and "logrotate.conf" in names
    calls.clear()
    assert RemotePublicRoute.setup(BOX, PUBLIC, KEY, box_log=False) is True
    names = _archive(calls[0][1])
    assert "rsyslog.conf" not in names and "logrotate.conf" not in names
    assert "no log" in _archive(calls[0][1])["haproxy.cfg"]


def test_the_remove_script_takes_the_log_rules_and_the_logs_and_purges_only_what_setup_installed():
    text = RemotePublicRoute.remove_script()
    assert f"rm -f {RSYSLOG_DROP_IN} {LOGROTATE_FILE} {BOX_LOG_FILE} {BOX_LOG_FILE}.*" in text
    purge = text.index("has rsyslog=installed")
    assert purge < text.index("has haproxy=installed")
    assert text.index("if has public_only=yes") < purge  # a full box keeps rsyslog
    assert subprocess.run(["bash", "-n"], input=text.encode(), check=False).returncode == 0


# -- the record ------------------------------------------------------------------------------------------


def test_the_record_round_trips_and_is_forgotten():
    assert RemotePublicRecord.for_box(BOX) is None
    RemotePublicRecord.write(PublicRouteRecord(BOX, PUBLIC, False))
    assert RemotePublicRecord.for_box(BOX) == PublicRouteRecord(BOX, PUBLIC, False)
    assert oct(RemoteSettings.path("public-route.json").stat().st_mode & 0o777) == "0o600"
    assert RemotePublicRecord.for_box("other.example.org") is None
    RemotePublicRecord.forget()
    assert RemotePublicRecord.for_box(BOX) is None


@pytest.mark.parametrize(
    "text",
    [
        "{",
        "[]",
        json.dumps({"box": BOX, "public_name": PUBLIC}),
        json.dumps({"box": BOX, "public_name": PUBLIC, "box_log": "yes"}),
        json.dumps({"box": BOX, "public_name": BOX, "box_log": True}),
        json.dumps({"box": BOX, "public_name": "bad name\nx", "box_log": True}),
    ],
)
def test_a_malformed_or_unsafe_record_means_no_route(text):
    RemoteSettings.write_private("public-route.json", text)
    assert RemotePublicRecord.for_box(BOX) is None


# -- remote setup redeploy keeps the route ----------------------------------------------------------------


def _deploy(monkeypatch, tmp_path):
    calls = []
    monkeypatch.setattr(RemoteBox, "relay_binary", classmethod(lambda cls, arch: b"relay"))

    def fake(cls, argv, input_bytes=None, timeout=600):
        calls.append(input_bytes)
        return _done(argv, out="ragon-relay-ready" if len(calls) == 2 else "")

    monkeypatch.setattr(RemoteBox, "_run", classmethod(fake))
    certificate, key = tmp_path / "c", tmp_path / "k"
    certificate.write_text("c")
    key.write_text("k")
    from dreamference.remote.remote_box import READY_MARK

    monkeypatch.setattr(
        RemoteBox,
        "_run",
        classmethod(
            lambda cls, argv, input_bytes=None, timeout=600: (
                calls.append(input_bytes),
                _done(argv, out=READY_MARK),
            )[1]
        ),
    )
    assert RemoteBox.deploy(BOX, "amd64", "apt", "s", certificate, key, KEY) is True
    return {
        n: tarfile.open(fileobj=io.BytesIO(calls[0])).extractfile(n).read().decode()
        for n in ("haproxy.cfg", "authorized_keys")
    }


def test_a_redeploy_without_a_route_sends_the_released_files(monkeypatch, tmp_path):
    files = _deploy(monkeypatch, tmp_path)
    assert files["haproxy.cfg"] == RemoteBox.haproxy_config(BOX)
    assert files["authorized_keys"] == RemoteTunnel.authorized_line(KEY) + "\n"


def test_a_redeploy_keeps_the_public_route_in_haproxy_and_the_tunnel_key(monkeypatch, tmp_path):
    RemotePublicRecord.write(PublicRouteRecord(BOX, PUBLIC, True))
    files = _deploy(monkeypatch, tmp_path)
    assert files["haproxy.cfg"] == RemotePublicRoute.haproxy_config(BOX, PUBLIC, True)
    assert ROUTE_MARK in files["haproxy.cfg"] and f"ssl_sni -i {PUBLIC}" in files["haproxy.cfg"]
    assert files["authorized_keys"] == RemotePublicRoute.authorized_line(KEY) + "\n"
    for port in (8443, PUBLIC_TUNNEL_PORT, PUBLIC_HTTP_TUNNEL_PORT):
        assert f'permitlisten="127.0.0.1:{port}"' in files["authorized_keys"]


def test_a_redeploy_keeps_a_no_box_log_choice(monkeypatch, tmp_path):
    RemotePublicRecord.write(PublicRouteRecord(BOX, PUBLIC, False))
    assert "tcplog" not in _deploy(monkeypatch, tmp_path)["haproxy.cfg"]


def test_a_record_for_another_box_does_not_change_a_redeploy(monkeypatch, tmp_path):
    RemotePublicRecord.write(PublicRouteRecord("other.example.org", PUBLIC, True))
    assert _deploy(monkeypatch, tmp_path)["haproxy.cfg"] == RemoteBox.haproxy_config(BOX)


def test_the_install_script_keeps_the_public_lines_of_the_manifest():
    text = RemoteBox.install_script("amd64", "apt", "/tmp/ragon-stage-x")
    assert "public_firewall=.*" in text and "rsyslog=installed" in text
    assert (
        "public_only" not in text.split("kept=")[1].split("\n")[0]
    )  # a full box is no longer public-only
    assert subprocess.run(["bash", "-n"], input=text.encode(), check=False).returncode == 0


# -- the tunnel unit's forwards ----------------------------------------------------------------------------


def test_the_tunnel_unit_is_the_released_one_without_a_route():
    unit = RemoteTunnel.render_unit(BOX)
    assert unit.count("-R") == 1 and str(PUBLIC_TUNNEL_PORT) not in unit


def test_the_tunnel_unit_forwards_the_public_ports_with_a_route():
    RemotePublicRecord.write(PublicRouteRecord(BOX, PUBLIC, True))
    unit = RemoteTunnel.render_unit(BOX)
    assert unit.count(" -R ") == 3
    for forward in RemotePublicRoute.forwards():
        assert f" -R {forward} " in unit
    assert f"127.0.0.1:{PUBLIC_TUNNEL_PORT}:127.0.0.1:{NODE_PUBLIC_PORT}" in unit
    assert f"127.0.0.1:{PUBLIC_HTTP_TUNNEL_PORT}:127.0.0.1:{NODE_HTTP_PORT}" in unit
    # Every forward is loopback to loopback and comes before the destination.
    assert unit.index(f"127.0.0.1:{PUBLIC_HTTP_TUNNEL_PORT}") < unit.index("ragon-tunnel@")
    assert "0.0.0.0" not in unit and "*:" not in unit


def test_the_tunnel_unit_of_another_box_has_no_public_forwards():
    RemotePublicRecord.write(PublicRouteRecord("other.example.org", PUBLIC, True))
    assert RemoteTunnel.render_unit(BOX).count(" -R ") == 1


def test_setup_command_remembers_the_route_and_restarts_the_tunnel_with_the_forwards(monkeypatch):
    _seam(monkeypatch)
    _remembered_box(monkeypatch)
    monkeypatch.setattr(RemoteTunnel, "public_key", classmethod(lambda cls: KEY))
    monkeypatch.setattr(RemoteTunnel, "state", classmethod(lambda cls: "active"))
    installed = []
    monkeypatch.setattr(
        RemoteTunnel,
        "install",
        classmethod(lambda cls, name: installed.append(RemoteTunnel.render_unit(name)) or True),
    )
    assert RemotePublicRoute.setup_command(BOX, PUBLIC, yes=True) == 0
    assert RemotePublicRecord.for_box(BOX) == PublicRouteRecord(BOX, PUBLIC, True)
    assert len(installed) == 1 and installed[0].count(" -R ") == 3


def test_setup_command_does_not_remember_a_route_the_box_did_not_confirm(monkeypatch):
    _seam(monkeypatch, out="")
    monkeypatch.setattr(RemoteTunnel, "public_key", classmethod(lambda cls: KEY))
    assert RemotePublicRoute.setup_command(BOX, PUBLIC, yes=True) == 1
    assert RemotePublicRecord.for_box(BOX) is None


def test_setup_command_fails_when_the_tunnel_does_not_start(monkeypatch):
    _seam(monkeypatch)
    _remembered_box(monkeypatch)
    monkeypatch.setattr(RemoteTunnel, "public_key", classmethod(lambda cls: KEY))
    monkeypatch.setattr(RemoteTunnel, "state", classmethod(lambda cls: "active"))
    monkeypatch.setattr(RemoteTunnel, "install", classmethod(lambda cls, name: False))
    assert RemotePublicRoute.setup_command(BOX, PUBLIC, yes=True) == 1


def test_remove_command_forgets_the_route_and_drops_the_forwards(monkeypatch):
    calls = _seam(monkeypatch, out=PUBLIC_REMOVED_MARK)
    calls.append(None)  # the remove has one call: make the seam answer it with the mark
    monkeypatch.setattr(
        RemoteBox,
        "_run",
        classmethod(
            lambda cls, argv, input_bytes=None, timeout=600: _done(argv, out=PUBLIC_REMOVED_MARK)
        ),
    )
    _remembered_box(monkeypatch)
    RemotePublicRecord.write(PublicRouteRecord(BOX, PUBLIC, True))
    monkeypatch.setattr(RemoteTunnel, "state", classmethod(lambda cls: "active"))
    units = []
    monkeypatch.setattr(
        RemoteTunnel,
        "install",
        classmethod(lambda cls, name: units.append(RemoteTunnel.render_unit(name)) or True),
    )
    assert RemotePublicRoute.remove_command(BOX, yes=True) == 0
    assert RemotePublicRecord.for_box(BOX) is None
    assert units[0].count(" -R ") == 1


def test_a_failed_removal_keeps_the_record(monkeypatch):
    monkeypatch.setattr(
        RemoteBox,
        "_run",
        classmethod(lambda cls, argv, input_bytes=None, timeout=600: _done(argv, out="")),
    )
    RemotePublicRecord.write(PublicRouteRecord(BOX, PUBLIC, True))
    assert RemotePublicRoute.remove_command(BOX, yes=True) == 1
    assert RemotePublicRecord.for_box(BOX) is not None


def test_remote_remove_forgets_the_route(monkeypatch):
    RemotePublicRecord.write(PublicRouteRecord(BOX, PUBLIC, True))
    _remembered_box(monkeypatch)
    monkeypatch.setattr(RemoteBox, "remove", classmethod(lambda cls, name, ssh_to=None: True))
    monkeypatch.setattr(RemoteTunnel, "remove", classmethod(lambda cls: None))
    assert RemoteAccess.remove(purge=False, yes=True) == 0
    assert RemotePublicRecord.for_box(BOX) is None


# -- the command line --------------------------------------------------------------------------------------


def _run_cli(*argv):
    with pytest.raises(SystemExit) as stop:
        main(list(argv))
    return stop.value.code


def test_web_public_setup_sends_the_route_for_the_remembered_box(monkeypatch):
    calls = _seam(monkeypatch)
    _remembered_box(monkeypatch)
    monkeypatch.setattr(RemoteTunnel, "public_key", classmethod(lambda cls: KEY))
    monkeypatch.setattr(RemoteTunnel, "state", classmethod(lambda cls: "absent"))
    assert _run_cli("web", "public", "setup", PUBLIC, "--yes", "--no-box-log") == 0
    assert calls[0][0][-1] and "relay-alias" in " ".join(calls[0][0])  # the remembered SSH alias
    sent = _archive(calls[0][1])["haproxy.cfg"]
    assert f"ssl_sni -i {PUBLIC}" in sent and "no log" in sent
    assert RemotePublicRecord.for_box(BOX).box_log is False


def test_web_public_setup_takes_a_named_box_over_the_remembered_one(monkeypatch):
    calls = _seam(monkeypatch)
    _remembered_box(monkeypatch)
    monkeypatch.setattr(RemoteTunnel, "public_key", classmethod(lambda cls: KEY))
    assert _run_cli("web", "public", "setup", PUBLIC, "--box", "box2.example.org", "--yes") == 0
    assert "relay-alias" not in " ".join(calls[0][0]) and "box2.example.org" in " ".join(
        calls[0][0]
    )


def test_web_public_setup_without_a_box_sends_nothing(monkeypatch, capsys):
    calls = _seam(monkeypatch)
    assert _run_cli("web", "public", "setup", PUBLIC, "--yes") == 1
    assert calls == [] and "--box" in capsys.readouterr().out


def test_web_public_setup_refuses_a_bad_name_and_an_address_and_asks_without_yes(monkeypatch):
    calls = _seam(monkeypatch)
    monkeypatch.setattr("builtins.input", lambda prompt="": "n")
    assert _run_cli("web", "public", "setup", "Bad Name", "--box", BOX, "--yes") == 1
    assert (
        _run_cli("web", "public", "setup", PUBLIC, "--box", BOX, "--ssh", "203.0.113.7", "--yes")
        == 1
    )
    assert _run_cli("web", "public", "setup", PUBLIC, "--box", BOX) == 1
    assert _run_cli("web", "public", "setup", BOX, "--box", BOX, "--yes") == 1  # the box's own name
    assert calls == []


def test_web_public_without_a_subcommand_prints_usage(capsys):
    assert _run_cli("web", "public") == 2
    assert "setup,remove" in capsys.readouterr().out


def test_web_public_remove_runs_the_remove_script(monkeypatch):
    calls = []
    monkeypatch.setattr(
        RemoteBox,
        "_run",
        classmethod(
            lambda cls, argv, input_bytes=None, timeout=600: (
                calls.append(input_bytes),
                _done(argv, out=PUBLIC_REMOVED_MARK),
            )[1]
        ),
    )
    assert _run_cli("web", "public", "remove", "--box", BOX, "--yes") == 0
    assert calls[0].decode() == RemotePublicRoute.remove_script()


def test_ragon_admin_web_still_takes_its_port(monkeypatch):
    started = []
    import dreamference.web_canvas as canvas

    monkeypatch.setattr(
        canvas, "start_web_canvas_server", lambda port, daemon: started.append(port)
    )
    monkeypatch.setattr("time.sleep", lambda s: (_ for _ in ()).throw(KeyboardInterrupt))
    with contextlib.suppress(SystemExit):
        main(["web", "--port", "8123"])
    assert started == [8123]


# -- a node listener that reads the PROXY header -----------------------------------------------------------


def _listener(handler):
    """A loopback listener like the node's: it reads the header from the tunnel's connection first."""
    server = socket.socket()
    server.bind(("127.0.0.1", 0))
    server.listen(4)
    outcome = []

    def read_header(connection, peer):
        data = b""
        while True:
            try:
                return RemotePublicRoute.read_proxy_v2(data, peer[0])
            except PublicRouteError as error:
                more = connection.recv(64) if "cut short" in str(error) or not data else b""
                if not more:
                    raise
                data += more

    def serve():
        for _ in range(handler):
            connection, peer = server.accept()
            with connection:
                connection.settimeout(2)
                try:
                    header, rest = read_header(connection, peer)
                    outcome.append((header.source, header.source_port, rest))
                    connection.sendall(f"{header.source}:{header.source_port}".encode())
                except (PublicRouteError, OSError):
                    outcome.append(None)  # closed unanswered

    thread = threading.Thread(target=serve, daemon=True)
    thread.start()
    return server, thread, outcome


def _talk(port, payload):
    with socket.create_connection(("127.0.0.1", port), timeout=2) as client:
        try:
            client.sendall(payload)
            client.shutdown(socket.SHUT_WR)
            return client.recv(100)
        except OSError:  # the listener closed on us: refused, unanswered
            return b""


def test_the_listener_learns_the_real_client_address_from_the_header_and_refuses_without_it():
    server, thread, outcome = _listener(3)
    port = server.getsockname()[1]
    header = RemotePublicRoute.proxy_v2(("203.0.113.9", 51234), ("198.51.100.1", 443))
    assert _talk(port, header + b"GET / HTTP/1.1\r\n\r\n") == b"203.0.113.9:51234"
    assert (
        _talk(port, b"GET / HTTP/1.1\r\n\r\n" + b"x" * 60) == b""
    )  # no header: closed, unanswered
    truncated = RemotePublicRoute.proxy_v2(("2001:db8::1", 9), ("2001:db8::2", 443))[:-3]
    assert _talk(port, truncated) == b""
    thread.join(5)
    server.close()
    assert outcome[0] == ("203.0.113.9", 51234, b"GET / HTTP/1.1\r\n\r\n")
    assert outcome[1] is None and outcome[2] is None


# -- the cross-family review of PR 224 -------------------------------------------------------------------


def _stubs(tmp_path, failing=(), present=("haproxy", "rsyslogd", "logrotate", "apt-get", "id")):
    """A PATH of its own: real grep/sed/rm/mv/cp/install/mkdir, stubs for all else (nothing real runs)."""
    bin_dir = tmp_path / "bin"
    bin_dir.mkdir()
    for tool in ("awk", "grep", "sed", "rm", "mv", "cp", "install", "mkdir", "env", "cat", "tar"):
        real = shutil.which(tool)
        if real:
            (bin_dir / tool).symlink_to(real)
    for tool in (
        "systemctl", "ufw", "firewall-cmd", "sshd", "pkill", "userdel", "dnf",
        *present,
    ):  # fmt: skip
        (bin_dir / tool).write_text("#!/bin/bash\nexit 0\n")
    for query in ("dpkg-query", "rpm"):
        (bin_dir / query).write_text(
            "#!/bin/sh\necho 'rsyslog installed'\necho 'haproxy installed'\n"
        )
    for tool in failing:
        # a failing step: the stub tool exits 1 (for systemctl only when its arguments name it)
        name, _, arg = tool.partition(":")
        (bin_dir / name).unlink(missing_ok=True)
        body = f'case "$*" in *{arg}*) exit 1;; esac; exit 0' if arg else "exit 1"
        (bin_dir / name).write_text(f"#!/bin/bash\n{body}\n")
    for path in bin_dir.iterdir():
        if not path.is_symlink():
            path.chmod(0o755)
    return bin_dir


def _rooted(text, tmp_path):
    return (
        text.replace("/etc/", f"{tmp_path}/etc/")
        .replace("/var/", f"{tmp_path}/var/")
        .replace("/opt/", f"{tmp_path}/opt/")
    )


def _bash(text, bin_dir):
    return subprocess.run(
        ["/bin/bash"],
        input=text,
        capture_output=True,
        text=True,
        env={"PATH": str(bin_dir)},
        check=False,
    )


def _box_tree(tmp_path, manifest=""):
    for path in (BOX_LOG_FILE, RSYSLOG_DROP_IN, LOGROTATE_FILE, HAPROXY_CONFIG):
        (tmp_path / path.lstrip("/")).parent.mkdir(parents=True, exist_ok=True)
    relay = tmp_path / BOX_RELAY_DIR.lstrip("/")
    relay.mkdir(parents=True, exist_ok=True)
    (relay / "MANIFEST").write_text(manifest)
    return relay


@pytest.mark.parametrize("failing", ["systemctl:restart rsyslog", "rsyslogd", "logrotate"])
def test_a_refused_rerun_puts_the_previous_retention_rules_back(tmp_path, failing):
    bin_dir = _stubs(tmp_path, failing=[failing])
    _box_tree(tmp_path)
    old_syslog, old_rotate = (
        tmp_path / RSYSLOG_DROP_IN.lstrip("/"),
        tmp_path / LOGROTATE_FILE.lstrip("/"),
    )
    old_syslog.write_text("old rsyslog rule\n")
    old_rotate.write_text("old logrotate rule\n")
    stage = tmp_path / "stage"
    stage.mkdir()
    (stage / "rsyslog.conf").write_text("new rsyslog rule\n")
    (stage / "logrotate.conf").write_text("new logrotate rule\n")
    lines = RemotePublicRoute._log_retention_lines(True)
    script = _rooted(
        f"set -eu\nstage={stage}\nmanifest={tmp_path}/m\n" + "\n".join(lines), tmp_path
    )
    done = _bash(script, bin_dir)
    assert done.returncode == 1, done.stderr
    assert old_syslog.read_text() == "old rsyslog rule\n"
    assert old_rotate.read_text() == "old logrotate rule\n"


def test_a_refused_first_setup_leaves_no_retention_rules_and_a_good_one_installs_them(tmp_path):
    _box_tree(tmp_path)
    stage = tmp_path / "stage"
    stage.mkdir()
    (stage / "rsyslog.conf").write_text("new rsyslog rule\n")
    (stage / "logrotate.conf").write_text("new logrotate rule\n")
    lines = "\n".join(RemotePublicRoute._log_retention_lines(True))
    head = f"set -eu\nstage={stage}\nmanifest={tmp_path}/m\n"
    bad = _bash(_rooted(head + lines, tmp_path), _stubs(tmp_path, failing=["rsyslogd"]))
    assert bad.returncode == 1
    assert not (tmp_path / RSYSLOG_DROP_IN.lstrip("/")).exists()
    assert not (tmp_path / LOGROTATE_FILE.lstrip("/")).exists()
    shutil.rmtree(tmp_path / "bin")
    good = _bash(_rooted(head + lines, tmp_path), _stubs(tmp_path))
    assert good.returncode == 0, good.stderr
    assert (tmp_path / RSYSLOG_DROP_IN.lstrip("/")).read_text() == "new rsyslog rule\n"


@pytest.mark.skipif(shutil.which("logrotate") is None, reason="logrotate is not installed")
def test_archived_logs_age_out_after_traffic_stops(tmp_path):
    log = tmp_path / "h.log"
    log.write_text("")  # a quiet day: the log is empty
    for n in range(1, 7):
        (tmp_path / (f"h.log.{n}" if n == 1 else f"h.log.{n}.gz")).write_text(f"client-{n}\n")
    rule = tmp_path / "rule"
    text = RemotePublicRoute.logrotate_config().replace(BOX_LOG_FILE, str(log))
    text = "\n".join(
        line for line in text.splitlines() if not line.strip().startswith(("su ", "systemctl"))
    ).replace("create 0640 root adm", "create 0640")
    rule.write_text(text + "\n")
    rule.chmod(0o644)
    state = tmp_path / "state"
    state.write_text(f'logrotate state -- version 2\n"{log}" 2020-1-1-0:0:0\n')
    done = subprocess.run(
        ["logrotate", "-s", str(state), str(rule)], capture_output=True, text=True, check=False
    )
    assert done.returncode == 0, done.stderr
    kept = "".join(
        p.read_text(errors="ignore") for p in tmp_path.glob("h.log.*") if p.suffix != ".gz"
    )
    kept += "".join(p.read_bytes().decode("latin-1") for p in tmp_path.glob("h.log.*.gz"))
    assert "client-6" not in kept  # the seventh day's archive is gone although nothing was logged


def _remove_run(
    tmp_path, manifest="", failing=(), present=("haproxy", "rsyslogd", "apt-get", "id"), tree=()
):
    bin_dir = _stubs(tmp_path, failing=failing, present=present)
    relay = _box_tree(tmp_path, manifest)
    for rel in tree:
        target = tmp_path / rel.lstrip("/")
        target.parent.mkdir(parents=True, exist_ok=True)
        target.write_text("x\n")
    return _bash(_rooted(RemotePublicRoute.remove_script(), tmp_path), bin_dir), relay


def test_remove_script_prints_the_mark_only_when_every_required_step_worked(tmp_path):
    done, _ = _remove_run(tmp_path, tree=(HAPROXY_CONFIG + PREVIOUS_SUFFIX,))
    assert done.returncode == 0 and PUBLIC_REMOVED_MARK in done.stdout, done.stderr


def test_remove_script_absent_optional_pieces_are_not_failures(tmp_path):
    done, _ = _remove_run(
        tmp_path, present=()
    )  # no haproxy, rsyslog, apt-get, previous config, keys
    assert done.returncode == 0 and PUBLIC_REMOVED_MARK in done.stdout, done.stderr


@pytest.mark.parametrize(
    "failing",
    [["systemctl:restart haproxy"], ["systemctl:restart rsyslog"], ["mv"], ["rm"], ["sed"]],
)
def test_remove_script_a_failed_required_step_gives_no_mark(tmp_path, failing):
    tree = (HAPROXY_CONFIG + PREVIOUS_SUFFIX, f"/var/lib/{BOX_TUNNEL_USER}/.ssh/authorized_keys")
    done, _ = _remove_run(tmp_path, failing=failing, tree=tree)
    assert done.returncode != 0 and PUBLIC_REMOVED_MARK not in done.stdout, failing


@pytest.mark.parametrize("failing", [["apt-get"], ["userdel"], ["ufw"], ["sshd"]])
def test_remove_script_a_failed_cleanup_of_a_public_only_box_gives_no_mark(tmp_path, failing):
    manifest = "public_only=yes\nhaproxy=installed\nrsyslog=installed\npublic_firewall=ufw\n"
    (tmp_path / "bad").mkdir()
    done, _ = _remove_run(tmp_path / "bad", manifest=manifest, failing=failing)
    assert done.returncode != 0 and PUBLIC_REMOVED_MARK not in done.stdout, failing
    (tmp_path / "ok").mkdir()
    ok, _ = _remove_run(tmp_path / "ok", manifest=manifest)
    assert ok.returncode == 0 and PUBLIC_REMOVED_MARK in ok.stdout, ok.stderr


def _removes(monkeypatch):
    monkeypatch.setattr(
        RemoteBox,
        "_run",
        classmethod(
            lambda cls, argv, input_bytes=None, timeout=600: _done(argv, out=PUBLIC_REMOVED_MARK)
        ),
    )


def test_removing_one_box_keeps_the_saved_route_of_another(monkeypatch):
    _removes(monkeypatch)
    RemotePublicRecord.write(PublicRouteRecord("other.example.net", PUBLIC, True))
    monkeypatch.setattr(RemoteTunnel, "state", classmethod(lambda cls: "absent"))
    assert RemotePublicRoute.remove_command(BOX, yes=True) == 0
    assert RemotePublicRecord.read() == PublicRouteRecord("other.example.net", PUBLIC, True)
    RemotePublicRecord.write(PublicRouteRecord(BOX, PUBLIC, True))
    assert RemotePublicRoute.remove_command(BOX, yes=True) == 0
    assert RemotePublicRecord.read() is None


def test_remove_command_fails_when_the_tunnel_does_not_restart(monkeypatch, capsys):
    _removes(monkeypatch)
    _remembered_box(monkeypatch)
    RemotePublicRecord.write(PublicRouteRecord(BOX, PUBLIC, True))
    monkeypatch.setattr(RemoteTunnel, "state", classmethod(lambda cls: "active"))
    monkeypatch.setattr(RemoteTunnel, "install", classmethod(lambda cls, name: False))
    assert RemotePublicRoute.remove_command(BOX, yes=True) == 1
    assert "did not restart" in capsys.readouterr().out
