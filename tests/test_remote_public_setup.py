"""`ragon-admin web public setup|remove`, and the public route kept by `remote setup` and `remote hooks`."""

import io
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
from dreamference.remote.remote_public_web_enable import PublicWebEnable
from dreamference.remote.remote_public_web_settings import PublicWebSettings
from dreamference.remote.remote_public_web_switch import PublicWebSwitch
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


def test_remove_after_a_failed_setup_cleans_the_box(box, monkeypatch, capsys):
    _remote()

    def fails_on_the_box(argv, input_bytes=None, timeout=600):
        done = box.run(argv, input_bytes, timeout)
        if input_bytes is None or input_bytes[:2] == b"\x1f\x8b":
            return done
        return subprocess.CompletedProcess(argv, 1, "", "ufw: command failed")

    with monkeypatch.context() as failing:
        failing.setattr(RemoteBox, "_run", staticmethod(fails_on_the_box))
        assert RemotePublicSetup.setup(NAME, yes=True) == 1
    assert box.scripts, "the box was changed"
    assert RemotePublicRecord.read() is None, "no route was set up"
    assert RemotePublicRecord.box_files(BOX, KEY, None) is None
    assert RemotePublicSetup.remove(yes=True) == 0
    assert RemotePublicRoute.remove_script() in box.scripts
    capsys.readouterr()
    assert RemotePublicSetup.remove(yes=True) == 0
    assert "No public route is set up." in capsys.readouterr().out


def _during(box, monkeypatch, when, act):
    """Runs `act` once, inside the first call to the box for which `when` holds."""
    ran = []

    def run(argv, input_bytes=None, timeout=600):
        if not ran and when(input_bytes):
            ran.append(None)
            ran[0] = act()
        return box.run(argv, input_bytes, timeout)

    monkeypatch.setattr(RemoteBox, "_run", staticmethod(run))
    return ran


def test_a_second_setup_is_refused_while_one_is_running(box, monkeypatch, capsys):
    other = "other.example.org"
    ran = _during(
        box,
        monkeypatch,
        lambda sent: sent is None,  # the first setup is probing its box
        lambda: RemotePublicSetup.setup(NAME, box=other, yes=True),
    )
    assert RemotePublicSetup.setup(NAME, box=BOX, yes=True) == 0
    assert ran == [1]
    assert "is running" in capsys.readouterr().out
    assert RemotePublicRecord.read().box == BOX


def test_remove_waits_for_a_setup_that_is_on_the_box(box, monkeypatch, capsys):
    _remote()
    ran = _during(
        box,
        monkeypatch,
        lambda sent: sent is not None,  # the setup is sending its files
        lambda: RemotePublicSetup.remove(yes=True),
    )
    assert RemotePublicSetup.setup(NAME, yes=True) == 0
    assert ran == [1]
    assert "is running" in capsys.readouterr().out
    assert RemotePublicRecord.read() is not None


def test_setup_keeps_the_active_route_when_the_ssh_destination_changes(box):
    assert RemotePublicSetup.setup(NAME, box=BOX, ssh_to="old-way", yes=True) == 0
    active = RemotePublicRecord.read()
    writes = len(box.uploads), len(box.scripts)
    assert RemotePublicSetup.setup(NAME, box=BOX, ssh_to="new-way", yes=True) == 1
    assert (len(box.uploads), len(box.scripts)) == writes
    assert RemotePublicRecord.read() == active
    assert RemotePublicRecord.read(pending=True) is None


@pytest.mark.parametrize("old_box_fails", [False, True])
def test_remove_cleans_each_recorded_ssh_destination(box, monkeypatch, old_box_fails):
    assert RemotePublicSetup.setup(NAME, box=BOX, ssh_to="old-way", yes=True) == 0
    active = RemotePublicRecord.read()
    pending = PublicRouteRecord(BOX, NAME, True, "new-way")
    RemotePublicRecord.write(pending, pending=True)
    sent = []

    def run(argv, input_bytes=None, timeout=600):
        assert input_bytes == RemotePublicRoute.remove_script().encode()
        destination = next(arg for arg in argv if arg in {"old-way", "new-way"})
        sent.append(destination)
        if destination == "old-way" and old_box_fails:
            return subprocess.CompletedProcess(argv, 255, "", "no route to host")
        return box.run(argv, input_bytes, timeout)

    monkeypatch.setattr(RemoteBox, "_run", staticmethod(run))
    assert RemotePublicSetup.remove(yes=True) == int(old_box_fails)
    assert sent == ["new-way", "old-way"]
    assert RemotePublicRecord.read() == (active if old_box_fails else None)
    assert RemotePublicRecord.read(pending=True) == (pending if old_box_fails else None)


def test_remove_keeps_an_unreadable_pending_route(box, capsys):
    assert RemotePublicSetup.setup(NAME, box=BOX, ssh_to="old-way", yes=True) == 0
    active = RemotePublicRecord.read()
    pending = RemoteSettings.path("public-route-pending.json")
    pending.write_text("{", encoding="utf-8")
    box.scripts.clear()

    assert RemotePublicSetup.remove(yes=True) == 1
    assert str(pending) in capsys.readouterr().out
    assert RemotePublicRecord.read() == active
    assert pending.read_text(encoding="utf-8") == "{"
    assert box.scripts == []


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


UNUSABLE = {
    "cut-off": '{"box": "box.exa',
    "wrong-type": "[]",
    "field-missing": '{"box": "box.example.org"}',
    "name-invalid": '{"box": "b.example", "public_name": "x", "box_log": true}',
    "flag-is-text": '{"box": "box.example.org", "public_name": "home.example.net", "box_log": "no"}',
    "nan": '{"box": "box.example.org", "public_name": "home.example.net", "box_log": NaN}',
    "infinity": '{"box": "box.example.org", "public_name": "home.example.net", "box_log": Infinity}',
    "empty": "",
    "no-right": None,
}


@pytest.fixture(params=UNUSABLE)
def broken_route(request, box):
    """A public route that is set up on the box, then its record on the node breaks."""
    if UNUSABLE[request.param] is None and (not hasattr(os, "geteuid") or os.geteuid() == 0):
        pytest.skip("root, and a Windows account, read a file whose mode denies it")
    _remote()
    assert RemotePublicSetup.setup(NAME, yes=True) == 0
    path = RemoteSettings.path("public-route.json")
    if UNUSABLE[request.param] is None:
        path.chmod(0)
    else:
        path.write_text(UNUSABLE[request.param], encoding="utf-8")
    box.uploads.clear()
    box.scripts.clear()
    return path


def test_an_unusable_route_record_is_said_not_ignored(broken_route, box, monkeypatch, capsys):
    """Setup, hooks and the page's own commands stop before the box is written without its route."""
    monkeypatch.setattr(RemoteAccess, "_node_id", classmethod(lambda cls: "0123456789ab"))
    monkeypatch.setattr(
        RemoteBox, "relay_binary", classmethod(lambda cls, arch: pytest.fail("deployed"))
    )
    before = broken_route.stat().st_mtime_ns
    assert RemoteAccess.setup(BOX, yes=True) == 1
    assert str(broken_route) in capsys.readouterr().out
    assert RemotePublicSetup.setup(NAME, yes=True) == 1
    assert str(broken_route) in capsys.readouterr().out
    assert PublicWebEnable().enable() == 1
    assert str(broken_route) in capsys.readouterr().out
    assert not RemoteHooks.update_box(RemoteSettings.read(), None)
    assert box.uploads == box.scripts == [] and broken_route.stat().st_mtime_ns == before


def test_remote_remove_names_the_unusable_route_and_the_way_out(broken_route, monkeypatch, capsys):
    monkeypatch.setattr(RemoteBox, "remove", classmethod(lambda cls, *a, **k: pytest.fail("ran")))
    assert RemoteAccess.remove(purge=True, yes=True) == 1
    said = capsys.readouterr().out
    assert str(broken_route) in said and "web public remove --box-gone" in said
    assert broken_route.exists() and RemoteSettings.read() is not None


def test_the_page_can_be_closed_over_an_unusable_route_record(
    broken_route, box, monkeypatch, capsys
):
    closed = []
    monkeypatch.setattr(PublicWebSettings, "recorded_on", lambda self: True)
    monkeypatch.setattr(PublicWebSwitch, "disable", lambda self: closed.append("page") or 0)
    assert RemotePublicSetup.remove(yes=True) == 1
    said = capsys.readouterr().out
    assert closed == ["page"] and str(broken_route) in said and "--box-gone" in said
    assert broken_route.exists() and box.uploads == box.scripts == []
    assert RemotePublicSetup.remove(yes=True, box_gone=True) == 0
    assert not broken_route.exists() and "✅" in capsys.readouterr().out
    assert not RemotePublicRoute.route_secret_path().exists()
    assert RemotePublicRecord.read() is None


def test_the_route_is_taken_off_while_remote_json_cannot_be_used(box, capsys):
    _remote()
    assert RemotePublicSetup.setup(NAME, yes=True) == 0
    RemoteSettings.write_private("remote.json", '{"dns_name": "box')
    assert RemotePublicSetup.remove(yes=True) == 1
    said = capsys.readouterr().out
    assert str(RemoteSettings.path("remote.json")) in said and "was not restored" in said
    assert RemotePublicRecord.read() is None, "the route itself is gone"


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
