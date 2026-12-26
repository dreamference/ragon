"""A rerun of `remote setup` keeps the hooks listener of `remote hooks on` (box, tunnel, record)."""

from __future__ import annotations

from dreamference.remote import remote_access
from dreamference.remote.remote_access import RemoteAccess
from dreamference.remote.remote_box import RemoteBox
from dreamference.remote.remote_tunnel import RemoteTunnel

RUN = {
    "dns_name": "box.example",
    "facts": {"arch": "arm64", "packages": "apt", "host_key": "k"},
    "relay": None,
    "secret": "s",
    "ssh_to": None,
    "existing": {"dns_name": "box.example", "hooks_name": "hooks.of.example"},
}


def test_a_setup_rerun_redeploys_the_box_with_the_hooks_name(monkeypatch):
    seen = {}
    monkeypatch.setattr(RemoteTunnel, "public_key", classmethod(lambda cls: "ssh-ed25519 A t"))
    monkeypatch.setattr(RemoteTunnel, "write_known_host", classmethod(lambda cls, *a: None))
    monkeypatch.setattr(
        remote_access.RemoteRelayCertificate, "box_files", classmethod(lambda cls, *a: (None, None))
    )
    monkeypatch.setattr(
        RemoteBox, "deploy", classmethod(lambda cls, *a, **kw: seen.update(kw) or True)
    )
    assert RemoteAccess._stage_box(RUN) is True
    assert seen.get("hooks_name") == "hooks.of.example"


def test_a_setup_rerun_restarts_the_tunnel_with_the_hooks_forward(monkeypatch):
    seen = []
    monkeypatch.setattr(
        RemoteTunnel,
        "install",
        classmethod(lambda cls, name, hooks=False: seen.append(hooks) or True),
    )
    assert RemoteAccess._stage_tunnel(RUN) is True
    assert seen == [True]


def test_a_box_deployed_with_hooks_gets_the_rule_and_the_second_permitlisten():
    assert "use_backend hooks" in RemoteBox.haproxy_config("box.example", "hooks.of.example")
    assert (
        RemoteAccess._hooks_name(
            {**RUN, "existing": {"dns_name": "other.example", "hooks_name": "h.x"}}
        )
        is None
    )
