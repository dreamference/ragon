"""An update keeps reading the private overlay names that the setup of 0.9.11 and 0.9.11.1 recorded.

An overlay domain may end in a number; the box's public name may not. The
real commands run against the stand-ins of test_remote_hooks.py (tracker #4256).
"""

import json

import pytest

from dreamference.remote import (
    RemoteAccess,
    RemoteBox,
    RemoteHooks,
    RemotePublicCertificate,
    RemoteSettings,
    RemoteTunnel,
)
from dreamference.remote.remote_box import VERIFIED
from dreamference.remote.remote_control_plane import RemoteControlPlane
from dreamference.remote.remote_node_peer import RemoteNodePeer
from tests.test_remote_hooks import BOX, world  # noqa: F401 - a fixture

NODE_ID = "0123456789ab"
LABEL = f"ragon-{NODE_ID}"
SOUND = {
    "dns_name": BOX,
    "ssh": "the-box",
    "overlay_name": f"{LABEL}.netbird.selfhosted",
    "overlay_domain": "netbird.selfhosted",
    "netbird_version": "0.80.0",
    "set_up": "2026-12-20T06:00:00+0000",
    "node_peer": True,
}
# Each is an assignment that management could give and the released setup wrote down.
RELEASED = {
    "default": {},
    "older-prefix": {"overlay_name": f"mightling-{NODE_ID}.netbird.selfhosted"},
    "all-number-label": {"overlay_name": f"{LABEL}.overlay.123", "overlay_domain": "overlay.123"},
    "one-number": {"overlay_name": f"{LABEL}.7", "overlay_domain": "7"},
    "one-label-domain": {"overlay_name": f"{LABEL}.lan", "overlay_domain": "lan"},
}
MANAGE = {
    "status": RemoteAccess.status,
    "peers": RemoteAccess.peers,
    "revoke": lambda: RemoteAccess.revoke("laptop"),
    "hooks status": RemoteHooks.status,
    "hooks off": RemoteHooks.off,
    "remove": lambda: RemoteAccess.remove(yes=True),
}


@pytest.fixture
def node(world, monkeypatch, tmp_path):  # noqa: F811
    """A node whose box, control plane and tunnel answer; `done` holds what was changed there."""
    done = []
    leaf = (tmp_path / "leaf.crt", tmp_path / "leaf.key")
    for path in leaf:
        path.write_text("leaf", encoding="utf-8")

    def patch(owner, name, function):
        monkeypatch.setattr(owner, name, classmethod(function))

    def answer(owner, name, value, *, change=False):
        def stand_in(_cls, *_args, **_kwargs):
            if change:
                done.append(name)
            return value

        patch(owner, name, stand_in)

    for owner, name, value in (
        (RemoteBox, "remove", True),
        (RemoteTunnel, "remove", None),
        (RemoteControlPlane, "stop", True),
        (RemoteControlPlane, "remove_proxy", None),
        (RemoteControlPlane, "delete_peer", True),
        (RemoteNodePeer, "leave", True),
    ):
        answer(owner, name, value, change=True)
    facts = {"arch": "arm64", "root": "yes", "packages": "apt", "host_key": "ssh-ed25519 AAAA"}
    for owner, name, value in (
        (RemoteAccess, "_node_id", NODE_ID),
        (RemoteAccess, "_join_node", True),
        (RemoteAccess, "_refresh_gate_leaf", True),
        (RemoteAccess, "_advertise", None),
        (RemoteBox, "probe", facts),
        (RemoteBox, "relay_binary", b"relay"),
        (RemoteBox, "_handshake", VERIFIED),
        (RemoteBox, "unit_states", {"haproxy": "active", "relay": "active"}),
        (RemoteBox, "check_public_port", {"own": "verified", "other": "closed"}),
        (RemoteTunnel, "state", "active"),
        (RemoteTunnel, "write_known_host", None),
        (RemoteControlPlane, "running", True),
        (RemoteControlPlane, "peers", [{"id": "p1", "name": "laptop", "dns_label": "laptop.x"}]),
        (RemotePublicCertificate, "describe", None),
        (RemotePublicCertificate, "timer_state", "active"),
    ):
        answer(owner, name, value)
    patch(
        RemoteAccess,
        "_stage_certificates",
        lambda _cls, run: run.update(control=leaf, relay=leaf, secret="s") or True,
    )
    patch(RemoteAccess, "_stage_control_plane", lambda _cls, run: run.update(token="t") or True)
    RemoteSettings.write_private("admin-token", "t\n")
    world.done = done
    return world


def _place(record):
    RemoteSettings.write_private("remote.json", json.dumps(record))


def _now():
    return json.loads(RemoteSettings.path("remote.json").read_text(encoding="utf-8"))


@pytest.mark.parametrize("form", RELEASED)
@pytest.mark.parametrize("command", MANAGE)
def test_an_update_locks_nobody_out(node, capsys, form, command):
    record = {**SOUND, **RELEASED[form]}
    _place(record)
    code = MANAGE[command]()
    out = capsys.readouterr().out
    assert code == 0, out
    assert "malformed" not in out and "cannot be read" not in out
    if command == "remove":
        assert "remove" in node.done, "the box was cleaned up"
    else:
        assert _now() == record
    if command == "revoke":
        assert node.done == ["delete_peer"]
    if command == "status":
        assert record["overlay_name"] in out


@pytest.mark.parametrize("form", RELEASED)
def test_a_setup_rerun_keeps_a_released_overlay_name(node, monkeypatch, form):
    record = {**SOUND, **RELEASED[form]}
    monkeypatch.setattr(
        RemoteAccess,
        "_poll_peer_inventory",
        classmethod(lambda _cls, *_args: (record["overlay_name"], False)),
    )
    _place(record)
    assert RemoteAccess.setup(BOX, yes=True) == 0
    now = _now()
    assert {key: now[key] for key in ("overlay_name", "overlay_domain", "node_peer")} == {
        key: record[key] for key in ("overlay_name", "overlay_domain", "node_peer")
    }


def test_the_boxs_public_name_still_never_ends_in_a_number(node):
    _place(SOUND)
    assert RemoteAccess.setup("remote.example.123", yes=True) == 2
    assert _now() == SOUND and node.events == [] and node.done == []
