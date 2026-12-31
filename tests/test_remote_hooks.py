"""The hooks name (KAKAO_WECHAT §4, row KW6): `remote hooks on|off|status`, against stand-ins.

Cloudflare is an in-memory zone, lego writes a certificate file, the box is a recorder of the archives
and scripts sent to it, `systemctl` and the public handshake are fakes. Nothing touches a network, a
real box or the machine's units.
"""

import argparse
import io
import json
import os
import re
import subprocess
import sys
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
from dreamference.remote.remote_relay_certificate import RemoteRelayCertificate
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
                return 200, {"result": found, "result_info": {"total_count": len(found)}}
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
    assert world.events[:3] == ["box:upload", "box:script", "tunnel:plain"]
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
    # The step without the lock, which `remove` holds itself.
    monkeypatch.setattr(RemoteHooks, "_off", classmethod(lambda cls: seen.append("hooks-off") or 0))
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


@pytest.mark.parametrize("old_key_exists", [True, False], ids=["stale-key", "missing-key"])
def test_renew_repairs_a_certificate_left_without_its_key(world, monkeypatch, old_key_exists):
    assert RemoteHooks.on() == 0
    key = RemoteSettings.folder() / "hooks_key.pem"
    if old_key_exists:
        RemoteSettings.write_private("hooks_key.pem", KEY_TEXT.replace("key-1", "key-0"))
    else:
        key.unlink()
    world.cert = CERT_TEXT.replace("leaf-1", "leaf-2")
    write = RemoteSettings.write_private.__func__

    def disk_full_at_the_key(cls, name, text):
        if name == "hooks_key.pem":
            raise OSError("no space left on device")
        return write(cls, name, text)

    with monkeypatch.context() as once:
        once.setattr(RemoteSettings, "write_private", classmethod(disk_full_at_the_key))
        assert RemoteHooks.renew(_record()) is False
    assert RemoteHooks.renew(_record()) is True
    assert key.read_text(encoding="utf-8") == KEY_TEXT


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

OTHER_BOX = "remote2.example.org"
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


LATER = {
    "future_option": {"values": [False, None, 0]},
    "future_off": False,
    "future_name": "café 😀",
    "future_id": 9007199254740993,
}  # a later version's fields


@pytest.mark.parametrize("peer", [{}, {"node_peer": True, "peer_check_pending": True}])
@pytest.mark.parametrize("box_only", [False, True])
def test_setup_preserves_unknown_fields_only_for_the_same_box(setup_world, box_only, peer):
    RemoteSettings.write({"dns_name": BOX, "box_only": not peer, **peer, **LATER})
    assert RemoteAccess.setup(BOX, yes=True, box_only=box_only) == 0
    record = _record()
    assert {key: record.get(key) for key in LATER} == LATER
    if not box_only:
        assert record["node_peer"] is True
        assert not {"box_only", "peer_check_pending"} & set(record), (
            "this version's own are rebuilt"
        )
    assert RemoteAccess.setup(OTHER_BOX, yes=True, box_only=box_only) == 0
    assert not set(LATER) & set(_record())


def test_listener_rewrites_preserve_unknown_fields(world):
    switch = RemoteSettings.path("hooks.json")
    switch.write_text(json.dumps({"enabled": False, **LATER}), encoding="utf-8")
    assert RemoteHooks.on() == 0
    opened = {"enabled": True, "name": HOOKS, "port": 3110, **LATER}
    assert json.loads(switch.read_text(encoding="utf-8")) == opened
    assert RemoteHooks.off() == 0
    assert json.loads(switch.read_text(encoding="utf-8")) == {"enabled": False, **LATER}


def test_the_rollback_of_a_rerun_preserves_the_listeners_unknown_fields(setup_world, monkeypatch):
    assert RemoteHooks.on() == 0
    switch = RemoteSettings.path("hooks.json")
    opened = json.loads(switch.read_text(encoding="utf-8"))
    switch.write_bytes(_raw({**opened, **LATER}))
    monkeypatch.setattr(
        RemoteTunnel, "install", classmethod(lambda cls, dns_name, hooks=False: not hooks)
    )
    assert RemoteAccess.setup(BOX, yes=True) == 1
    assert json.loads(switch.read_text(encoding="utf-8")) == {"enabled": False, **LATER}


def _raw(fields):
    """The switch as a writer that does not escape (the listener's own language) leaves it."""
    return json.dumps(fields, ensure_ascii=False, separators=(",", ":")).encode()


def _opened(**extra):
    return {"enabled": True, "name": HOOKS, "port": 3110, **extra}


def test_listener_rewrites_preserve_literal_utf_8(world):
    switch = RemoteSettings.path("hooks.json")
    switch.write_bytes(_raw({"enabled": False, **LATER}))
    assert "café 😀".encode() in switch.read_bytes()
    assert RemoteHooks.on() == 0
    assert json.loads(switch.read_bytes()) == _opened(**LATER)
    switch.write_bytes(_raw(_opened(**LATER)))
    assert RemoteHooks.write_node_files(HOOKS), "a renewal's copy"
    assert json.loads(switch.read_bytes()) == _opened(**LATER)
    switch.write_bytes(_raw(_opened(**LATER)))
    assert RemoteHooks.off() == 0
    assert json.loads(switch.read_bytes()) == {"enabled": False, **LATER}


@pytest.mark.parametrize("letter", ["x", "é"])
def test_the_switch_goes_on_up_to_the_listeners_limit_and_not_past_it(world, letter, caplog):
    """The listener reads at most 4096 bytes (ragon-rs/chat/src/hooks.rs)."""
    switch = RemoteSettings.path("hooks.json")
    room = 4096 - len(_raw(_opened(future=""))) - 1  # the newline
    fits = letter * (room // len(letter.encode())) + "x" * (room % len(letter.encode()))
    switch.write_bytes(_raw({"enabled": False, "future": fits}))
    assert RemoteHooks.on() == 0
    assert switch.stat().st_size == 4096
    assert json.loads(switch.read_bytes()) == _opened(future=fits)
    assert RemoteHooks.off() == 0
    assert json.loads(switch.read_bytes()) == {"enabled": False, "future": fits}

    switch.write_bytes(_raw({"enabled": False, "future": fits + "x"}))
    before = switch.read_bytes()
    assert RemoteHooks.on() == 1
    assert switch.read_bytes() == before, "nothing is changed when it cannot fit"
    assert "4096" in caplog.text and "hooks.json" in caplog.text
    for name in ("hooks_cert.pem", "hooks_key.pem", "hooks_secret"):
        assert not RemoteSettings.path(name).exists(), name
    assert RemoteHooks.off() == 0
    assert json.loads(switch.read_bytes()) == {"enabled": False, "future": fits + "x"}


NUMBERS = (
    (
        Path(__file__).resolve().parents[1]
        / "ragon-rs/remote-node/tests/fixtures/extension-numbers.txt"
    )
    .read_text()
    .splitlines()
)


def _with_numbers(path, numbers):
    fields = path.read_bytes().strip()[:-1]
    extension = b'"future":{"values":[' + ",".join(numbers).encode() + b"]}"
    path.write_bytes(fields + b"," + extension + b"}")


def _assert_numbers(path, numbers):
    written = path.read_bytes()
    tokens = re.search(rb'"values"\s*:\s*\[([^\]]*)\]', written)
    assert tokens, written
    assert [part.strip().decode() for part in tokens[1].split(b",")] == numbers


@pytest.fixture
def numeric_record(setup_world):
    path = RemoteSettings.path("remote.json")
    numbers = [*NUMBERS, "-0", "1.2300e+02"]
    _with_numbers(path, numbers)
    return path, numbers


@pytest.mark.parametrize("constant", ["Infinity", "-Infinity", "NaN"])
def test_setup_refuses_a_legacy_record_with_a_constant_json_does_not_have(
    setup_world, capsys, constant
):
    # Earlier writers could put a nonstandard constant on disk when an exponent overflowed. The native
    # programs never read such a record; it is named now, and never replaced as if there were none.
    path = RemoteSettings.path("remote.json")
    _with_numbers(path, [constant, *NUMBERS])
    before = path.read_bytes()
    assert RemoteAccess.setup(BOX, yes=True) == 1
    assert path.read_bytes() == before and setup_world.uploads == []
    said = capsys.readouterr().out
    assert str(path) in said and constant in said


def test_setup_preserves_a_whole_number_beyond_the_interpreter_conversion_limit(setup_world):
    path = RemoteSettings.path("remote.json")
    number = "9" * 5000
    _with_numbers(path, [number])
    assert RemoteAccess.setup(BOX, yes=True) == 0
    _assert_numbers(path, [number])


def test_remote_writers_keep_number_text(numeric_record, setup_world):
    for box_only in (True, False):
        assert RemoteAccess.setup(BOX, yes=True, box_only=box_only) == 0
        _assert_numbers(*numeric_record)


def test_hooks_journal_writers_keep_number_text(numeric_record, setup_world):
    setup_world.add(DISPLACED)
    assert RemoteHooks.on() == 0
    assert _record()["hooks_cleanup"]["removed"], (
        "the certificate writer journaled a displaced record"
    )
    _assert_numbers(*numeric_record)
    assert RemoteHooks.off() == 0
    _assert_numbers(*numeric_record)


def test_control_plane_writers_keep_number_text(numeric_record, monkeypatch):
    monkeypatch.setattr(RemotePublicCertificate, "obtain", classmethod(lambda cls, *a, **kw: True))
    monkeypatch.setattr(RemotePublicCertificate, "describe", classmethod(lambda cls, *a: None))
    monkeypatch.setattr(RemotePublicCertificate, "due", classmethod(lambda cls, *a: False))
    monkeypatch.setattr(RemotePublicCertificate, "serve", classmethod(lambda cls, *a: True))
    RemoteSettings.write_private("certs/control-plane.crt", CERT_TEXT)
    RemoteSettings.write_private("certs/control-plane.key", KEY_TEXT)
    assert RemoteAccess.certificate_issue() == 0
    _assert_numbers(*numeric_record)
    assert RemoteAccess.certificate_off() == 0
    _assert_numbers(*numeric_record)


@pytest.mark.parametrize("verified", [False, True])
def test_relay_writers_keep_number_text(numeric_record, monkeypatch, verified):
    from dreamference.remote.remote_certificate_authority import RemoteCertificateAuthority
    from dreamference.remote.remote_relay_certificate import RemoteRelayCertificate

    cert, key = RemotePublicCertificate.files(RELAY)
    cert.parent.mkdir(parents=True, exist_ok=True)
    cert.write_text(CERT_TEXT)
    key.write_text(KEY_TEXT)
    monkeypatch.setattr(RemoteBox, "update_relay", classmethod(lambda cls, *a: True))
    reply = "verified" if verified else "foreign"
    monkeypatch.setattr(RemoteBox, "_handshake", classmethod(lambda cls, *a, **kw: reply))
    assert RemoteRelayCertificate.push(_record(), RELAY) is verified
    _assert_numbers(*numeric_record)
    monkeypatch.setattr(
        RemoteCertificateAuthority, "issue", classmethod(lambda cls, *a: (cert, key))
    )
    monkeypatch.setattr(
        RemoteRelayCertificate, "_point_management", classmethod(lambda cls, *a: True)
    )
    assert RemoteRelayCertificate.off(_record())
    _assert_numbers(*numeric_record)


@pytest.mark.parametrize("number", [*NUMBERS, "-0", "1.2300e+02", "1" + "0" * 400])
def test_listener_writers_keep_number_text(world, number, caplog):
    assert RemoteHooks.on() == 0
    switch = RemoteSettings.path("hooks.json")
    _with_numbers(switch, [number])
    before = switch.read_bytes()
    if number in {"1e400", "1" + "0" * 400}:
        assert not RemoteHooks.write_node_files(HOOKS)
        assert switch.read_bytes() == before and "hooks.json" in caplog.text
    else:
        assert RemoteHooks.write_node_files(HOOKS)
        assert not RemoteHooks.stays_closed({})
        _assert_numbers(switch, [number])
    RemoteHooks.rollback_reopen(_record(), HOOKS)
    _assert_numbers(switch, [number])
    assert b'"enabled":false' in switch.read_bytes()
    assert RemoteHooks.stays_closed({})
    assert RemoteHooks.off() == 0
    _assert_numbers(switch, [number])
    assert RemoteHooks.stays_closed({})
    assert b'"enabled":false' in switch.read_bytes()
    for filename in ("hooks_cert.pem", "hooks_key.pem", "hooks_secret"):
        assert not RemoteSettings.path(filename).exists()


@pytest.mark.parametrize(
    "extension",
    [
        b'"future":{"$serde_json::private::Number":"1"}',
        b'"future":[{"a":{"$serde_json::private::Number":"1e400"}}]',
        b'"$serde_json::private::Number":"1"',
    ],
)
def test_a_switch_the_listener_refuses_is_not_opened(world, extension, caplog):
    assert RemoteHooks.on() == 0
    switch = RemoteSettings.path("hooks.json")
    switch.write_bytes(switch.read_bytes().strip()[:-1] + b"," + extension + b"}")
    before = switch.read_bytes()
    assert not RemoteHooks.write_node_files(HOOKS)
    assert switch.read_bytes() == before and "hooks.json" in caplog.text


@pytest.mark.parametrize("rollback", [False, True])
@pytest.mark.parametrize("owned", [b"", b'"enabled":true,'])
def test_a_switch_with_no_room_for_the_off_field_is_still_switched_off(world, rollback, owned):
    assert RemoteHooks.on() == 0
    switch = RemoteSettings.path("hooks.json")
    extension = b'"future":"' + b"x" * (4096 - len(owned) - len(b'{"future":""}')) + b'"'
    switch.write_bytes(b"{" + owned + extension + b"}")
    assert switch.stat().st_size == 4096
    if rollback:
        RemoteHooks.rollback_reopen(_record(), HOOKS)
    else:
        assert RemoteHooks.off() == 0
        for filename in ("hooks_cert.pem", "hooks_key.pem", "hooks_secret"):
            assert not RemoteSettings.path(filename).exists()
    written = switch.read_bytes()
    assert written == b"{" + extension + b"}"
    assert len(written) <= 4096
    assert RemoteHooks.stays_closed({}), "even without the cleanup journal"


def test_the_switch_takes_the_deepest_nesting_the_listener_reads(world):
    switch = RemoteSettings.path("hooks.json")
    switch.write_bytes(b'{"enabled":false,"future":' + b"[" * 126 + b"]" * 126 + b"}")
    assert RemoteHooks.on() == 0
    assert b"[" * 126 in switch.read_bytes()


def test_setup_reads_a_literal_utf_8_record_whatever_the_locale(world):
    """The Rust setup writes other characters as they are, in UTF-8."""
    path = RemoteSettings.path("remote.json")
    path.write_bytes(_raw({"dns_name": BOX, **LATER}))
    code = "from dreamference.remote.remote_settings import RemoteSettings as S\nS.write(S.read())"
    ascii_locale = {"LC_ALL": "C", "PYTHONUTF8": "0", "PYTHONCOERCECLOCALE": "0"}
    ascii_locale["PYTHONPATH"] = str(Path(remote_settings.__file__).parents[2])  # this checkout
    subprocess.run([sys.executable, "-c", code], check=True, env={**os.environ, **ascii_locale})
    assert json.loads(path.read_bytes()) == {"dns_name": BOX, **LATER}


# What the listener's reader (serde_json) refuses though Python's takes it.
UNREADABLE = [
    b'{"future": NaN}',
    b'{"future": -Infinity}',
    b'{"future": "\\ud800"}',
    b'{"future": ' + b"[" * 127 + b"]" * 127 + b"}",
    b'\xef\xbb\xbf{"enabled": true}',
]


@pytest.mark.parametrize("damaged", [b"{", b"[]", b"\xff", b"[" * 4000, b" " * 70000, *UNREADABLE])
def test_a_damaged_listener_switch_refuses_on_and_never_stops_off(world, damaged, caplog):
    assert RemoteHooks.on() == 0
    switch = RemoteSettings.path("hooks.json")
    switch.write_bytes(damaged)
    assert RemoteHooks.write_node_files(HOOKS) is False
    assert switch.read_bytes() == damaged and "hooks.json" in caplog.text
    assert RemoteHooks.off() == 0
    assert json.loads(switch.read_text(encoding="utf-8")) == {"enabled": False}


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


@pytest.mark.parametrize("latest", ["closed", "still-open", "gone"])
def test_a_failed_hooks_renewal_is_excused_only_by_a_record_that_says_closed(
    world, monkeypatch, latest
):
    assert RemoteHooks.on() == 0
    held = _record()

    def renew(cls, record):
        if latest == "gone":
            RemoteSettings.path("remote.json").unlink()
        elif latest == "closed":
            kept = {k: v for k, v in held.items() if k not in ("hooks_name", "hooks_cleanup")}
            RemoteSettings.write(kept)
        return False

    monkeypatch.setattr(RemoteHooks, "renew", classmethod(renew))
    assert RemoteAccess.certificate_renew() == (0 if latest == "closed" else 1)


# -- a name without its cleanup record (tracker #2811) ------------------------------------------------


@pytest.fixture
def dropped(world):
    """An open hooks name whose cleanup record a 0.9.11 `remote setup` left out."""
    contact = "mailto:a@example.org"
    world.add(
        {
            "type": "CAA",
            "name": HOOKS,
            "content": f'0 iodef "{contact}"',
            "data": {"flags": 0, "tag": "iodef", "value": contact},
        }
    )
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


def test_off_does_not_confirm_a_switchs_name_while_the_route_record_is_unusable(world, capsys):
    """The other name may be the public page's: only a usable record of the route can say."""
    RemoteSettings.write_private(
        "hooks.json", json.dumps({"enabled": True, "name": "p.example.org"})
    )
    RemoteSettings.write_private("public-route.json", "{")
    assert RemoteHooks.off() == 1
    said = capsys.readouterr().out
    assert "public-route.json" in said and _listener() is None


@pytest.mark.xfail(strict=True, reason="bug #4929: the daily renewal fails on a closed hooks name")
def test_a_closed_hooks_name_does_not_fail_the_daily_renewal(world, capsys):
    assert RemoteHooks.on() == 0
    record = _record()
    closed = {**record["hooks_cleanup"], "active": False}
    RemoteSettings.write({**record, "hooks_cleanup": closed})
    capsys.readouterr()
    assert RemoteAccess.certificate_renew() == 0
    assert "closed" in capsys.readouterr().out
    assert _record()["hooks_cleanup"] == closed
