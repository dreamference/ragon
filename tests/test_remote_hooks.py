"""The hooks name (KAKAO_WECHAT §4, row KW6): `remote hooks on|off|status`, against stand-ins.

Cloudflare is an in-memory zone, lego writes a certificate file, the box is a recorder of the archives
and scripts sent to it, `systemctl` and the public handshake are fakes. Nothing touches a network, a
real box or the machine's units.
"""

import argparse
import io
import json
import subprocess
import tarfile
import urllib.parse
from pathlib import Path

import pytest

from dreamference.remote import (
    RemoteAccess,
    RemoteBox,
    RemoteHooks,
    RemotePublicCertificate,
    RemoteSettings,
    RemoteTunnel,
)
from dreamference.remote.hooks_certificate import JOURNAL
from dreamference.remote.remote_settings import HOOKS_ACCOUNT_ID

BOX = "remote.example.org"
HOOKS = "hooks.example.org"
RELAY = "relay.example.org"
PUBKEY = "ssh-ed25519 AAAAtunnelkey ragon-remote-tunnel"
BOX_ACCOUNT = "https://acme-v02.api.letsencrypt.org/acme/acct/1"
RELAY_ACCOUNT = "https://acme-v02.api.letsencrypt.org/acme/acct/2"
HOOKS_URL = "https://acme-v02.api.letsencrypt.org/acme/acct/3"
CERT_TEXT = "-----BEGIN CERTIFICATE-----\nhooks-leaf-1\n-----END CERTIFICATE-----\n"
KEY_TEXT = "-----BEGIN PRIVATE KEY-----\nhooks-key-1\n-----END PRIVATE KEY-----\n"


def _done(argv, out="", code=0, err=""):
    return subprocess.CompletedProcess(argv, code, out, err)


class World:
    """The stand-ins, and the order things happened in."""

    def __init__(self, monkeypatch, tmp_path):
        self.events: list[str] = []
        self.records: list[dict] = []
        self.next_id = 0
        self.uploads: list[dict[str, bytes]] = []
        self.scripts: list[str] = []
        self.unit_hooks: list[bool] = []
        self.served: bytes | None = CERT_TEXT.encode()
        self.cert = CERT_TEXT
        self.fail: set[str] = set()
        self.cloudflare_delete_fails = False
        self.box_fail_from: int | None = None
        self.timer: list[str] = []
        self.monkeypatch = monkeypatch
        self.add({"type": "A", "name": BOX, "content": "192.0.2.7", "proxied": False})
        self.add({"type": "AAAA", "name": BOX, "content": "2001:db8::7", "proxied": False})
        self._patch()

    def add(self, record):
        self.next_id += 1
        self.records.append({"id": f"r{self.next_id}", **record})

    def _patch(self):
        self._patch_cloudflare()
        self._patch_lego()
        self._patch_box()

    def _patch_cloudflare(self):
        patch = self.monkeypatch.setattr
        world = self

        def cloudflare(cls, method, path, body=None):
            if path.startswith("/zones?name="):
                return 200, {"result": [{"id": "z1"}]}
            if method == "GET":
                query = dict(p.split("=") for p in path.split("?")[1].split("&"))
                found = [
                    r
                    for r in world.records
                    if r["name"] == query["name"] and r["type"] == query["type"]
                ]
                return 200, {"result": found}
            if method == "POST":
                world.add({k: v for k, v in body.items() if k != "ttl"})
                return 200, {"result": {}}
            if method == "DELETE":
                if world.cloudflare_delete_fails:
                    return 500, {}
                rid = path.rsplit("/", 1)[1]
                world.records = [r for r in world.records if r["id"] != rid]
                return 200, {"result": {}}
            return 500, {}

        patch(RemotePublicCertificate, "_cloudflare", classmethod(cloudflare))
        patch(RemotePublicCertificate, "token", classmethod(lambda cls: "t"))

    def _patch_lego(self):
        patch = self.monkeypatch.setattr
        world = self
        patch(RemotePublicCertificate, "token", classmethod(lambda cls: "t"))
        patch(RemotePublicCertificate, "lego", classmethod(lambda cls: Path("/lego")))

        def lego_run(cls, argv, env=None, timeout=0):
            account = argv[argv.index("--account-id") + 1]
            staging = "staging" in argv[argv.index("--server") + 1]
            world.events.append(f"lego:{argv[1]}:{account}")
            if "lego" in world.fail:
                return _done(argv, code=1)
            if argv[1] == "accounts":
                url = {"ragon-hooks": HOOKS_URL}.get(account, RELAY_ACCOUNT)
                path = (
                    RemotePublicCertificate.folder(staging)
                    / "accounts"
                    / urllib.parse.urlsplit(argv[argv.index("--server") + 1]).hostname
                    / account
                )
                path.mkdir(parents=True, exist_ok=True)
                (path / "account.json").write_text(
                    json.dumps({"registration": {"accountURL": url}})
                )
            if argv[1] == "run":
                crt, key = RemotePublicCertificate.files(argv[argv.index("--domains") + 1], staging)
                crt.parent.mkdir(parents=True, exist_ok=True)
                crt.write_text(world.cert)
                key.write_text(KEY_TEXT)
            return _done(argv)

        patch(RemotePublicCertificate, "_run", classmethod(lego_run))

        def fingerprint(cls, value):
            if value is None:
                return None
            if isinstance(value, Path):
                return value.read_text() if value.is_file() else None
            return value.decode() if isinstance(value, bytes) else value

        patch(RemotePublicCertificate, "fingerprint", classmethod(fingerprint))
        patch(
            RemotePublicCertificate,
            "_served_der",
            classmethod(lambda cls, host, port, name: world.served),
        )

    def _patch_box(self):
        patch = self.monkeypatch.setattr
        world = self

        def box_run(cls, argv, input_bytes=None, timeout=600):
            command = argv[-1]
            if "stage.tgz" in command or command.startswith("mkdir"):
                if "box" in world.fail or (
                    world.box_fail_from is not None and len(world.uploads) >= world.box_fail_from
                ):
                    return _done(argv, code=1, err="denied")
                with tarfile.open(fileobj=io.BytesIO(input_bytes), mode="r:gz") as archive:
                    world.uploads.append(
                        {m.name: archive.extractfile(m).read() for m in archive.getmembers()}
                    )
                world.events.append("box:upload")
                return _done(argv)
            world.scripts.append(input_bytes.decode())
            world.events.append("box:script")
            return _done(argv, out="ragon-box-ready\n")

        patch(RemoteBox, "_run", classmethod(box_run))
        patch(
            RemotePublicCertificate,
            "install_timer",
            classmethod(lambda cls: world.timer.append("on") or True),
        )
        patch(
            RemotePublicCertificate,
            "remove_timer",
            classmethod(lambda cls: world.timer.append("off")),
        )
        patch(RemoteTunnel, "public_key", classmethod(lambda cls: PUBKEY))

        def tunnel_install(cls, dns_name, hooks=False):
            world.events.append(f"tunnel:{'hooks' if hooks else 'plain'}")
            world.unit_hooks.append(hooks)
            return "tunnel" not in world.fail

        patch(RemoteTunnel, "install", classmethod(tunnel_install))
        patch(
            RemoteTunnel,
            "_run",
            classmethod(lambda cls, argv: world.events.append("restart-chat") or _done(argv)),
        )
        patch(
            RemoteTunnel,
            "unit_path",
            classmethod(lambda cls: Path.home() / "tunnel.service"),
        )


@pytest.fixture
def world(monkeypatch, tmp_path):
    RemoteSettings.write({"dns_name": BOX, "ssh": "the-box", "node_peer": True})
    return World(monkeypatch, tmp_path)


def _record():
    return RemoteSettings.read()


# -- what 0.9.10 shows, byte for byte, without hooks -------------------------------------------------


def test_without_hooks_the_tunnel_and_haproxy_text_is_what_it_was():
    line = RemoteTunnel.authorized_line(PUBKEY)
    assert (
        line
        == f'restrict,port-forwarding,permitlisten="127.0.0.1:8443",command="/usr/sbin/nologin" {PUBKEY}'
    )
    unit = RemoteTunnel.render_unit(BOX)
    assert unit == RemoteTunnel.render_unit(BOX, hooks=False)
    assert (
        unit.count(" -R ") == 1 and "127.0.0.1:8443:127.0.0.1:33443" in unit and "8444" not in unit
    )
    config = RemoteBox.haproxy_config(BOX)
    assert config == RemoteBox.haproxy_config(BOX, None)
    assert "hooks" not in config and "8444" not in config
    assert config.count("use_backend") == 1
    assert [line for line in config.splitlines() if line.startswith("backend ")] == [
        "backend node",
        "backend refuse",
    ]


def test_with_hooks_there_is_one_more_sni_rule_one_more_port_and_one_more_listen():
    assert RemoteTunnel.authorized_line(PUBKEY, hooks=True).startswith(
        'restrict,port-forwarding,permitlisten="127.0.0.1:8443",permitlisten="127.0.0.1:8444",'
    )
    unit = RemoteTunnel.render_unit(BOX, hooks=True)
    assert (
        "-R 127.0.0.1:8444:127.0.0.1:3110" in unit and "-R 127.0.0.1:8443:127.0.0.1:33443" in unit
    )
    config = RemoteBox.haproxy_config(BOX, HOOKS)
    assert f"use_backend hooks if {{ req.ssl_sni -i {HOOKS} }}" in config
    assert "backend hooks\n    server tunnel 127.0.0.1:8444" in config
    assert "    mode tcp" in config, "TCP pass-through: the box sees ciphertext only"
    assert "ssl crt" not in config and "bind :443 ssl" not in config
    assert config.index("use_backend hooks") < config.index("default_backend refuse")


# -- on -----------------------------------------------------------------------------------------------


def test_on_makes_the_name_in_the_safe_order_and_opens_the_box_last(world):
    assert RemoteHooks.on() == 0
    kinds = [e for e in world.events if not e.startswith("lego:accounts")]
    assert kinds == [
        "lego:run:ragon-hooks",
        "box:upload",
        "box:script",
        "tunnel:hooks",
        "restart-chat",
    ]
    assert {
        (r["type"], r["content"], r["proxied"])
        for r in world.records
        if r["name"] == HOOKS and r["type"] != "CAA"
    } == {
        ("A", "192.0.2.7", False),
        ("AAAA", "2001:db8::7", False),
    }
    assert _record()["hooks_name"] == HOOKS


def test_the_listener_files_are_private_and_the_secret_is_made_once(world):
    assert RemoteHooks.on() == 0
    folder = RemoteSettings.folder()
    for name in ("hooks_key.pem", "hooks_secret", "hooks_cert.pem", "hooks.json"):
        assert (folder / name).stat().st_mode & 0o077 == 0, name
    secret = (folder / "hooks_secret").read_text().strip()
    assert len(secret) == 43 and all(c.isalnum() or c in "-_" for c in secret)
    assert json.loads((folder / "hooks.json").read_text()) == {
        "enabled": True,
        "name": HOOKS,
        "port": 3110,
    }
    assert RemoteHooks.on() == 0
    assert (folder / "hooks_secret").read_text().strip() == secret, (
        "a second `on` keeps the skill URL"
    )


def test_the_certificate_and_its_key_never_go_to_the_box(world):
    assert RemoteHooks.on() == 0
    assert len(world.uploads) == 1
    files = world.uploads[0]
    assert set(files) == {"haproxy.cfg", "authorized_keys"}
    everything = b"".join(files.values()).decode()
    assert (
        "BEGIN" not in everything
        and "hooks-key-1" not in everything
        and "hooks-leaf-1" not in everything
    )
    assert f"-i {HOOKS}" in files["haproxy.cfg"].decode()
    assert files["authorized_keys"].decode().count("permitlisten") == 2
    script = world.scripts[0]
    assert "haproxy -c" in script and "the old one is back" in script
    for other in ("ufw", "firewall-cmd", "restart ssh", "apt-get", "dnf", "netbird", "relay"):
        assert other not in script, other


@pytest.mark.parametrize("step", ["lego", "box", "tunnel"])
def test_a_failed_step_leaves_nothing_open_and_exits_non_zero(world, step):
    world.fail.add(step)
    assert RemoteHooks.on() == 1
    folder = RemoteSettings.folder()
    # A failure after the box was reached keeps the name recorded: the rule may still be there, and
    # `off` (tested below) finishes the job. Before that, nothing is recorded.
    assert ("hooks_name" in _record()) is (step != "lego")
    if step == "lego":
        assert "box:upload" not in world.events and not any(
            e.startswith("tunnel") for e in world.events
        )
        assert not (folder / "hooks.json").exists(), "no listener switch before the certificate"
    if step == "box":
        assert not any(e.startswith("tunnel:hooks") for e in world.events)
    if step == "tunnel":
        # the box was opened, so it is closed again and the tunnel put back without the second port
        assert world.events.count("box:script") == 2 and world.unit_hooks[-1] is False
        assert "use_backend hooks" not in world.uploads[-1]["haproxy.cfg"].decode()
    if step != "lego":
        assert json.loads((folder / "hooks.json").read_text()) == {"enabled": False}
        assert not (folder / "hooks_secret").exists() and not (folder / "hooks_key.pem").exists()


def test_a_missing_dns_zone_stops_before_anything_else(world, monkeypatch):
    monkeypatch.setattr(
        RemotePublicCertificate,
        "_cloudflare",
        classmethod(lambda cls, method, path, body=None: (200, {"result": []})),
    )
    assert RemoteHooks.on() == 1
    assert world.events == []


@pytest.mark.parametrize(
    "name", [BOX, RELAY, "example.org", "hooks", "ho oks.example.org", "-x.example.org"]
)
def test_the_hooks_name_cannot_be_the_boxs_or_the_relays_or_malformed(world, name):
    RemoteSettings.write({**_record(), "relay_name": RELAY})
    assert RemoteHooks.on(name=name) == 1 and world.events == []


def test_without_remote_access_set_up_nothing_happens(world):
    RemoteSettings.path("remote.json").unlink()
    assert RemoteHooks.on() == 1 and RemoteHooks.off() == 0 and world.events == []


def test_staging_issues_a_certificate_and_opens_nothing(world):
    assert RemoteHooks.on(staging=True) == 0
    assert "box:upload" not in world.events and "hooks_name" not in _record()
    assert not (RemoteSettings.folder() / "hooks.json").exists()


# -- the CAA sets stay apart -------------------------------------------------------------------------


def test_the_hooks_account_is_alone_in_the_hooks_caa_set_and_absent_from_the_others(world):
    assert RemoteHooks.on() == 0
    caa = [r["data"] for r in world.records if r["name"] == HOOKS and r["type"] == "CAA"]
    issues = [d["value"] for d in caa if d["tag"] == "issue"]
    assert (
        len(issues) == 1
        and f"accounturi={HOOKS_URL}" in issues[0]
        and "validationmethods=dns-01" in issues[0]
    )
    assert {"flags": 0, "tag": "issuewild", "value": ";"} in caa
    for other in (BOX_ACCOUNT, RELAY_ACCOUNT):
        assert other not in issues[0]
        theirs = RemotePublicCertificate.caa_records([other])
        assert all(HOOKS_URL not in r["value"] for r in theirs)
    assert HOOKS_ACCOUNT_ID == "ragon-hooks" and HOOKS_ACCOUNT_ID not in ("ragon-relay", "ragon")


# -- off ----------------------------------------------------------------------------------------------


def test_off_closes_the_exposure_before_the_records_and_certificate(world):
    assert RemoteHooks.on() == 0
    world.events.clear()
    world.uploads.clear()
    assert RemoteHooks.off() == 0
    assert world.events[:3] == ["box:upload", "box:script", "tunnel:plain"]
    closed = world.uploads[0]
    assert (
        "hooks" not in closed["haproxy.cfg"].decode()
        and closed["authorized_keys"].decode().count("permitlisten") == 1
    )
    assert not [r for r in world.records if r["name"] == HOOKS], "A, AAAA and CAA are all gone"
    assert [r for r in world.records if r["name"] == BOX], "the box's own records are untouched"
    folder = RemoteSettings.folder()
    assert json.loads((folder / "hooks.json").read_text()) == {"enabled": False}
    assert not (folder / "hooks_secret").exists() and not (folder / "hooks_key.pem").exists()
    assert not list(RemotePublicCertificate.folder().glob(f"certificates/{HOOKS}.*"))
    assert "hooks_name" not in _record()


def test_off_keeps_going_past_a_failure_and_says_what_is_left_until_it_is_repeated(world):
    assert RemoteHooks.on() == 0
    world.cloudflare_delete_fails = True
    assert RemoteHooks.off() == 1
    assert _record()["hooks_name"] == HOOKS, "recorded, so off can run again"
    assert not (RemoteSettings.folder() / "hooks_secret").exists(), (
        "the exposure and the files still closed"
    )
    assert world.unit_hooks[-1] is False
    world.cloudflare_delete_fails = False
    assert RemoteHooks.off() == 0
    assert "hooks_name" not in _record()


def test_off_when_the_box_does_not_answer_still_closes_the_tunnel_and_exits_non_zero(world):
    assert RemoteHooks.on() == 0
    world.fail.add("box")
    assert RemoteHooks.off() == 1
    assert world.unit_hooks[-1] is False and _record()["hooks_name"] == HOOKS


def test_off_when_it_was_never_on_changes_nothing(world):
    assert RemoteHooks.off() == 0 and world.events == []


def test_remove_closes_the_hooks_name_before_the_box_goes(world, monkeypatch):
    seen = []
    monkeypatch.setattr(RemoteHooks, "off", classmethod(lambda cls: seen.append("hooks-off") or 0))
    monkeypatch.setattr(
        RemoteBox, "remove", classmethod(lambda cls, *a, **k: seen.append("box") or True)
    )
    monkeypatch.setattr(RemoteTunnel, "remove", classmethod(lambda cls: None))
    RemoteSettings.write({**_record(), "hooks_name": HOOKS})
    assert RemoteAccess.remove(yes=True) == 0
    assert seen == ["hooks-off", "box"]


# -- status -------------------------------------------------------------------------------------------


def test_status_is_zero_only_when_the_public_handshake_shows_the_current_leaf(
    world, capsys, monkeypatch
):
    assert RemoteHooks.status() == 0 and "hooks: off" in capsys.readouterr().out
    assert RemoteHooks.on() == 0
    unit = Path.home() / "tunnel.service"
    unit.write_text("ExecStart=ssh -R 127.0.0.1:8444:127.0.0.1:3110 box")
    assert RemoteHooks.status() == 0
    out = capsys.readouterr().out
    assert (
        "presents the node's current certificate" in out and "path secret: present, private" in out
    )
    world.served = b"another-leaf"
    monkeypatch.setattr(
        RemotePublicCertificate, "_served_der", classmethod(lambda cls, h, p, n: b"another-leaf")
    )
    assert RemoteHooks.status() == 1 and "not the node's current one" in capsys.readouterr().out
    monkeypatch.setattr(
        RemotePublicCertificate, "_served_der", classmethod(lambda cls, h, p, n: None)
    )
    assert RemoteHooks.status() == 1 and "Nothing answers" in capsys.readouterr().out


def test_status_fails_for_a_secret_others_can_read_or_a_tunnel_without_the_second_port(
    world, capsys
):
    assert RemoteHooks.on() == 0
    unit = Path.home() / "tunnel.service"
    unit.write_text("ExecStart=ssh -R 127.0.0.1:8444:127.0.0.1:3110 box")
    assert RemoteHooks.status() == 0
    unit.write_text("ExecStart=ssh -R 127.0.0.1:8443:127.0.0.1:33443 box")
    assert RemoteHooks.status() == 1
    unit.write_text("ExecStart=ssh -R 127.0.0.1:8444:127.0.0.1:3110 box")
    (RemoteSettings.folder() / "hooks_secret").chmod(0o644)
    assert RemoteHooks.status() == 1 and "readable by others" in capsys.readouterr().out


# -- renewal ------------------------------------------------------------------------------------------


def test_renewal_copies_a_new_leaf_for_the_listener_and_sends_nothing_to_the_box(world):
    assert RemoteHooks.on() == 0
    world.uploads.clear()
    world.events.clear()
    assert RemoteHooks.renew(_record()) is True
    assert (RemoteSettings.folder() / "hooks_cert.pem").read_text() == CERT_TEXT
    world.cert = CERT_TEXT.replace("leaf-1", "leaf-2")
    assert RemoteHooks.renew(_record()) is True
    assert "leaf-2" in (RemoteSettings.folder() / "hooks_cert.pem").read_text()
    assert (
        world.uploads == []
        and "box:upload" not in world.events
        and "restart-chat" not in world.events
    )


def test_the_daily_renewal_reaches_the_hooks_certificate(world, monkeypatch):
    seen = []
    monkeypatch.setattr(
        RemoteHooks,
        "renew",
        classmethod(lambda cls, record: seen.append(record["hooks_name"]) or True),
    )
    RemoteSettings.write({**_record(), "hooks_name": HOOKS})
    assert RemoteAccess.certificate_renew() == 0 and seen == [HOOKS]
    monkeypatch.setattr(RemoteHooks, "renew", classmethod(lambda cls, record: False))
    assert RemoteAccess.certificate_renew() == 1


# -- the command --------------------------------------------------------------------------------------


def test_the_command_routes_on_off_status_and_refuses_a_bare_hooks(monkeypatch, capsys):
    from dreamference.cli.dreamference_cli_controller import DreamferenceCLIController

    calls = []
    monkeypatch.setattr(
        RemoteHooks,
        "on",
        classmethod(lambda cls, name=None, staging=False: calls.append(("on", name, staging)) or 0),
    )
    monkeypatch.setattr(RemoteHooks, "off", classmethod(lambda cls: calls.append("off") or 0))
    monkeypatch.setattr(RemoteHooks, "status", classmethod(lambda cls: calls.append("status") or 3))
    run = DreamferenceCLIController._remote_hooks
    assert run(argparse.Namespace(hooks_command="on", name="h.example.org", staging=True)) == 0
    assert run(argparse.Namespace(hooks_command="off")) == 0
    assert run(argparse.Namespace(hooks_command="status")) == 3
    assert calls == [("on", "h.example.org", True), "off", "status"]
    assert run(argparse.Namespace(hooks_command=None)) == 2
    assert "hooks {on" in capsys.readouterr().out


def test_a_failed_close_after_a_failed_open_keeps_the_name_recorded_so_off_can_finish(world):
    world.fail.add("tunnel")
    world.box_fail_from = 1  # the opening upload works, the closing one does not
    assert RemoteHooks.on() == 1
    assert _record()["hooks_name"] == HOOKS, "the rule may still be on the box"
    world.fail.clear()
    world.box_fail_from = None
    assert RemoteHooks.off() == 0 and "hooks_name" not in _record()
    assert "use_backend hooks" not in world.uploads[-1]["haproxy.cfg"].decode()


def test_another_name_needs_off_first(world):
    assert RemoteHooks.on() == 0
    world.events.clear()
    assert RemoteHooks.on(name="hooks2.example.org") == 1 and world.events == []


def test_the_renewal_timer_is_installed_by_on_and_kept_while_the_name_is_on(world):
    assert RemoteHooks.on() == 0 and world.timer == ["on"]
    RemoteSettings.write({**_record(), "public_certificate": True})
    certificate_off_blocked = RemoteAccess.certificate_off
    monkey = pytest.MonkeyPatch()
    monkey.setattr(RemotePublicCertificate, "serve", classmethod(lambda cls, *a: True))
    try:
        for name in ("control-plane.crt", "control-plane.key"):
            RemoteSettings.write_private(f"certs/{name}", "x")
        assert certificate_off_blocked() == 0
    finally:
        monkey.undo()
    assert "off" not in world.timer, "the hooks certificate still needs the daily timer"


@pytest.mark.parametrize("failure", ["lego", "tunnel"])
def test_failed_setup_restores_only_displaced_records_on_retry(world, failure):
    original = {
        "type": "A",
        "name": HOOKS,
        "content": world.records[0]["content"],
        "proxied": True,
        "comment": "before",
    }
    caa = {
        "type": "CAA",
        "name": HOOKS,
        "data": {"flags": 0, "tag": "issue", "value": "example.org"},
    }
    unrelated = {"type": "AAAA", "name": HOOKS, "content": "later-address"}
    world.add(original)
    world.add(caa)
    world.fail.add(failure)
    assert RemoteHooks.on() == 1
    world.add(unrelated)
    world.fail.clear()
    assert RemoteHooks.off() == 0
    restored = [
        {k: v for k, v in r.items() if k != "id"} for r in world.records if r["name"] == HOOKS
    ]
    assert len(restored) == 3 and all(record in restored for record in (original, caa, unrelated))
    assert not list(RemotePublicCertificate.folder().glob(f"certificates/{HOOKS}.*"))


def test_pending_cleanup_cannot_reenable_the_listener(world):
    assert RemoteHooks.on() == 0
    world.cloudflare_delete_fails = True
    assert RemoteHooks.off() == 1
    assert not RemoteHooks.renew(_record())
    assert not RemoteSettings.path("hooks_secret").exists()


def test_linked_path_secret_is_replaced_without_changing_the_target(world, tmp_path):
    target = tmp_path / "original"
    target.write_text("x" * 43)
    target.chmod(0o644)
    RemoteSettings.path("hooks_secret").symlink_to(target)
    assert RemoteHooks.on() == 0
    assert RemoteSettings.read_private("hooks_secret") != target.read_text()
    assert target.stat().st_mode & 0o777 == 0o644


def test_overflowing_dns_response_fails_before_changes(monkeypatch):
    from dreamference.remote.hooks_certificate import HooksCertificate

    class Stream(io.BytesIO):
        status = 200

    # Exercise the actual transport against an unknown-length response.
    monkeypatch.setattr(RemotePublicCertificate, "token", lambda: "test")
    limit = HooksCertificate.dns_response_limit
    stream = Stream(b" " * (limit + 1) + b'{"result":[{"id":"zone"}]}')
    monkeypatch.setattr(urllib.request, "urlopen", lambda *a, **k: stream)
    assert HooksCertificate._cloudflare("GET", "/zones?name=example.test")[0] == 0


# -- KW6-R5: a setup rerun keeps an on hooks name -----------------------------------------------------


def test_a_setup_rerun_on_the_same_box_carries_the_hooks_name_and_another_box_does_not():
    old = {"dns_name": BOX, "hooks_name": HOOKS, "public_certificate": True, "relay_name": RELAY}
    assert RemoteAccess._carried(old, BOX)["hooks_name"] == HOOKS
    assert RemoteAccess._carried(old, BOX)["relay_name"] == RELAY
    assert "hooks_name" not in RemoteAccess._carried(old, "other.example.org")
    assert RemoteAccess._carried(None, BOX) == {}
    assert RemoteAccess._carried({"dns_name": BOX}, BOX) == {}


def test_a_setup_rerun_keeps_the_cleanup_journal_so_hooks_off_still_restores_the_records(world):
    original = {
        "type": "A",
        "name": HOOKS,
        "content": world.records[0]["content"],
        "proxied": True,
        "comment": "before",
    }
    caa = {"type": "CAA", "name": HOOKS, "data": {"flags": 0, "tag": "issue", "value": "example.org"}}
    world.add(original)
    world.add(caa)
    assert RemoteHooks.on() == 0
    old = _record()
    assert old.get(JOURNAL) and old.get("hooks_name") == HOOKS
    # What a same-box rerun writes: the base record plus what `_carried` keeps.
    RemoteSettings.write({"dns_name": BOX, "ssh": "the-box", **RemoteAccess._carried(old, BOX)})
    assert _record().get(JOURNAL) == old[JOURNAL]
    assert RemoteHooks.off() == 0
    restored = [{k: v for k, v in r.items() if k != "id"} for r in world.records if r["name"] == HOOKS]
    assert original in restored and caa in restored


def test_the_cleanup_journal_is_carried_even_when_the_box_changed():
    old = {"dns_name": BOX, "hooks_name": HOOKS, "hooks_cleanup": {"name": HOOKS, "marker": "m"}}
    carried = RemoteAccess._carried(old, "other.example.org")
    assert carried == {"hooks_cleanup": {"name": HOOKS, "marker": "m"}}


def test_reopen_gives_the_redeployed_box_and_tunnel_the_hooks_rule_again(world):
    assert RemoteHooks.on() == 0
    world.events.clear()
    world.uploads.clear()
    assert RemoteHooks.reopen(_record()) is True
    assert world.events == ["box:upload", "box:script", "tunnel:hooks"]
    assert HOOKS in world.uploads[-1]["haproxy.cfg"].decode()
    # --box-only starts nothing on the node: the box only.
    world.events.clear()
    assert RemoteHooks.reopen(_record(), tunnel=False) is True
    assert world.events == ["box:upload", "box:script"]


def test_reopen_with_no_name_on_changes_nothing_and_a_refusing_box_leaves_it_closed(world, capsys):
    assert RemoteHooks.reopen(_record()) is True and world.events == []
    assert RemoteHooks.on() == 0
    world.events.clear()
    world.fail.add("box")
    assert RemoteHooks.reopen(_record()) is False
    assert "tunnel:hooks" not in world.events, "the tunnel's second port is not opened without the box's rule"
    assert "stays closed" in capsys.readouterr().out


def test_the_setup_stage_reopens_only_for_a_recorded_name(world):
    assert RemoteAccess._stage_hooks({}) is True and world.events == []
    assert RemoteHooks.on() == 0
    world.events.clear()
    assert RemoteAccess._stage_hooks({}) is True
    assert world.events == ["box:upload", "box:script", "tunnel:hooks"]
