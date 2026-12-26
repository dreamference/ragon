"""The hooks name (KAKAO_WECHAT §4, row KW6): `remote hooks on|off|status`, against stand-ins.

Cloudflare is an in-memory zone, lego writes a certificate file, the box is a recorder of the archives
and scripts sent to it, `systemctl` and the public handshake are fakes. Nothing touches a network, a
real box or the machine's units.
"""

import argparse
import io
import json
import os
import subprocess
import tarfile
import threading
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
    remote_hooks,
    remote_settings,
)
from dreamference.remote.remote_box import VERIFIED
from dreamference.remote.remote_certificate_authority import RemoteCertificateAuthority
from dreamference.remote.remote_control_plane import RemoteControlPlane
from dreamference.remote.remote_node_peer import RemoteNodePeer
from dreamference.remote.remote_relay_certificate import RemoteRelayCertificate
from dreamference.remote.remote_settings import HOOKS_ACCOUNT_ID

BOX = "remote.example.org"
OTHER_BOX = "remote2.example.org"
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
        self.boxes: dict[str, dict[str, bytes]] = {}
        self.dead_boxes: set[str] = set()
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
                    json.dumps({"registration": {"accountURL": url}}), encoding="utf-8"
                )
            if argv[1] == "run":
                crt, key = RemotePublicCertificate.files(argv[argv.index("--domains") + 1], staging)
                crt.parent.mkdir(parents=True, exist_ok=True)
                crt.write_text(world.cert, encoding="utf-8")
                key.write_text(KEY_TEXT, encoding="utf-8")
            return _done(argv)

        patch(RemotePublicCertificate, "_run", classmethod(lego_run))

        def fingerprint(cls, value):
            if value is None:
                return None
            if isinstance(value, Path):
                return value.read_text(encoding="utf-8") if value.is_file() else None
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
            if world.dead_boxes & set(argv):
                return _done(argv, code=255, err="no route to host")
            if "stage.tgz" in command or command.startswith("mkdir"):
                if "box" in world.fail or (
                    world.box_fail_from is not None and len(world.uploads) >= world.box_fail_from
                ):
                    return _done(argv, code=1, err="denied")
                with tarfile.open(fileobj=io.BytesIO(input_bytes), mode="r:gz") as archive:
                    world.uploads.append(
                        {m.name: archive.extractfile(m).read() for m in archive.getmembers()}
                    )
                world.boxes[argv[-2]] = world.uploads[-1]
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
        unit.count(" -R ") == 1 and "127.0.0.1:8443:127.0.0.1:33443" in unit and "8445" not in unit
    )
    config = RemoteBox.haproxy_config(BOX)
    assert config == RemoteBox.haproxy_config(BOX, None)
    assert "hooks" not in config and "8445" not in config
    assert config.count("use_backend") == 1
    assert [line for line in config.splitlines() if line.startswith("backend ")] == [
        "backend node",
        "backend refuse",
    ]


def test_with_hooks_there_is_one_more_sni_rule_one_more_port_and_one_more_listen():
    assert RemoteTunnel.authorized_line(PUBKEY, hooks=True).startswith(
        'restrict,port-forwarding,permitlisten="127.0.0.1:8443",permitlisten="127.0.0.1:8445",'
    )
    unit = RemoteTunnel.render_unit(BOX, hooks=True)
    assert (
        "-R 127.0.0.1:8445:127.0.0.1:3110" in unit and "-R 127.0.0.1:8443:127.0.0.1:33443" in unit
    )
    config = RemoteBox.haproxy_config(BOX, HOOKS)
    assert f"use_backend hooks if {{ req.ssl_sni -i {HOOKS} }}" in config
    assert "backend hooks\n    server tunnel 127.0.0.1:8445" in config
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
    import os

    assert RemoteHooks.on() == 0
    folder = RemoteSettings.folder()
    if os.name != "nt":
        for name in ("hooks_key.pem", "hooks_secret", "hooks_cert.pem", "hooks.json"):
            assert (folder / name).stat().st_mode & 0o077 == 0, name
    secret = (folder / "hooks_secret").read_text().strip()
    assert len(secret) == 43 and all(c.isalnum() or c in "-_" for c in secret)
    assert json.loads((folder / "hooks.json").read_text(encoding="utf-8")) == {
        "enabled": True,
        "name": HOOKS,
        "port": 3110,
    }
    assert RemoteHooks.on() == 0
    assert (folder / "hooks_secret").read_text(encoding="utf-8").strip() == secret, (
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
        assert json.loads((folder / "hooks.json").read_text(encoding="utf-8")) == {"enabled": False}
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
    assert world.events[:4] == ["restart-chat", "box:upload", "box:script", "tunnel:plain"]
    closed = world.uploads[0]
    assert (
        "hooks" not in closed["haproxy.cfg"].decode()
        and closed["authorized_keys"].decode().count("permitlisten") == 1
    )
    assert not [r for r in world.records if r["name"] == HOOKS], "A, AAAA and CAA are all gone"
    assert [r for r in world.records if r["name"] == BOX], "the box's own records are untouched"
    folder = RemoteSettings.folder()
    assert json.loads((folder / "hooks.json").read_text(encoding="utf-8")) == {"enabled": False}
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
    _store({**_record(), "hooks_name": HOOKS})
    assert RemoteAccess.remove(yes=True) == 0
    assert seen == ["hooks-off", "box"]


# -- status -------------------------------------------------------------------------------------------


def test_status_is_zero_only_when_the_public_handshake_shows_the_current_leaf(
    world, capsys, monkeypatch
):
    assert RemoteHooks.status() == 0 and "hooks: off" in capsys.readouterr().out
    assert RemoteHooks.on() == 0
    unit = Path.home() / "tunnel.service"
    unit.write_text("ExecStart=ssh -R 127.0.0.1:8445:127.0.0.1:3110 box")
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
    unit.write_text("ExecStart=ssh -R 127.0.0.1:8445:127.0.0.1:3110 box")
    assert RemoteHooks.status() == 0
    unit.write_text("ExecStart=ssh -R 127.0.0.1:8443:127.0.0.1:33443 box", encoding="utf-8")
    assert RemoteHooks.status() == 1
    import os

    unit.write_text("ExecStart=ssh -R 127.0.0.1:8445:127.0.0.1:3110 box")
    if os.name != "nt":
        (RemoteSettings.folder() / "hooks_secret").chmod(0o644)
        assert RemoteHooks.status() == 1 and "readable by others" in capsys.readouterr().out


# -- renewal ------------------------------------------------------------------------------------------


def test_renewal_copies_a_new_leaf_for_the_listener_and_sends_nothing_to_the_box(world):
    assert RemoteHooks.on() == 0
    world.uploads.clear()
    world.events.clear()
    assert RemoteHooks.renew(_record()) is True
    assert (RemoteSettings.folder() / "hooks_cert.pem").read_text(encoding="utf-8") == CERT_TEXT
    world.cert = CERT_TEXT.replace("leaf-1", "leaf-2")
    assert RemoteHooks.renew(_record()) is True
    assert "leaf-2" in (RemoteSettings.folder() / "hooks_cert.pem").read_text(encoding="utf-8")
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
    _store({**_record(), "hooks_name": HOOKS})
    assert RemoteAccess.certificate_renew() == 0 and seen == [HOOKS]
    monkeypatch.setattr(RemoteHooks, "renew", classmethod(lambda cls, record: False))
    assert RemoteAccess.certificate_renew() == 1


CLEANUP = {"name": HOOKS, "marker": "m", "removed": {}}


@pytest.mark.parametrize(
    ("latest", "switch", "code"),
    [
        ("off", None, 0),
        ({"dns_name": BOX}, '{"enabled": false}', 0),
        ({"dns_name": BOX}, None, 0),
        ({"dns_name": BOX, "hooks_name": HOOKS}, '{"enabled": false}', 1),
        ("{", '{"enabled": false}', 1),
        ("null", '{"enabled": false}', 1),
        (None, '{"enabled": false}', 1),
        ({"dns_name": BOX, "hooks_name": None}, '{"enabled": false}', 1),
        ({"dns_name": BOX, "hooks_name": ""}, '{"enabled": false}', 1),
        ({"dns_name": BOX, "hooks_name": [HOOKS]}, '{"enabled": false}', 1),
        ({"dns_name": BOX, "hooks_cleanup": {**CLEANUP, "active": True}}, '{"enabled": false}', 1),
        ({"dns_name": BOX, "hooks_cleanup": {**CLEANUP, "active": False}}, '{"enabled": false}', 1),
        ({"dns_name": BOX, "hooks_cleanup": CLEANUP}, '{"enabled": false}', 1),
        ({"dns_name": BOX, "hooks_cleanup": None}, '{"enabled": false}', 1),
        ({"dns_name": BOX, "hooks_cleanup": "odd"}, '{"enabled": false}', 1),
        ({"dns_name": BOX, "hooks_name": HOOKS, "hooks_cleanup": "odd"}, '{"enabled": false}', 1),
        ({"dns_name": BOX}, '{"enabled": true}', 1),
        ({"dns_name": BOX}, "{", 1),
        ({"dns_name": BOX}, "null", 1),
        ({"dns_name": BOX}, "{}", 1),
    ],
    ids=[
        "closed-by-off",
        "closed",
        "closed-without-a-switch",
        "still-on",
        "broken",
        "not-a-record",
        "missing",
        "name-null",
        "name-empty",
        "name-a-list",
        "cleanup-active",
        "cleanup-inactive",
        "cleanup-without-a-state",
        "cleanup-null",
        "cleanup-a-string",
        "name-and-cleanup-a-string",
        "listener-on",
        "listener-broken",
        "listener-null",
        "listener-without-a-state",
    ],
)
def test_a_failed_hooks_renewal_is_excused_only_by_a_record_that_says_the_name_is_closed(
    world, monkeypatch, latest, switch, code
):
    """#3904: closed is a readable record in which nothing is left that can say the name is open."""
    assert RemoteHooks.on() == 0
    file, listener = (RemoteSettings.path(name) for name in ("remote.json", "hooks.json"))
    renew = RemoteHooks.renew

    def meanwhile(cls, record):
        if latest == "off":
            assert RemoteHooks.off() == 0
            return renew(record)
        if latest is None:
            file.unlink()
        else:
            file.write_text(latest if isinstance(latest, str) else json.dumps(latest))
        if switch is None:
            listener.unlink()
        else:
            listener.write_text(switch, encoding="utf-8")
        return renew(record)

    monkeypatch.setattr(RemoteHooks, "renew", classmethod(meanwhile))
    assert RemoteAccess.certificate_renew() == code


ABSENT = object()  # the key is not in the record
NAMES = {
    "no-name": ABSENT,
    "name": HOOKS,
    "name-null": None,
    "name-empty": "",
    "name-zero": 0,
    "name-false": False,
    "name-a-list": [HOOKS],
    "name-an-empty-list": [],
}
# A provider record as `on` writes it down before it deletes it, and what `off` cannot put back.
SAVED = {"type": "A", "name": HOOKS, "content": "192.0.2.99", "ttl": 1, "proxied": True}
SAVED_CAA = {"type": "CAA", "name": HOOKS, "data": {"flags": 0, "tag": "issue", "value": ";"}}
NESTED = {
    "without-its-type": {k: v for k, v in SAVED.items() if k != "type"},
    "type-null": {**SAVED, "type": None},
    "type-a-list": {**SAVED, "type": ["A"]},
    "type-never-displaced": {**SAVED, "type": "TXT"},
    "without-its-name": {k: v for k, v in SAVED.items() if k != "name"},
    "of-another-name": {**SAVED, "name": "other.example.org"},
    "without-its-content": {k: v for k, v in SAVED.items() if k != "content"},
    "content-a-number": {**SAVED, "content": 7},
    "data-a-string": {**SAVED_CAA, "data": "odd"},
    "data-flags-alone": {**SAVED_CAA, "data": {"flags": 0}},
    "data-without-its-value": {**SAVED_CAA, "data": {"flags": 0, "tag": "issue"}},
    "empty": {},
}
# What each cleanup record says: closed (or never opened), open, or nothing that can be trusted.
CLEANUPS = {
    "no-cleanup": (ABSENT, "closed"),
    "never-opened": (CLEANUP, "closed"),  # what `hooks on --staging` leaves
    "inactive": ({**CLEANUP, "active": False}, "closed"),
    "active": ({**CLEANUP, "active": True}, "open"),
    "an-empty-list": ([], "malformed"),
    "a-list": ([CLEANUP], "malformed"),
    "null": (None, "malformed"),
    "an-empty-object": ({}, "malformed"),
    "an-empty-string": ("", "malformed"),
    "a-string": ("odd", "malformed"),
    "zero": (0, "malformed"),
    "false": (False, "malformed"),
    "true": (True, "malformed"),
    "without-its-name": ({"marker": "m", "removed": {}, "active": False}, "malformed"),
    "its-name-empty": ({**CLEANUP, "name": ""}, "malformed"),
    "its-name-a-list": ({**CLEANUP, "name": [HOOKS]}, "malformed"),
    "without-the-marker": ({"name": HOOKS, "removed": {}}, "malformed"),
    "marker-null": ({**CLEANUP, "marker": None}, "malformed"),
    "without-the-removed": ({"name": HOOKS, "marker": "m"}, "malformed"),
    "removed-a-list": ({**CLEANUP, "removed": []}, "malformed"),
    "a-removed-record-a-string": ({**CLEANUP, "removed": {"r1": "odd"}}, "malformed"),
    "never-opened-with-saved": (
        {**CLEANUP, "removed": {"r1": SAVED, "r2": SAVED_CAA}},
        "closed",
    ),
    "active-with-saved": ({**CLEANUP, "removed": {"r1": SAVED}, "active": True}, "open"),
    **{
        f"a-removed-record-{shape}": (
            {**CLEANUP, "removed": {"r1": SAVED, "r2": record}, "active": False},
            "malformed",
        )
        for shape, record in NESTED.items()
    },
    "state-null": ({**CLEANUP, "active": None}, "malformed"),
    "state-zero": ({**CLEANUP, "active": 0}, "malformed"),
    "state-a-string": ({**CLEANUP, "active": "yes"}, "malformed"),
}


def _shape(name, cleanup) -> dict:
    """The record with this hooks name and this cleanup record, each left out when `ABSENT`."""
    fields = {"dns_name": BOX, "hooks_name": name, "hooks_cleanup": cleanup}
    return {key: value for key, value in fields.items() if value is not ABSENT}


def _store(record):
    """The record with the listener's switch as `on` left it, when the record says that a name is open."""
    RemoteSettings.write(record)
    name, journal = record.get("hooks_name"), record.get("hooks_cleanup")
    if name == HOOKS and (not isinstance(journal, dict) or journal.get("active") is True):
        switch = {"enabled": True, "name": name, "port": 3110}
        RemoteSettings.write_private("hooks.json", json.dumps(switch))
    elif RemoteSettings.path("hooks.json").exists():
        RemoteSettings.write_private("hooks.json", '{"enabled": false}')


@pytest.mark.parametrize("cleanup", CLEANUPS)
@pytest.mark.parametrize("name", NAMES)
def test_every_shape_of_the_record_is_judged_by_both_reads_of_the_renewal(
    world, monkeypatch, capsys, name, cleanup
):
    """#3904: the first read tells no hooks name from a malformed one; the last trusts only neither.

    Whatever it says about the hooks name, the control plane's and the relay's certificate are renewed.
    """
    assert RemoteHooks.on() == 0
    opened = _record()
    renewed = []
    monkeypatch.setattr(
        RemoteAccess,
        "_renew_control_plane",
        classmethod(lambda cls, dns_name: renewed.append(dns_name) or True),
    )
    monkeypatch.setattr(
        RemoteRelayCertificate,
        "renew",
        classmethod(lambda cls, record: renewed.append(record["relay_name"]) or True),
    )
    others = {"public_certificate": True, "relay_name": RELAY}
    record = _shape(NAMES[name], CLEANUPS[cleanup][0])
    said = CLEANUPS[cleanup][1]
    first = {"no-name": said == "closed", "name": said == "open"}.get(name, False)

    _store({**record, **others})
    assert RemoteAccess.certificate_renew() == (0 if first else 1), "the first read"
    assert renewed == [BOX, RELAY], "the other certificates are renewed anyway"
    capsys.readouterr()
    _store(record)
    assert RemoteAccess.certificate_renew() == (0 if first else 1), "without other certificates"
    assert ("❌" in capsys.readouterr().out) is not first, "a failure is said"

    def meanwhile(cls, _record):
        RemoteSettings.write(record)
        RemoteSettings.write_private("hooks.json", json.dumps({"enabled": False}))
        return False

    _store(opened)
    monkeypatch.setattr(RemoteHooks, "renew", classmethod(meanwhile))
    closed = name == "no-name" and cleanup == "no-cleanup"
    assert RemoteAccess.certificate_renew() == (0 if closed else 1), "the read after a failure"


def test_the_renewal_does_not_take_another_name_s_cleanup_record(world):
    """#3904: the DNS records of the name could not be put back by `hooks off`."""
    assert RemoteHooks.on() == 0 and RemoteAccess.certificate_renew() == 0
    record = _record()
    record["hooks_cleanup"]["name"] = "other.example.org"
    RemoteSettings.write(record)
    assert RemoteAccess.certificate_renew() == 1


@pytest.mark.parametrize(
    ("cleanup", "code"),
    [
        ({**CLEANUP, "active": True}, 1),
        ("odd", 1),
        ({**CLEANUP, "active": False}, 0),
        (CLEANUP, 0),  # what `hooks on --staging` leaves
    ],
    ids=["active", "a-string", "inactive", "never-opened"],
)
@pytest.mark.parametrize("control_plane", [False, True])
def test_the_daily_renewal_fails_on_a_cleanup_record_that_says_open_without_the_name(
    world, monkeypatch, capsys, cleanup, code, control_plane
):
    """#3904, the first read: the hooks certificate of such a record is not renewed, so it is said."""
    renewed = []
    monkeypatch.setattr(
        RemoteAccess,
        "_renew_control_plane",
        classmethod(lambda cls, dns_name: renewed.append(dns_name) or True),
    )
    record = {"dns_name": BOX, "hooks_cleanup": cleanup}
    RemoteSettings.write({**record, "public_certificate": True} if control_plane else record)
    assert RemoteAccess.certificate_renew() == code
    assert renewed == ([BOX] if control_plane else []), "the other certificates are renewed anyway"
    assert ("remote hooks off" in capsys.readouterr().out) is bool(code)


def test_the_daily_renewal_fails_on_a_record_it_cannot_read(world, capsys):
    """#3904: nothing was renewed, so the timer has to tell the owner; no record at all is no fault."""
    file = RemoteSettings.path("remote.json")
    file.write_text("{", encoding="utf-8")
    assert RemoteAccess.certificate_renew() == 1
    assert "cannot be read" in capsys.readouterr().out
    file.unlink()
    assert RemoteAccess.certificate_renew() == 0


def test_off_closes_the_exposure_of_a_name_that_only_the_cleanup_record_still_has(world, capsys):
    """#3904: what the failed renewal tells the owner to run must not call an open box closed."""
    assert RemoteHooks.on() == 0
    RemoteSettings.write({k: v for k, v in _record().items() if k != "hooks_name"})
    world.box_fail_from = len(world.uploads)
    assert RemoteHooks.off() == 1, "the box did not answer"
    world.box_fail_from = None
    world.uploads.clear()
    assert RemoteHooks.off() == 0 and f"{HOOKS} is closed" in capsys.readouterr().out
    assert "use_backend hooks" not in world.uploads[-1]["haproxy.cfg"].decode()
    assert world.unit_hooks[-1] is False and _listener() is False
    assert RemoteHooks.confirmed_closed()


MALFORMED = [shape for shape, (_, said) in CLEANUPS.items() if said == "malformed"]


# The cleanup record still gives the name, but not what `off` puts back in the DNS.
NAMED = [
    "without-the-marker",
    "marker-null",
    "without-the-removed",
    "removed-a-list",
    "a-removed-record-a-string",
    *(f"a-removed-record-{shape}" for shape in NESTED),
]


@pytest.mark.parametrize("held", [ABSENT, HOOKS], ids=["no-name", "name"])
@pytest.mark.parametrize("cleanup", NAMED)
def test_off_closes_the_exposure_but_not_the_name_without_what_it_puts_back(
    world, capsys, cleanup, held
):
    """#3904: the box and the tunnel are closed all the same, and the DNS records are said to be left."""
    assert RemoteHooks.on() == 0
    _store(_shape(held, {**CLEANUPS[cleanup][0], "active": True}))
    world.unit_hooks.clear()
    assert RemoteHooks.off() == 1 and "the DNS and CAA records" in capsys.readouterr().out
    assert world.unit_hooks == [False] and _listener() is False
    assert "use_backend hooks" not in world.uploads[-1]["haproxy.cfg"].decode()
    assert not RemoteHooks.confirmed_closed()


@pytest.mark.parametrize(
    "cleanup", [s for s in MALFORMED if s not in NAMED and not s.startswith("state-")]
)
def test_off_changes_nothing_for_a_cleanup_record_it_cannot_read(world, capsys, cleanup):
    record = _shape(ABSENT, CLEANUPS[cleanup][0])
    RemoteSettings.write(record)
    assert RemoteHooks.off() == 1 and _record() == record and world.events == []
    assert "broken" in capsys.readouterr().out


@pytest.mark.parametrize("cleanup", [s for s in MALFORMED if s.startswith("state-")])
def test_off_closes_a_name_whose_cleanup_record_has_an_odd_state(world, cleanup):
    """#3904: only `active` is odd, and the name with all that `off` puts back is there."""
    assert RemoteHooks.on() == 0
    state = {**_record()["hooks_cleanup"], "active": CLEANUPS[cleanup][0]["active"]}
    _store(_shape(ABSENT, state))
    world.unit_hooks.clear()
    assert RemoteHooks.off() == 0 and world.unit_hooks == [False]
    assert "use_backend hooks" not in world.uploads[-1]["haproxy.cfg"].decode()
    assert RemoteHooks.confirmed_closed()


@pytest.mark.parametrize("name", [name for name in NAMES if name not in ("no-name", "name")])
def test_off_does_not_call_a_malformed_name_closed(world, capsys, name):
    """#3904: the renewal sends the owner here. Only the cleanup record can still give the name."""
    record = _shape(NAMES[name], ABSENT)
    RemoteSettings.write(record)
    assert RemoteHooks.off() == 1 and _record() == record and world.events == []
    assert "broken" in capsys.readouterr().out
    _store(_shape(NAMES[name], {**CLEANUP, "active": False}))
    assert RemoteHooks.off() == 0 and world.unit_hooks[-1] is False
    assert RemoteHooks.confirmed_closed()


@pytest.mark.parametrize("cleanup", ["an-empty-list", "null", "an-empty-object", "a-string"])
def test_off_closes_the_exposure_of_a_name_whose_cleanup_record_gives_nothing(
    world, capsys, cleanup
):
    """#4144: the name is known, so the box is closed; what `on` displaced is not, so that is said."""
    assert RemoteHooks.on() == 0
    world.records = [r for r in world.records if r["name"] != HOOKS]
    _store(_shape(HOOKS, CLEANUPS[cleanup][0]))
    world.unit_hooks.clear()
    assert RemoteHooks.off() == 1 and "malformed" in capsys.readouterr().out
    assert world.unit_hooks == [False] and _listener() is False
    assert "use_backend hooks" not in world.uploads[-1]["haproxy.cfg"].decode()
    assert not RemoteHooks.confirmed_closed()


# -- a remote.json that is there and cannot be used (trackers #3904, #3974, #4144) --------------------

UNUSABLE = {
    "no-json": "{",
    "not-utf-8": b"\xff\xfe{}",
    "a-list": "[]",
    "null": "null",
    "without-the-box": json.dumps({"hooks_name": HOOKS}),
    "box-a-list": json.dumps({"dns_name": [BOX]}),
    "a-folder": None,
    **{
        f"extra-{t}": f'{{"dns_name": "{BOX}", "x": {t}}}' for t in ("NaN", "Infinity", "-Infinity")
    },
}
# Every command that reads the record, and what it answers without one.
RECORD_COMMANDS = {
    "hooks on": (RemoteHooks.on, 1),
    "hooks off": (RemoteHooks.off, 0),
    "hooks status": (RemoteHooks.status, 0),
    "certificate issue": (RemoteAccess.certificate_issue, 3),
    "certificate renew": (RemoteAccess.certificate_renew, 0),
    "certificate relay": (RemoteAccess.certificate_relay, 3),
    "certificate relay-off": (RemoteAccess.certificate_relay_off, 0),
    "certificate off": (RemoteAccess.certificate_off, 3),
    "setup": (lambda: RemoteAccess.setup(BOX, yes=True), 0),
    "setup --box-only": (lambda: RemoteAccess.setup(BOX, yes=True, box_only=True), 0),
    "setup of another box": (lambda: RemoteAccess.setup(OTHER_BOX, yes=True), 0),
    "remove": (lambda: RemoteAccess.remove(yes=True), 0),
    "status": (RemoteAccess.status, 3),
    "peers": (RemoteAccess.peers, 3),
    "revoke": (lambda: RemoteAccess.revoke("laptop"), 3),
    "code": (RemoteAccess.code, 3),
    "code --bundle-file": (lambda: RemoteAccess.bundle_file("~/bundle.json"), 3),
}


def _spoil(shape):
    """Puts an unusable remote.json in place, and answers how to tell that it was left alone."""
    file = RemoteSettings.path("remote.json")
    if UNUSABLE[shape] is None:
        file.unlink(missing_ok=True)
        file.mkdir()
        return file.is_dir
    content = UNUSABLE[shape]
    content = content if isinstance(content, bytes) else content.encode()
    file.write_bytes(content)
    return lambda: file.read_bytes() == content


@pytest.fixture
def removals(setup_world, monkeypatch):
    """`setup_world` with what `remote remove` takes away written down instead."""
    done = []

    def patch(owner, name, answer):
        monkeypatch.setattr(
            owner, name, classmethod(lambda cls, *a, **k: done.append(name) or answer)
        )

    patch(RemoteBox, "remove", True)
    patch(RemoteTunnel, "remove", None)
    patch(RemoteControlPlane, "stop", True)
    patch(RemoteControlPlane, "remove_proxy", None)
    patch(RemoteNodePeer, "leave", True)
    return done


@pytest.mark.parametrize("shape", UNUSABLE)
@pytest.mark.parametrize("command", RECORD_COMMANDS)
def test_a_record_that_cannot_be_read_is_said_and_nothing_is_changed(
    setup_world, removals, capsys, command, shape
):
    """Unreadable, broken and incomplete are not "not set up", "not on" or a first setup."""
    untouched = _spoil(shape)
    listed = list(setup_world.records)
    assert RECORD_COMMANDS[command][0]() == 1
    out = capsys.readouterr().out
    assert "❌ remote.json cannot be read" in out and "✅" not in out
    assert untouched() and setup_world.events == [] and setup_world.boxes == {}
    assert removals == [] and setup_world.records == listed


@pytest.mark.parametrize("command", RECORD_COMMANDS)
def test_without_a_record_every_command_says_what_it_always_said(
    setup_world, removals, capsys, command
):
    """The control beside it: a file that is not there is remote access that is not set up."""
    RemoteSettings.path("remote.json").unlink()
    run, code = RECORD_COMMANDS[command]
    assert run() == code
    assert "cannot be read" not in capsys.readouterr().out


def test_a_disk_error_is_not_an_absent_record(world, monkeypatch, capsys):
    """#3904: `hooks off` under the lock, with the name still open and the file whole."""
    assert RemoteHooks.on() == 0
    file, read = RemoteSettings.path("remote.json"), Path.read_text
    before = file.read_bytes()

    def read_text(self, *args, **kwargs):
        if self == file:
            raise OSError(5, "Input/output error")
        return read(self, *args, **kwargs)

    with monkeypatch.context() as broken:
        broken.setattr(Path, "read_text", read_text)
        for command in (RemoteHooks.off, RemoteHooks.status, RemoteAccess.certificate_renew):
            capsys.readouterr()
            assert command() == 1
            assert "remote.json cannot be read" in capsys.readouterr().out
    assert file.read_bytes() == before
    assert RemoteHooks.off() == 0 and "hooks_name" not in _record()


@pytest.mark.parametrize("shape", UNUSABLE)
def test_a_purge_goes_on_without_the_record_and_says_what_it_left(
    setup_world, removals, capsys, shape
):
    """#3974: the last way out stays open, but the box and the hooks name are not called removed."""
    _spoil(shape)
    assert RemoteAccess.remove(purge=True, yes=True) == 1
    out = capsys.readouterr().out
    assert "remote.json cannot be read" in out and "✅" not in out
    assert "the box" in out and "hooks" in out and "own peer" in out
    assert "remove" in removals and "stop" in removals
    assert not RemoteSettings.folder().exists()


# -- a hooks cleanup record that is there and cannot be used (tracker #4144) --------------------------


@pytest.mark.parametrize("name", ["no-name", "name", "name-a-list"])
@pytest.mark.parametrize("cleanup", CLEANUPS)
def test_setup_never_takes_a_malformed_cleanup_record_for_none(setup_world, capsys, name, cleanup):
    """#4144: on the same box; the record keeps what it holds, and the box is not deployed again."""
    _store(_shape(NAMES[name], CLEANUPS[cleanup][0]))
    before, said = _record(), CLEANUPS[cleanup][1]
    whole = name != "name-a-list" and said != "malformed" and (name == "name" or said == "closed")
    for box_only in (True, False):
        assert RemoteAccess.setup(BOX, yes=True, box_only=box_only) == (0 if whole else 1)
        out = capsys.readouterr().out
        if whole:
            assert all(_record().get(key) == before.get(key) for key in before)
        else:
            assert "remote hooks off" in out and _record() == before and setup_world.boxes == {}


@pytest.mark.parametrize("name", ["no-name", "name"])
@pytest.mark.parametrize("cleanup", CLEANUPS)
def test_a_switch_to_another_box_never_drops_a_malformed_cleanup_record(
    setup_world, capsys, name, cleanup
):
    """#4144: it was read as absent, or its odd `active` was written over; the switch then went on."""
    _store(_shape(NAMES[name], CLEANUPS[cleanup][0]))
    before, whole = _record(), CLEANUPS[cleanup][1] != "malformed"
    assert RemoteAccess.setup(OTHER_BOX, yes=True) == (0 if whole else 1)
    assert (OTHER_BOX in setup_world.boxes) is whole
    out = capsys.readouterr().out
    assert ("malformed" in out) is not whole and ("remote hooks off" in out) is not whole
    if whole:
        assert "hooks_cleanup" not in _record()
    else:
        assert _record() == before and setup_world.events == []


@pytest.mark.parametrize("name", ["no-name", "name"])
@pytest.mark.parametrize("cleanup", CLEANUPS)
def test_remove_says_a_malformed_cleanup_record(setup_world, removals, capsys, name, cleanup):
    """#4144: nothing goes, or `hooks off`, which it names, would find no box to close."""
    _store(_shape(NAMES[name], CLEANUPS[cleanup][0]))
    before, whole = _record(), CLEANUPS[cleanup][1] != "malformed"
    assert RemoteAccess.remove(yes=True) == (0 if whole else 1)
    out = capsys.readouterr().out
    assert ("malformed" in out) is not whole and ("✅ The box" in out) is whole
    if whole:
        assert removals == ["remove", "remove"], "the box, then the tunnel"
    else:
        assert removals == [] and _record() == before and setup_world.events == []
        assert "remote hooks off" in out


@pytest.mark.parametrize("staging", [False, True])
@pytest.mark.parametrize("name", ["no-name", "name", "name-a-list"])
@pytest.mark.parametrize("cleanup", CLEANUPS)
def test_on_opens_nothing_over_a_malformed_cleanup_record(world, capsys, name, cleanup, staging):
    """#4144: a list or a string ended in a traceback, null was written over."""
    _store(_shape(NAMES[name], CLEANUPS[cleanup][0]))
    before, said = _record(), CLEANUPS[cleanup][1]
    whole = {
        "no-name": said == "closed",
        "name": said in ("closed", "open") and cleanup != "no-cleanup",
    }.get(name, False)
    assert RemoteHooks.on(staging=staging) == (0 if whole else 1)
    out = capsys.readouterr().out
    if not whole:
        assert "remote hooks off" in out and _record() == before and world.events == []


@pytest.mark.parametrize("name", NAMES)
@pytest.mark.parametrize("cleanup", CLEANUPS)
def test_status_says_off_only_when_nothing_is_malformed_or_open(world, capsys, name, cleanup):
    """#3974, #4144: the owner asks here whether the name is open."""
    _store(_shape(NAMES[name], CLEANUPS[cleanup][0]))
    off = name == "no-name" and CLEANUPS[cleanup][1] == "closed"
    assert RemoteHooks.status() == (0 if off else 1)
    out = capsys.readouterr().out
    assert ("hooks: off" in out) is off
    if name not in ("no-name", "name") or CLEANUPS[cleanup][1] == "malformed":
        assert "malformed" in out and "remote hooks off" in out


@pytest.mark.parametrize("switch", ["{", "null", "{}", '{"enabled": "yes"}', None])
def test_a_listener_switch_that_cannot_be_read_does_not_reopen_the_name(
    setup_world, capsys, switch
):
    """#3974: `stays_closed` took it for the open switch of an earlier version."""
    assert RemoteHooks.on() == 0
    file = RemoteSettings.path("hooks.json")
    file.unlink()
    file.mkdir() if switch is None else file.write_text(switch, encoding="utf-8")
    sent = len(setup_world.uploads)
    for command in (RemoteHooks.status, lambda: RemoteAccess.setup(BOX, yes=True)):
        capsys.readouterr()
        assert command() == 1 and "hooks.json cannot be read" in capsys.readouterr().out
    assert len(setup_world.uploads) == sent, "nothing went to the box"


def test_a_failed_rerun_closes_the_name_when_the_record_cannot_be_read_any_more(world, capsys):
    """The closing path does what it can and does not claim that the name stays closed."""
    assert RemoteHooks.on() == 0
    world.fail.add("tunnel")
    _spoil("no-json")
    RemoteHooks.rollback_reopen({"dns_name": BOX, "ssh": "the-box"}, HOOKS)
    out = capsys.readouterr().out
    assert "use_backend hooks" not in world.uploads[-1]["haproxy.cfg"].decode()
    assert _listener() is False
    assert "remote.json" in out and "closed again" not in out


# -- what Cloudflare did not say ----------------------------------------------------------------------


@pytest.mark.parametrize("reply", [(500, {}), (0, {}), (200, {}), (200, {"result": "odd"})])
def test_a_zone_that_could_not_be_read_is_not_a_zone_that_is_not_there(dropped, monkeypatch, reply):
    """`off` looked in the parent's zone then, found no records there and called the name closed."""
    answer = RemotePublicCertificate._cloudflare

    def cloudflare(cls, method, path, body=None):
        if path == f"/zones?name={HOOKS}":
            return reply
        if "/dns_records" in path:
            return 200, {"result": []}
        return answer(method, path, body)

    monkeypatch.setattr(RemotePublicCertificate, "_cloudflare", classmethod(cloudflare))
    assert RemoteHooks.off() == 1 and _record()["hooks_name"] == HOOKS


@pytest.mark.parametrize("lost", ["type", "content"])
def test_on_never_deletes_a_record_that_off_could_not_put_back(world, lost):
    """What `on` writes down is what every later read of the cleanup record asks for."""
    world.add(DISPLACED)
    answer = RemotePublicCertificate._cloudflare

    def cloudflare(cls, method, path, body=None):
        status, body = answer(method, path, body)
        if method == "GET" and isinstance(body.get("result"), list):
            body = {"result": [{k: v for k, v in r.items() if k != lost} for r in body["result"]]}
        return status, body

    world.monkeypatch.setattr(RemotePublicCertificate, "_cloudflare", classmethod(cloudflare))
    assert RemoteHooks.on() == 1
    assert DISPLACED in _hooks_records(world)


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
    target.write_text("x" * 43, encoding="utf-8")
    target.chmod(0o644)
    RemoteSettings.path("hooks_secret").symlink_to(target)
    assert RemoteHooks.on() == 0
    assert not RemoteSettings.path("hooks_secret").is_symlink()
    assert target.read_text() == "x" * 43
    assert RemoteSettings.read_private("hooks_secret") != target.read_text()
    assert target.is_file() if os.name == "nt" else target.stat().st_mode & 0o777 == 0o644


def test_linked_lock_and_status_secret_are_refused(world, tmp_path, capsys):
    target = tmp_path / "target"
    target.write_text("x" * 43)
    RemoteSettings.path("hooks.lock").symlink_to(target)
    with pytest.raises(OSError):
        RemoteHooks.on()
    RemoteSettings.path("hooks.lock").unlink()
    assert RemoteHooks.on() == 0
    unit = Path.home() / "tunnel.service"
    unit.write_text("ExecStart=ssh -R 127.0.0.1:8445:127.0.0.1:3110 box")
    RemoteSettings.path("hooks_secret").unlink()
    RemoteSettings.path("hooks_secret").symlink_to(target)
    assert RemoteHooks.status() == 1 and "readable by others" in capsys.readouterr().out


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


def test_a_secret_that_cannot_be_written_fails_the_node_files_and_leaves_none(
    monkeypatch, tmp_path
):
    """A full disk at the secret is a failed step (False), never a traceback with the files kept."""
    written: list[str] = []
    monkeypatch.setattr(
        RemotePublicCertificate,
        "files",
        classmethod(lambda cls, name: (tmp_path / "c", tmp_path / "k")),
    )
    monkeypatch.setattr(
        RemoteHooks, "_read_file", staticmethod(lambda path, limit, private=False: "x")
    )
    monkeypatch.setattr(
        RemoteSettings, "write_private", classmethod(lambda cls, n, t: written.append(n))
    )

    def disk_full(cls):
        raise OSError(28, "No space left on device")

    monkeypatch.setattr(RemoteHooks, "make_secret", classmethod(disk_full))
    removed: list[bool] = []
    monkeypatch.setattr(
        RemoteHooks, "remove_node_files", classmethod(lambda cls: removed.append(True) or True)
    )
    assert RemoteHooks.write_node_files(HOOKS) is False
    assert removed == [True], "the copied certificate and key are taken away again"


def test_removing_a_name_leaves_the_certificate_of_a_longer_name_alone(monkeypatch, tmp_path):
    """`hooks.example.org` must not take `hooks.example.org.au`'s files with its own."""
    folder = tmp_path / "certificates"
    folder.mkdir()
    mine = [folder / f"{HOOKS}{ext}" for ext in (".crt", ".key", ".issuer.crt", ".json")]
    other = [folder / f"{HOOKS}.au{ext}" for ext in (".crt", ".key")]
    for path in (*mine, *other):
        path.write_text("x")
    monkeypatch.setattr(
        RemotePublicCertificate, "folder", classmethod(lambda cls, staging: tmp_path)
    )
    assert RemoteHooks.remove_certificate(HOOKS)
    assert not any(path.exists() for path in mine)
    assert all(path.exists() for path in other)
    assert RemoteHooks.certificate_files(HOOKS, staging=False) == []


# -- owner-only files on Windows (the tests with stand-ins run everywhere, the last one on Windows) ----


def test_a_private_file_is_closed_to_others_before_its_text_is_written(world, monkeypatch):
    seen: list[tuple[str, int, bool]] = []

    def record(path, *, private):
        seen.append((path.name, path.stat().st_size, private))

    monkeypatch.setattr(remote_settings, "set_windows_acl", record)
    path = RemoteSettings.write_private("hooks_secret", "old\n")
    assert len(seen) == 1 and seen[0][0].startswith(".hooks_secret.")
    assert seen[0][1:] == (0, True), "the access is set while the file is still empty"

    def refused(path, *, private):
        raise OSError(5, "SetNamedSecurityInfoW failed: 5")

    monkeypatch.setattr(remote_settings, "set_windows_acl", refused)
    with pytest.raises(OSError, match="SetNamedSecurityInfoW"):
        RemoteSettings.write_private("hooks_secret", "new\n")
    assert path.read_text() == "old\n"
    assert [p.name for p in path.parent.glob(".hooks_secret.*")] == []


def test_a_path_secret_others_can_read_is_replaced_and_never_reported_private(
    world, monkeypatch, capsys
):
    assert RemoteHooks.on() == 0
    unit = Path.home() / "tunnel.service"
    unit.write_text("ExecStart=ssh -R 127.0.0.1:8445:127.0.0.1:3110 box")
    first = RemoteSettings.read_private("hooks_secret")
    assert RemoteHooks.make_secret() == first and RemoteHooks.status() == 0
    capsys.readouterr()
    # The file's mode stays right: what others may do is the access list's word, as on Windows.
    asked: list[str] = []

    def open_to_others(path):
        asked.append(path.name)
        return (
            len(asked) > 2
        )  # the status and the first read see the loose list, then it is repaired

    monkeypatch.setattr(remote_hooks, "is_private_path", open_to_others)
    assert RemoteHooks.status() == 1
    assert "path secret: missing or readable by others" in capsys.readouterr().out
    second = RemoteHooks.make_secret()
    assert second != first and RemoteSettings.read_private("hooks_secret") == second
    assert asked == ["hooks_secret"] * 3


def test_hooks_do_not_turn_on_while_the_new_secret_is_readable_by_others(world, monkeypatch):
    monkeypatch.setattr(remote_hooks, "is_private_path", lambda path: False)
    assert RemoteHooks.on() == 1
    assert not RemoteSettings.path("hooks_secret").exists()
    assert not RemoteSettings.path("hooks_key.pem").exists()
    assert json.loads(RemoteSettings.path("hooks.json").read_text()) == {"enabled": False}


@pytest.mark.skipif(os.name != "nt", reason="a real NTFS access list")
def test_windows_gives_the_secret_an_owner_only_list_and_sees_a_loose_one(world, capsys):
    def grant_users_read(path):
        subprocess.run(
            ["icacls.exe", str(path), "/grant", "*S-1-5-32-545:R"], check=True, capture_output=True
        )

    folder = RemoteSettings.path("hooks_secret").parent
    folder.mkdir(parents=True, exist_ok=True)
    subprocess.run(
        ["icacls.exe", str(folder), "/grant", "*S-1-5-32-545:(OI)(CI)R"],
        check=True,
        capture_output=True,
    )
    assert RemoteHooks.on() == 0
    for name in ("hooks_secret", "hooks_key.pem"):
        assert remote_hooks.is_private_path(RemoteSettings.path(name)), name
    first = RemoteHooks.make_secret()
    grant_users_read(RemoteSettings.path("hooks_secret"))
    RemoteHooks.status()
    assert "path secret: missing or readable by others" in capsys.readouterr().out
    assert RemoteHooks.make_secret() != first
    RemoteHooks.status()
    assert "path secret: present, private" in capsys.readouterr().out


# -- KW6-R5: a setup rerun keeps an on hooks name --------------------------------------------------


def test_a_setup_rerun_on_the_same_box_carries_the_hooks_name_and_another_box_does_not():
    old = {"dns_name": BOX, "hooks_name": HOOKS, "public_certificate": True, "relay_name": RELAY}
    assert RemoteAccess._carried(old, BOX)["hooks_name"] == HOOKS
    assert RemoteAccess._carried(old, BOX)["relay_name"] == RELAY
    assert "hooks_name" not in RemoteAccess._carried(old, "other.example.org")
    assert RemoteAccess._carried(None, BOX) == {}
    assert RemoteAccess._carried({"dns_name": BOX}, BOX) == {}


RERUN = {
    "dns_name": BOX,
    "ssh_to": "the-box",
    "existing": {"dns_name": BOX, "hooks_name": HOOKS},
}


def test_a_failed_rerun_says_so_when_the_box_cannot_take_the_rule_back_out(world, capsys):
    assert RemoteHooks.on() == 0
    world.fail.update({"tunnel", "box"})
    assert RemoteAccess._stage_tunnel(RERUN) is False
    out = capsys.readouterr().out
    assert "did not confirm its rule is gone" in out and "hooks off" in out
    assert "closed again" not in out


def test_a_failed_rerun_names_the_tunnel_when_only_the_plain_tunnel_fails(world, capsys):
    assert RemoteHooks.on() == 0
    world.fail.add("tunnel")  # neither the second port nor the plain restore works; the box is fine
    assert RemoteAccess._stage_tunnel(RERUN) is False
    out = capsys.readouterr().out
    assert "plain tunnel was not restored" in out and "hooks off" in out
    assert "did not confirm its rule is gone" not in out and "closed again" not in out


def test_stage_tunnel_closes_the_box_again_when_hooks_tunnel_start_fails(world, capsys):
    assert RemoteHooks.on() == 0
    world.events.clear()
    world.uploads.clear()
    world.unit_hooks.clear()

    def tunnel_install(cls, dns_name, hooks=False):
        world.events.append(f"tunnel:{'hooks' if hooks else 'plain'}")
        world.unit_hooks.append(hooks)
        return not hooks

    world.monkeypatch.setattr(RemoteTunnel, "install", classmethod(tunnel_install))
    assert RemoteAccess._stage_tunnel(RERUN) is False
    assert "use_backend hooks" not in world.uploads[-1]["haproxy.cfg"].decode()
    assert world.uploads[-1]["authorized_keys"].decode().count("permitlisten") == 1
    assert world.unit_hooks == [True, False]
    assert "closed again" in capsys.readouterr().out


# -- a whole `remote setup` while a hooks name is on -------------------------------------------------

DISPLACED = {"type": "A", "name": HOOKS, "content": "192.0.2.99", "proxied": True, "comment": "old"}


@pytest.fixture
def setup_world(world, monkeypatch, tmp_path):
    """`world` with the parts of `remote setup` that are not about hooks answered."""
    relay = (tmp_path / "relay.crt", tmp_path / "relay.key")
    for path in relay:
        path.write_text("x", encoding="utf-8")

    def certificates(cls, run):
        run.update(control=relay, relay=relay, secret="s")
        return True

    def control_plane(cls, run):
        run["token"] = "t"
        return True

    def patch(owner, name, function):
        monkeypatch.setattr(owner, name, classmethod(function))

    patch(RemoteAccess, "_node_id", lambda cls: "0123456789ab")
    patch(RemoteAccess, "_stage_certificates", certificates)
    patch(RemoteAccess, "_stage_control_plane", control_plane)
    patch(RemoteAccess, "_join_node", lambda cls, run, peer_name=None: True)
    patch(RemoteAccess, "_refresh_gate_leaf", lambda cls: True)
    patch(RemoteAccess, "_advertise", lambda cls, name: None)
    patch(
        RemoteAccess,
        "_poll_peer_inventory",
        lambda cls, d, t, name, *a: (f"{name}.netbird.selfhosted", False),
    )
    patch(
        RemoteBox,
        "probe",
        lambda cls, d, ssh_to=None: {
            "arch": "arm64",
            "root": "yes",
            "packages": "apt",
            "host_key": "ssh-ed25519 AAAA",
        },
    )
    patch(RemoteBox, "relay_binary", lambda cls, arch: b"relay")
    patch(RemoteTunnel, "write_known_host", lambda cls, *a: None)
    return world


def _hooks_open_on(world, box):
    """Whether the box's last files carry the hooks rule or the second `permitlisten`."""
    files = world.boxes[box]
    return (
        b"use_backend hooks" in files["haproxy.cfg"]
        or files["authorized_keys"].count(b"permitlisten") > 1
    )


def _listener():
    return json.loads(RemoteSettings.path("hooks.json").read_text(encoding="utf-8"))["enabled"]


def _hooks_records(world):
    return [{k: v for k, v in r.items() if k != "id"} for r in world.records if r["name"] == HOOKS]


@pytest.mark.parametrize("box_only", [False, True])
def test_after_a_setup_rerun_the_hooks_name_still_renews_and_closes(setup_world, box_only):
    setup_world.add(DISPLACED)
    if box_only:
        RemoteSettings.write({"dns_name": BOX, "ssh": "the-box", "box_only": True})
    assert RemoteHooks.on() == 0
    assert RemoteAccess.setup(BOX, yes=True, box_only=box_only) == 0
    assert _hooks_open_on(setup_world, "the-box") and setup_world.unit_hooks[-1] is True
    assert RemoteHooks.renew(_record()) is True
    assert RemoteHooks.off() == 0
    assert _hooks_records(setup_world) == [DISPLACED], "the record `on` displaced is back"
    assert not {"hooks_name", "hooks_cleanup"} & set(_record())


def test_a_setup_rerun_keeps_the_cleanup_of_an_on_that_did_not_finish(setup_world):
    setup_world.add(DISPLACED)
    assert RemoteHooks.on(staging=True) == 0
    assert RemoteAccess.setup(BOX, yes=True) == 0
    assert RemoteHooks.off() == 0
    assert _hooks_records(setup_world) == [DISPLACED]


def test_a_name_closed_while_setup_asks_is_not_opened_again(setup_world, monkeypatch):
    assert RemoteHooks.on() == 0
    monkeypatch.setattr(
        RemoteAccess, "_confirm", classmethod(lambda cls, question: RemoteHooks.off() == 0)
    )
    assert RemoteAccess.setup(BOX) == 0
    assert not _hooks_open_on(setup_world, "the-box") and setup_world.unit_hooks[-1] is False
    assert not {"hooks_name", "hooks_cleanup"} & set(_record())


def test_hooks_off_during_a_setup_waits_and_then_closes(setup_world, monkeypatch, capsys):
    assert RemoteHooks.on() == 0
    result: list[int] = []
    closing = threading.Thread(target=lambda: result.append(RemoteHooks.off()))
    waited: list[bool] = []

    def control_plane(cls, run):
        run["token"] = "t"
        closing.start()
        closing.join(1)
        waited.append(closing.is_alive())
        return True

    monkeypatch.setattr(RemoteAccess, "_stage_control_plane", classmethod(control_plane))
    assert RemoteAccess.setup(BOX, yes=True) == 0
    closing.join(30)
    assert result == [0] and not _hooks_open_on(setup_world, "the-box")
    assert setup_world.unit_hooks[-1] is False and _listener() is False
    assert not {"hooks_name", "hooks_cleanup"} & set(_record())
    assert waited == [True] and "waiting" in capsys.readouterr().out


@pytest.mark.parametrize("box_only", [False, True])
def test_a_switch_to_another_box_closes_the_old_boxs_hooks_name(setup_world, box_only, capsys):
    setup_world.add(DISPLACED)
    assert RemoteHooks.on() == 0
    assert RemoteAccess.setup(OTHER_BOX, yes=True, box_only=box_only) == 0
    assert not _hooks_open_on(setup_world, "the-box")
    assert not _hooks_open_on(setup_world, OTHER_BOX)
    assert setup_world.unit_hooks[-1] is False and _listener() is False
    assert _hooks_records(setup_world) == [DISPLACED]
    record = _record()
    assert record["dns_name"] == OTHER_BOX and not {"hooks_name", "hooks_cleanup"} & set(record)
    assert f"{HOOKS} is closed" in capsys.readouterr().out


def test_a_switch_stops_and_says_so_when_the_old_box_does_not_close(setup_world, capsys):
    assert RemoteHooks.on() == 0
    setup_world.dead_boxes.add("the-box")
    assert RemoteAccess.setup(OTHER_BOX, yes=True) == 1
    out = capsys.readouterr().out
    assert f"{HOOKS} may still be open on {BOX}" in out and "remote hooks off" in out
    assert OTHER_BOX not in setup_world.boxes, "nothing went to the new box"
    record = _record()
    assert record["dns_name"] == BOX and record["hooks_name"] == HOOKS
    assert _listener() is False and setup_world.unit_hooks[-1] is False
    setup_world.dead_boxes.clear()
    assert RemoteAccess.setup(OTHER_BOX, yes=True) == 0
    assert not _hooks_open_on(setup_world, "the-box") and "hooks_name" not in _record()


@pytest.mark.parametrize("journal", [True, False])
@pytest.mark.parametrize("rollback", ["closed", "box fails", "tunnel fails", "both fail"])
def test_a_rerun_whose_tunnel_fails_leaves_the_name_closed_until_hooks_on(
    setup_world, monkeypatch, capsys, rollback, journal
):
    assert RemoteHooks.on() == 0
    if not journal:  # a record a 0.9.11 setup wrote
        RemoteSettings.write({k: v for k, v in _record().items() if k != "hooks_cleanup"})
    secret = RemoteSettings.read_private("hooks_secret")
    setup_world.events.clear()

    def tunnel_install(cls, dns_name, hooks=False):
        if rollback in ("box fails", "both fail"):
            setup_world.fail.add("box")
        return not hooks and rollback in ("closed", "box fails")

    with monkeypatch.context() as broken:
        broken.setattr(RemoteTunnel, "install", classmethod(tunnel_install))
        assert RemoteAccess.setup(BOX, yes=True) == 1
    setup_world.fail.clear()
    out = capsys.readouterr().out
    assert HOOKS in out and ("closed again" in out) is (rollback == "closed")
    assert ("run `ragon-admin remote hooks off`" in out) is (rollback != "closed")
    assert _listener() is False and "restart-chat" in setup_world.events
    assert RemoteHooks.status() == 1
    status = capsys.readouterr().out
    assert RemoteAccess.setup(BOX, yes=True) == 0
    again = capsys.readouterr().out
    assert "closed" in status and "stays closed" in again
    for said in (status, again, *([out] if rollback == "closed" else [])):
        assert ("`ragon-admin remote hooks on` opens it" in said) is journal
        assert ("no cleanup record" in said) is not journal
    assert not _hooks_open_on(setup_world, "the-box") and setup_world.unit_hooks[-1] is False
    assert _listener() is False
    if journal:
        assert RemoteHooks.on() == 0 and _hooks_open_on(setup_world, "the-box")
        assert RemoteSettings.read_private("hooks_secret") == secret, "the skill URL stays"
        assert RemoteHooks.off() == 0
    else:
        assert "remote hooks off" in status, "the way out"
        assert RemoteHooks.on() == 1, "not before `off` closed it"


def test_a_failed_rerun_on_a_full_disk_still_closes_the_box_and_says_what_is_left(
    setup_world, monkeypatch, capsys
):
    assert RemoteHooks.on() == 0

    def disk_full(cls, *args):
        raise OSError(28, "No space left on device")

    def tunnel_install(cls, dns_name, hooks=False):
        if hooks:
            monkeypatch.setattr(RemoteSettings, "write_private", classmethod(disk_full))
            return False
        raise OSError(28, "No space left on device")

    monkeypatch.setattr(RemoteTunnel, "install", classmethod(tunnel_install))
    assert RemoteAccess.setup(BOX, yes=True) == 1
    out = capsys.readouterr().out
    assert "the listener was not switched off" in out and "plain tunnel was not restored" in out
    assert "may still be open" in out and "closed again" not in out
    assert not _hooks_open_on(setup_world, "the-box"), "the box is closed all the same"


def test_a_setup_rerun_does_not_open_a_name_that_off_has_half_closed(setup_world):
    assert RemoteHooks.on() == 0
    setup_world.cloudflare_delete_fails = True
    assert RemoteHooks.off() == 1
    assert RemoteAccess.setup(BOX, yes=True) == 0
    assert not _hooks_open_on(setup_world, "the-box") and setup_world.unit_hooks[-1] is False
    setup_world.cloudflare_delete_fails = False
    assert RemoteHooks.off() == 0 and _hooks_records(setup_world) == []


# -- the certificate commands beside a hooks command (tracker #2812) ----------------------------------

CERTIFICATE_COMMANDS = {
    "issue": RemoteAccess.certificate_issue,
    "renew": RemoteAccess.certificate_renew,
    "relay": RemoteAccess.certificate_relay,
    "relay-off": RemoteAccess.certificate_relay_off,
    "off": RemoteAccess.certificate_off,
}


@pytest.mark.parametrize("command", CERTIFICATE_COMMANDS)
def test_a_certificate_command_never_brings_back_a_hooks_name_closed_meanwhile(
    world, monkeypatch, tmp_path, command
):
    """`hooks off` starts as soon as the command has read `remote.json`, and has the last word."""

    def patch(owner, name, function):
        monkeypatch.setattr(owner, name, classmethod(function))

    leaf = (tmp_path / "leaf.crt", tmp_path / "leaf.key")
    for path in (
        *leaf,
        *(RemoteSettings.path("certs", f"control-plane.{e}") for e in ("crt", "key")),
    ):
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text("x", encoding="utf-8")
    patch(RemoteRelayCertificate, "obtain", lambda cls, *a, **k: True)
    patch(RemoteRelayCertificate, "_point_management", lambda cls, dns_name: True)
    patch(RemoteCertificateAuthority, "issue", lambda cls, *a: leaf)
    patch(RemoteBox, "update_relay", lambda cls, *a: True)
    patch(RemoteBox, "_handshake", lambda cls, *a, **k: VERIFIED)
    patch(RemotePublicCertificate, "serve", lambda cls, *a: True)
    patch(RemotePublicCertificate, "due", lambda cls, name: False)
    relay = RemoteSettings.default_relay_name(BOX)
    for path in RemotePublicCertificate.files(relay):
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(CERT_TEXT, encoding="utf-8")
    assert RemoteHooks.on() == 0
    patch(RemotePublicCertificate, "obtain", lambda cls, *a, **k: True)
    patch(RemotePublicCertificate, "describe", lambda cls, path: None)
    RemoteSettings.write({**_record(), "public_certificate": True, "relay_name": relay})

    result: list[int] = []
    settled = threading.Event()
    say, read = remote_hooks._say, RemoteSettings.read

    def close():
        result.append(RemoteHooks.off())
        settled.set()

    closing = threading.Thread(target=close)

    def saying(text):
        say(text)
        if "waiting" in text:
            settled.set()

    def reading(cls):
        record = read()
        if threading.current_thread() is not closing and closing.ident is None:
            closing.start()
            assert settled.wait(30)
        return record

    monkeypatch.setattr(remote_hooks, "_say", saying)
    patch(RemoteSettings, "read", reading)
    assert CERTIFICATE_COMMANDS[command]() == 0
    closing.join(30)
    record = read()
    assert result == [0] and not {"hooks_name", "hooks_cleanup"} & set(record)
    assert bool(record.get("public_certificate")) is (command != "off")
    assert ("relay_name" in record) is (command != "relay-off")


# -- a name without its cleanup record (tracker #2811) ------------------------------------------------


@pytest.fixture
def dropped(world):
    """An open hooks name whose cleanup record a 0.9.11 `remote setup` left out."""
    data = {"flags": 0, "tag": "iodef", "value": "mailto:a@example.org"}
    content = '0 iodef "mailto:a@example.org"'  # the provider's own rendering of the data
    world.add({"type": "CAA", "name": HOOKS, "content": content, "data": data})
    assert RemoteHooks.on() == 0
    RemoteSettings.write({k: v for k, v in _record().items() if k != "hooks_cleanup"})
    return world


def test_off_closes_a_name_without_cleanup_record_once_its_dns_records_are_gone(dropped, capsys):
    before = _hooks_records(dropped)
    assert before and RemoteHooks.renew(_record()) is False
    assert "remote hooks off" in capsys.readouterr().out, "a failed renewal says the way out"
    assert RemoteHooks.off() == 1
    said = capsys.readouterr().out
    assert _hooks_records(dropped) == before, "nothing proves these records are ragon's"
    for item in before:
        assert f"{item['type']} {item.get('content') or json.dumps(item['data'])}" in said
    assert _listener() is False and dropped.unit_hooks[-1] is False, "the exposure is closed"
    assert _record()["hooks_name"] == HOOKS

    dropped.records = [r for r in dropped.records if r["name"] != HOOKS]
    assert RemoteHooks.off() == 0
    assert "hooks_name" not in _record() and f"{HOOKS} is closed" in capsys.readouterr().out
    assert RemoteHooks.on() == 0 and RemoteHooks.renew(_record()) is True


def test_off_without_cleanup_record_does_not_take_an_unread_dns_list_for_an_empty_one(
    dropped, monkeypatch
):
    dropped.records = [r for r in dropped.records if r["name"] != HOOKS]
    answer = RemotePublicCertificate._cloudflare

    def cloudflare(cls, method, path, body=None):
        return (500, {}) if "type=CAA" in path else answer(method, path, body)

    monkeypatch.setattr(RemotePublicCertificate, "_cloudflare", classmethod(cloudflare))
    assert RemoteHooks.off() == 1 and _record()["hooks_name"] == HOOKS
