"""`ragon-admin web public setup|remove`, and the public route kept by `remote setup` and `remote hooks`."""

import io
import json
import os
import subprocess
import tarfile

import pytest

from dreamference.cli.dreamference_cli_controller import DreamferenceCLIController
from dreamference.remote.remote_access import RemoteAccess
from dreamference.remote.remote_box import READY_MARK, RemoteBox
from dreamference.remote.remote_hooks import RemoteHooks
from dreamference.remote.remote_public_record import RemotePublicRecord
from dreamference.remote.remote_public_route import (
    PUBLIC_READY_MARK,
    PUBLIC_REMOVED_MARK,
    RemotePublicRoute,
)
from dreamference.remote.remote_public_route_record import PublicRouteRecord
from dreamference.remote.remote_public_setup import RemotePublicSetup
from dreamference.remote.remote_settings import BOX_PUBLIC_KEYS, RemoteSettings
from dreamference.remote.remote_tunnel import RemoteTunnel
from tests.test_remote_public_route import linux_box_userland

BOX = "box.example.org"
NAME = "home.example.net"
HOOKS = "hooks.example.org"
KEY = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIExample ragon-tunnel"
FACTS = "arch=x86_64\nroot=yes\npackages=apt\nhost_key=ssh-ed25519 AAAAhost root\n"


class Box:
    """Answers what the node sends over SSH and keeps the uploads and scripts."""

    def __init__(self):
        self.uploads, self.scripts, self.facts, self.fail = [], [], FACTS, False

    def run(self, argv, input_bytes=None, timeout=600):
        if input_bytes is None:
            return subprocess.CompletedProcess(argv, 0, self.facts, "")
        if self.fail:
            return subprocess.CompletedProcess(argv, 255, "", "no route to host")
        if input_bytes[:2] == b"\x1f\x8b":
            with tarfile.open(fileobj=io.BytesIO(input_bytes), mode="r:gz") as archive:
                files = {m.name: archive.extractfile(m).read().decode() for m in archive}
            self.uploads.append(files)
            return subprocess.CompletedProcess(argv, 0, "", "")
        self.scripts.append(input_bytes.decode())
        marks = f"{READY_MARK}\n{PUBLIC_READY_MARK}\n{PUBLIC_REMOVED_MARK}\n"
        return subprocess.CompletedProcess(argv, 0, marks, "")


@pytest.fixture
def box(tmp_path, monkeypatch):
    monkeypatch.setenv("HOME", str(tmp_path))
    config = tmp_path / ".config" / "dreamference" / "config.toml"
    config.parent.mkdir(parents=True)
    config.write_text("[features]\npublic_web = true\n", encoding="utf-8")
    made = Box()
    monkeypatch.setattr(RemoteBox, "_run", staticmethod(made.run))
    monkeypatch.setattr(RemoteTunnel, "public_key", classmethod(lambda cls: KEY))
    return made


def _remote(**more):
    RemoteSettings.write({"dns_name": BOX, "ssh": "my-box", **more})


@pytest.mark.parametrize("text", ["", "[features]\npublic_web = false\n"])
def test_setup_does_nothing_while_the_switch_is_off(box, tmp_path, capsys, text):
    (tmp_path / ".config/dreamference/config.toml").write_text(text, encoding="utf-8")
    _remote()
    assert RemotePublicSetup.setup(NAME, yes=True) == 1
    assert "public_web = true" in capsys.readouterr().out
    assert box.uploads == box.scripts == [] and RemotePublicRecord.read() is None


def test_setup_uses_the_box_of_remote_access_and_remembers_the_route(box):
    _remote()
    assert RemotePublicSetup.setup(NAME, box_log=False, yes=True) == 0
    assert RemotePublicRecord.read() == PublicRouteRecord(BOX, NAME, False, "my-box")
    assert RemotePublicRoute.read_route_secret() in box.uploads[0]["haproxy.cfg"]
    assert not RemoteTunnel.known_hosts().exists(), "remote setup pins its own box"


def test_setup_on_a_box_without_remote_access_pins_its_host_key(box, capsys):
    assert RemotePublicSetup.setup(NAME, yes=True) == 1
    assert "--box" in capsys.readouterr().out
    assert RemotePublicSetup.setup(NAME, box=BOX, yes=True) == 0
    assert RemoteTunnel.known_hosts().read_text() == f"{BOX} ssh-ed25519 AAAAhost\n"


@pytest.mark.parametrize(
    ("facts", "said"),
    [
        ("root=no\npackages=apt\n", "sudo"),
        ("root=yes\npackages=\n", "apt"),
        ("root=yes\npackages=apt\nhost_key=\n", "host key"),
    ],
)
def test_a_box_that_cannot_carry_the_route_is_left_alone(box, capsys, facts, said):
    box.facts = facts
    assert RemotePublicSetup.setup(NAME, box=BOX, yes=True) == 1
    assert said in capsys.readouterr().out
    assert box.uploads == [] and RemotePublicRecord.read() is None


def test_one_box_serves_both_uses(box, capsys):
    _remote()
    assert RemotePublicSetup.setup(NAME, box="other.example.org", yes=True) == 1
    assert BOX in capsys.readouterr().out
    RemotePublicRecord.write(PublicRouteRecord("old.example.org", NAME))
    assert RemotePublicSetup.setup(NAME, yes=True) == 1
    assert "web public remove" in capsys.readouterr().out
    assert box.uploads == []


@pytest.mark.parametrize("hooks", [HOOKS, None])
def test_remote_hooks_keeps_the_public_route(box, hooks):
    _remote()
    assert RemotePublicSetup.setup(NAME, yes=True) == 0
    assert RemoteHooks.update_box(RemoteSettings.read(), hooks)
    sent = box.uploads[-1]
    assert sent["haproxy.cfg"] == RemotePublicRoute.haproxy_config(
        BOX, NAME, True, RemotePublicRoute.read_route_secret(), hooks
    )
    assert ('permitlisten="127.0.0.1:8445"' in sent["authorized_keys"]) is (hooks is not None)
    assert all(f"127.0.0.1:{port}" in sent["authorized_keys"] for port in (8443, 8444, 8480))
    assert 'install -m 0600 "$stage"/haproxy.cfg' in box.scripts[-1]
    assert BOX_PUBLIC_KEYS in box.scripts[-1], "sshd reads the route's own key file"


def _deploy(tmp_path, monkeypatch, hooks=None):
    monkeypatch.setattr(RemoteBox, "relay_binary", classmethod(lambda cls, arch: b"relay"))
    for name in ("crt", "key"):
        (tmp_path / name).write_bytes(b"x")
    return RemoteBox.deploy(
        BOX, "arm64", "apt", "s", tmp_path / "crt", tmp_path / "key", KEY, hooks_name=hooks
    )


def test_remote_setup_run_again_keeps_the_public_route(box, tmp_path, monkeypatch):
    _remote()
    assert _deploy(tmp_path, monkeypatch, HOOKS)
    before = box.uploads[-1], box.scripts[-1]
    assert before[0]["haproxy.cfg"] == RemoteBox.haproxy_config(BOX, HOOKS)
    assert 'install -m 0644 "$stage"/haproxy.cfg' in before[1]
    assert RemotePublicSetup.setup(NAME, yes=True) == 0
    assert _deploy(tmp_path, monkeypatch, None)
    assert f"req.ssl_sni -i {NAME}" in box.uploads[-1]["haproxy.cfg"]
    assert 'permitlisten="127.0.0.1:8444"' in box.uploads[-1]["authorized_keys"]
    assert 'install -m 0600 "$stage"/haproxy.cfg' in box.scripts[-1]


def test_nothing_is_sent_when_the_routes_secret_is_gone(box, tmp_path, monkeypatch):
    _remote()
    assert RemotePublicSetup.setup(NAME, yes=True) == 0
    RemotePublicRoute.route_secret_path().write_text("short\n", encoding="utf-8")
    sent = len(box.uploads)
    assert not RemoteHooks.update_box(RemoteSettings.read(), None)
    assert not _deploy(tmp_path, monkeypatch)
    assert len(box.uploads) == sent


def test_remove_gives_the_box_todays_remote_access_and_forgets_the_route(box):
    _remote()
    assert RemotePublicSetup.setup(NAME, yes=True) == 0
    _remote(hooks_name=HOOKS)
    switch = {"enabled": True, "name": HOOKS, "port": 3110}
    RemoteSettings.write_private("hooks.json", json.dumps(switch))
    assert RemotePublicSetup.remove(yes=True) == 0
    assert box.uploads[-1] == {
        "haproxy.cfg": RemoteBox.haproxy_config(BOX, HOOKS),
        "authorized_keys": RemoteTunnel.authorized_line(KEY, hooks=True) + "\n",
    }
    assert RemotePublicRecord.read() is None and RemotePublicRoute.read_route_secret() is None
    assert RemotePublicSetup.remove(yes=True) == 0, "nothing left is not an error"


def test_a_box_that_does_not_answer_keeps_the_record_unless_it_is_gone(box, capsys):
    assert RemotePublicSetup.setup(NAME, box=BOX, yes=True) == 0
    box.fail = True
    assert RemotePublicSetup.remove(yes=True) == 1
    assert "--box-gone" in capsys.readouterr().out and RemotePublicRecord.read() is not None
    assert RemotePublicSetup.remove(yes=True, box_gone=True) == 0
    assert RemotePublicRecord.read() is None


def test_remove_asks_first(box, monkeypatch):
    assert RemotePublicSetup.setup(NAME, box=BOX, yes=True) == 0
    monkeypatch.setattr("builtins.input", lambda prompt="": "n")
    assert RemotePublicSetup.remove() == 1
    assert RemotePublicRecord.read() is not None


def test_remote_remove_waits_for_the_public_route(box, monkeypatch, capsys):
    _remote()
    assert RemotePublicSetup.setup(NAME, yes=True) == 0
    monkeypatch.setattr(RemoteBox, "remove", classmethod(lambda cls, *a, **k: pytest.fail("ran")))
    assert RemoteAccess.remove(purge=True, yes=True) == 1
    assert "web public remove" in capsys.readouterr().out
    assert RemoteSettings.read() is not None


@pytest.mark.parametrize("text", ["{", "[]", "{}", None])
def test_the_public_route_is_not_touched_while_remote_json_cannot_be_read(box, capsys, text):
    """#3974: the box was taken for one without remote access, and lost its hooks rule."""
    file = RemoteSettings.path("remote.json")

    def spoil():
        file.unlink(missing_ok=True)
        file.mkdir() if text is None else file.write_text(text, encoding="utf-8")

    _remote(hooks_name=HOOKS)
    spoil()
    assert RemotePublicSetup.setup(NAME, box=BOX, yes=True) == 1
    assert "remote.json cannot be read" in capsys.readouterr().out and box.uploads == []
    assert not RemotePublicRoute.setup(BOX, NAME, KEY) and box.uploads == []
    RemotePublicRecord.write(PublicRouteRecord(BOX, NAME))
    assert RemotePublicSetup.remove(yes=True) == 1
    assert "remote.json cannot be read" in capsys.readouterr().out and box.scripts == []
    assert RemotePublicRecord.read() is not None
    assert RemotePublicSetup.remove(yes=True, box_gone=True) == 0, "the box is not asked"


@pytest.mark.parametrize("name", [None, "", [HOOKS], 0])
def test_the_public_route_is_not_touched_over_a_malformed_hooks_name(box, capsys, name):
    """#4144: it was read as no hooks name, and the box's hooks rule went."""
    RemotePublicRecord.write(PublicRouteRecord(BOX, NAME))
    _remote(hooks_name=name)
    assert RemotePublicSetup.remove(yes=True) == 1
    assert "remote hooks off" in capsys.readouterr().out
    assert box.scripts == [] and RemotePublicRecord.read() is not None
    RemotePublicRecord.forget()
    assert RemotePublicSetup.setup(NAME, yes=True) == 1 and box.uploads == []


@pytest.mark.parametrize(
    "text", ["{", "[]", '{"box": "b"}', '{"box": "b.example", "public_name": "x", "box_log": true}']
)
def test_an_unusable_record_is_no_route(box, text):
    RemoteSettings.write_private("public-route.json", text)
    assert RemotePublicRecord.read() is None


def test_the_commands_reach_the_box(box):
    parser = DreamferenceCLIController.build_parser()
    argv = ["web", "public", "setup", "--name", NAME, "--box", BOX, "--ssh", "me", "--no-box-log"]
    assert DreamferenceCLIController._web_public(parser.parse_args([*argv, "--yes"])) == 0
    assert RemotePublicRecord.read() == PublicRouteRecord(BOX, NAME, False, "me")
    args = parser.parse_args(["web", "public", "remove", "--yes"])
    assert DreamferenceCLIController._web_public(args) == 0
    assert RemotePublicRecord.read() is None


@pytest.mark.skipif(not linux_box_userland(), reason="the box scripts need a Linux userland")
def test_removal_leaves_a_relay_that_was_set_up_after_the_route(tmp_path):
    """The route was put on a bare box; `remote setup` then made haproxy and the account its own."""
    root, commands = tmp_path / "box", tmp_path / "bin"
    state, relay, etc = root / "opt/ragon-public-route", root / "opt/ragon-relay", root / "etc"
    for path in (state / "original", relay, etc / "haproxy", etc / "ssh/sshd_config.d", commands):
        path.mkdir(parents=True)
    for name in ("fresh", "new_user"):
        (state / "original" / name).touch()
    for name in ("package", "ufw-80", "ufw-443"):
        (state / name).touch()
    (relay / "MANIFEST").write_text("haproxy=present\n")
    config = etc / "haproxy/haproxy.cfg"
    config.write_text("# ragon-public-route\n")
    (etc / "haproxy/haproxy.cfg.ragon-orig").write_text("# ragon-public-route\n")
    drop, keys = etc / "ssh/sshd_config.d/ragon-tunnel.conf", root / BOX_PUBLIC_KEYS[1:]
    drop.write_text(f"Match User ragon-tunnel\n    AuthorizedKeysFile {keys}\n")
    keys.write_text("line\n")
    for name in ("sshd", "id", "haproxy", "systemctl", "ufw", "userdel", "apt-get"):
        shows = 'echo "ufw allow 80/tcp"; echo "ufw allow 443/tcp"' if name == "ufw" else ":"
        (commands / name).write_text(f'#!/bin/sh\necho "{name} $*" >> "{root}/ran"\n{shows}\n')
        (commands / name).chmod(0o700)
    script = RemotePublicRoute.remove_script()
    for old in ("/opt", "/etc"):
        script = script.replace(old + "/", f"{root}{old}/").replace(
            f"9<{old}\n", f"9<{root}{old}\n"
        )
    done = subprocess.run(
        ["bash", "-eu"], input=script, text=True, capture_output=True, check=False,
        env={**os.environ, "PATH": f"{commands}{os.pathsep}{os.environ['PATH']}"},
    )  # fmt: skip
    assert done.returncode == 0 and PUBLIC_REMOVED_MARK in done.stdout, done.stderr
    ran = (root / "ran").read_text()
    assert "userdel" not in ran and "apt-get" not in ran and "stop haproxy" not in ran
    assert "ufw delete allow 80/tcp" in ran and "delete allow 443" not in ran
    assert config.is_file() and not keys.exists() and not state.exists()
    assert "AuthorizedKeysFile" not in drop.read_text()
    assert (relay / "MANIFEST").read_text() == "haproxy=installed\n"
    assert not (etc / "haproxy/haproxy.cfg.ragon-orig").exists()
