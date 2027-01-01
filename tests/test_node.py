"""The node half of the client/server split (specs/DREAMFERENCE_RAGON_NODE.md §4, §5, §16).

Nothing here writes /etc, runs sudo or touches a container: conftest points the service file at a
scratch folder and refuses sudo, and the two binds are checked through the commands and the
`.env` values they would apply.
"""

import hashlib
import json
import os
import re
import select
import socket
import subprocess
import sys
import uuid
from pathlib import Path

import pytest

from dreamference.chat.searxng_sidecar import SearxngSidecar
from dreamference.chat.sidecar_network import SidecarNetwork
from dreamference.git_bash import GitBash
from dreamference.node import (
    NodeAdvertiser,
    NodeBrowser,
    NodeIdentity,
    NodeServiceFile,
    NodeSettings,
)

NODE_ID = "7c1e0c7a-58a4-4b0c-9a7e-0d7a54f6b001"

# The real methods conftest stubs for every test, taken before any fixture runs.
REAL_BROWSE = NodeBrowser.browse
REAL_BROWSE_SERVICE = NodeBrowser.browse_service
REAL_AVAHI_INSTALLED = NodeAdvertiser.avahi_installed


# -- the service file ------------------------------------------------------------------------------


def test_the_service_file_is_exactly_this_text():
    text = NodeServiceFile.render(
        port=8000,
        node_id=NODE_ID,
        version="0.9.0",
        state="ready",
        web_port=3000,
        search_port=8888,
        main=True,
    )
    assert (
        text
        == """<?xml version="1.0" standalone='no'?>
<!DOCTYPE service-group SYSTEM "avahi-service.dtd">
<!-- Written by `ragon-admin node enable`; rewritten by `ragon-admin server start|stop`. -->
<service-group>
  <name replace-wildcards="yes">%h</name>
  <service>
    <type>_ragon-node._tcp</type>
    <port>8000</port>
    <txt-record>proto=1</txt-record>
    <txt-record>node=7c1e0c7a-58a4-4b0c-9a7e-0d7a54f6b001</txt-record>
    <txt-record>version=0.9.0</txt-record>
    <txt-record>web=3000</txt-record>
    <txt-record>search=8888</txt-record>
    <txt-record>state=ready</txt-record>
    <txt-record>main=1</txt-record>
  </service>
</service-group>
"""
    )


def test_what_is_not_shared_is_not_advertised():
    text = NodeServiceFile.render(port=8010, node_id=NODE_ID, version="0.9.0")
    records = NodeServiceFile.parse(text)
    assert records == {
        "port": "8010",
        "proto": "1",
        "node": NODE_ID,
        "version": "0.9.0",
        "state": "stopped",
    }
    # No control record exists: control between nodes goes over the SSH pairing (§15.1).
    assert (
        "control" not in text
        and "web=" not in text
        and "search=" not in text
        and "main" not in text
    )
    with pytest.raises(ValueError):
        NodeServiceFile.render(port=8000, node_id=NODE_ID, version="1", state="busy")


def test_an_update_changes_one_record_and_keeps_the_rest():
    path = NodeServiceFile.service_path
    path.write_text(
        NodeServiceFile.render(8000, NODE_ID, "0.9.0", "stopped", 3000, 8888, main=True),
        encoding="utf-8",
    )
    assert NodeServiceFile.update(state="loading", port=8010, main=False) is True
    assert NodeServiceFile.read() == {
        "port": "8010",
        "proto": "1",
        "node": NODE_ID,
        "version": "0.9.0",
        "web": "3000",
        "search": "8888",
        "state": "loading",
        "cluster": "ragon",
    }
    assert NodeServiceFile.update(state="ready") is True
    assert NodeServiceFile.read()["state"] == "ready" and NodeServiceFile.read()["port"] == "8010"


PRIMARY = "0f0e0d0c-1111-4222-8333-444455556666"


def _place():
    records = NodeServiceFile.read()
    return records.get("role"), records.get("cluster"), records.get("primary")


def test_the_advert_says_what_the_machine_is_in_its_cluster_as_soon_as_that_changes(tmp_path):
    from dreamference.node.cluster_name import ClusterName

    NodeServiceFile.service_path.write_text(
        # As 0.9.11 wrote it: neither record.
        NodeServiceFile.render(8000, NODE_ID, "0.9.11", "ready", main=True),
        encoding="utf-8",
    )
    assert _place() == (None, None, None)
    NodeServiceFile.update(version="0.9.12")
    assert _place() == (None, "ragon", None)  # a primary with no nodes
    ClusterName.set("office")
    assert _place() == (None, "office", None)
    NodeSettings.set_self_primary()
    assert _place() == (None, "office", None) and NodeServiceFile.read()["auth"] == "primary"
    NodeSettings.set_pinned_primary(PRIMARY)
    assert _place() == ("node", None, PRIMARY) and "auth" not in NodeServiceFile.read()
    for state in ("stopped", "loading", "ready"):
        NodeServiceFile.update(state=state)
        assert _place() == ("node", None, PRIMARY)
    # Out of the cluster with no model running it waits to be paired; serving, it works alone.
    NodeServiceFile.update(state="stopped")
    NodeSettings.write_value("primary", None)
    assert _place() == ("unpaired", None, None)
    NodeServiceFile.update(state="ready")
    assert _place() == (None, "office", None)
    NodeServiceFile.update(state="stopped")
    assert _place() == (None, "office", None)


def test_a_role_change_that_cannot_be_advertised_is_kept_and_said(monkeypatch, capsys):
    path = NodeServiceFile.service_path
    path.write_text(NodeServiceFile.render(8000, NODE_ID, "1", "ready"), encoding="utf-8")
    monkeypatch.setattr(NodeServiceFile, "write", classmethod(lambda cls, text: False))
    NodeSettings.set_self_primary()
    assert NodeSettings.auth_primary() and "ragon-admin node enable" in capsys.readouterr().err


def test_a_fresh_box_is_unpaired_until_its_model_starts_and_pairing_still_finds_it(
    machine, monkeypatch
):
    monkeypatch.setattr(NodeAdvertiser, "model_answers", classmethod(lambda cls, port: False))
    NodeServiceFile.service_path.write_text("", encoding="utf-8")
    assert NodeAdvertiser.enable() is True
    assert _place() == ("unpaired", None, None)
    assert NodeAdvertiser.enable() is True  # once more, as an update does
    assert _place() == ("unpaired", None, None)
    # What the admin's side browses with leaves no machine out.
    records = NodeServiceFile.read()
    text = " ".join(f'"{key}={value}"' for key, value in records.items() if key != "port")
    line = f"=;eth0;IPv4;box;_ragon-node._tcp;local;box.local;192.0.2.4;8000;{text}"
    assert [entry["node"] for entry in NodeBrowser.parse(line)] == [records["node"]]
    NodeServiceFile.update(state="loading")
    assert _place() == (None, "ragon", None)
    NodeServiceFile.update(state="stopped")
    assert _place() == (None, "ragon", None)
    assert NodeAdvertiser.enable() is True
    assert _place() == (None, "ragon", None)


def test_a_machine_is_called_by_its_clusters_name_and_its_own():
    assert NodeBrowser.title({"name": "spark-1", "cluster": "office"}) == "office (spark-1)"
    assert NodeBrowser.title({"name": "Ragon", "cluster": "ragon"}) == "Ragon"
    for cluster in ("", "a b", "\x1b[31m"):
        assert NodeBrowser.title({"name": "spark-1", "cluster": cluster}) == "spark-1"


def test_an_update_that_does_not_name_the_state_or_main_keeps_them():
    path = NodeServiceFile.service_path
    path.write_text(
        NodeServiceFile.render(8000, NODE_ID, "0.9.0", "ready", main=True), encoding="utf-8"
    )
    assert NodeServiceFile.update(port=8020) is True
    records = NodeServiceFile.read()
    assert (records["state"], records["port"], records.get("main")) == ("ready", "8020", "1")


def test_a_service_file_without_a_node_record_is_not_rewritten():
    path = NodeServiceFile.service_path
    text = NodeServiceFile.render(8000, NODE_ID, "0.9.0").replace(
        f"    <txt-record>node={NODE_ID}</txt-record>\n", ""
    )
    path.write_text(text, encoding="utf-8")
    assert NodeServiceFile.update(state="ready") is None
    assert path.read_text(encoding="utf-8") == text


def test_a_service_file_of_another_service_is_not_a_node():
    text = NodeServiceFile.render(8000, NODE_ID, "0.9.0", forge=("record", 3300))
    assert NodeServiceFile.parse(text)["port"] == "8000"
    assert NodeServiceFile.parse(text.replace("_ragon-node._tcp", "_http._tcp")) is None


def test_the_forge_record_names_the_node_and_only_a_known_role_is_read_back():
    text = NodeServiceFile.render(8000, NODE_ID, "0.9.0", forge=("mirror", 3300))
    block = NodeServiceFile.service_block(text, "_ragon-forge._tcp")
    assert f"<txt-record>node={NODE_ID}</txt-record>" in block
    assert NodeServiceFile.parse_forge(text) == ("mirror", 3300)
    assert NodeServiceFile.parse_forge(text.replace("role=mirror", "role=owner")) is None


def test_a_service_file_that_cannot_be_written_is_a_failure(monkeypatch):
    path = NodeServiceFile.service_path
    path.write_text(NodeServiceFile.render(8000, NODE_ID, "0.9.0"), encoding="utf-8")
    original = Path.write_text

    def refuse(self, *args, **kwargs):
        if self == path:
            raise PermissionError(13, "Permission denied", str(self))
        return original(self, *args, **kwargs)

    monkeypatch.setattr(Path, "write_text", refuse)
    assert NodeServiceFile.write("x") is False
    assert NodeServiceFile.update(state="ready") is False


def test_an_update_that_changes_nothing_needs_no_write(monkeypatch):
    path = NodeServiceFile.service_path
    text = NodeServiceFile.render(8000, NODE_ID, "0.9.0", "ready", cluster="ragon")
    path.write_text(text, encoding="utf-8")
    original = Path.write_text

    def refuse(self, *args, **kwargs):
        if self == path:
            raise PermissionError(13, "Permission denied", str(self))
        return original(self, *args, **kwargs)

    monkeypatch.setattr(Path, "write_text", refuse)
    assert NodeServiceFile.update(state="ready") is True


def test_a_port_that_is_not_a_number_is_refused():
    with pytest.raises(ValueError):
        NodeServiceFile.render("8000</port><port>9", NODE_ID, "0.9.0")


def test_a_forge_without_a_role_is_refused():
    with pytest.raises(ValueError):
        NodeServiceFile.render(8000, NODE_ID, "0.9.0", forge=("", 3300))


def test_a_web_record_that_is_not_a_number_is_dropped_on_update():
    path = NodeServiceFile.service_path
    path.write_text(
        NodeServiceFile.render(8000, NODE_ID, "0.9.0", web_port=3100).replace("web=3100", "web=x"),
        encoding="utf-8",
    )
    assert NodeServiceFile.update(state="ready") is True
    assert "web" not in NodeServiceFile.read()


def test_a_node_that_was_never_enabled_is_never_advertised_by_a_side_effect():
    assert not NodeServiceFile.service_path.exists()
    assert NodeServiceFile.update(state="ready") is None
    NodeAdvertiser.on_server_starting("qwen3.8-27b-nvfp4-dflash2", 8000)
    NodeAdvertiser.on_server_ready()
    NodeAdvertiser.on_server_stopped()
    assert not NodeServiceFile.service_path.exists()
    # ...but loading a model does make the machine a node: the launcher then uses loopback.
    assert NodeIdentity.read() is not None


def test_building_ragon_or_the_window_makes_the_machine_a_node(monkeypatch):
    from dreamference.chat import DesktopRunner
    from dreamference.cli import main
    from dreamference.runner.codex_branded_builder import CodexBrandedBuilder

    monkeypatch.setattr(DesktopRunner, "install", classmethod(lambda cls: 0))
    monkeypatch.setattr(DesktopRunner, "build", classmethod(lambda cls: 0))
    monkeypatch.setattr(CodexBrandedBuilder, "is_current", classmethod(lambda cls: True))
    monkeypatch.setattr(CodexBrandedBuilder, "build", classmethod(lambda cls, force=False: True))
    for argv in (["desktop", "install"], ["desktop", "build"], ["codex", "build"]):
        NodeIdentity.path().unlink(missing_ok=True)
        monkeypatch.setattr("sys.argv", ["ragon-admin", *argv])
        with pytest.raises(SystemExit) as exit_info:
            main()
        assert exit_info.value.code == 0, argv
        assert NodeIdentity.read() is not None, argv


def test_server_start_and_stop_move_the_advertised_state(capsys):
    NodeServiceFile.service_path.write_text(
        NodeServiceFile.render(8000, NODE_ID, "1.0.0"), encoding="utf-8"
    )
    NodeAdvertiser.on_server_starting("qwen3.8-27b-nvfp4-dflash2", 8001)
    records = NodeServiceFile.read()
    assert (records["state"], records["port"], records.get("main")) == ("loading", "8001", "1")
    assert (
        records["version"] == NodeAdvertiser.version()
    )  # an update is picked up at the next start
    NodeAdvertiser.on_server_ready()
    assert NodeServiceFile.read()["state"] == "ready"
    NodeAdvertiser.on_server_starting("tiny-a2d-coder-0.5b-diffusion", 8001)
    assert "main" not in NodeServiceFile.read()  # not a model a coding client can use
    NodeAdvertiser.on_server_stopped()
    assert NodeServiceFile.read()["state"] == "stopped"
    assert capsys.readouterr().out == ""


def test_a_file_this_user_cannot_write_is_reported_not_ignored(capsys, monkeypatch):
    NodeServiceFile.service_path.write_text(
        NodeServiceFile.render(8000, NODE_ID, "1.0.0"), encoding="utf-8"
    )
    monkeypatch.setattr(NodeServiceFile, "write", classmethod(lambda cls, text: False))
    NodeAdvertiser.on_server_ready()
    assert "ragon-admin node enable` again" in capsys.readouterr().out


# -- identity and settings -------------------------------------------------------------------------


def test_the_node_id_is_written_once_and_kept():
    assert NodeIdentity.read() is None
    first = NodeIdentity.ensure()
    assert str(uuid.UUID(first)) == first
    assert NodeIdentity.ensure() == first
    assert NodeIdentity.path().read_text(encoding="utf-8") == first + "\n"
    NodeIdentity.path().write_text("not an id\n", encoding="utf-8")
    assert NodeIdentity.read() is None


def test_settings_default_to_loopback_and_live_outside_the_working_directory(tmp_path, monkeypatch):
    assert NodeSettings.load() == {"advertise": False, "web": False}
    assert (NodeSettings.search_bind_address(), NodeSettings.web_bind_address()) == (
        "127.0.0.1",
        "127.0.0.1",
    )
    NodeSettings.save(advertise=True)
    monkeypatch.chdir(tmp_path)  # a different folder, a different dreamference.toml: same answer
    assert (NodeSettings.search_bind_address(), NodeSettings.web_bind_address()) == (
        "0.0.0.0",
        "0.0.0.0",
    )
    NodeSettings.save(advertise=True, web=False)
    assert (NodeSettings.search_bind_address(), NodeSettings.web_bind_address()) == (
        "0.0.0.0",
        "127.0.0.1",
    )
    NodeSettings.save(advertise=False, web=True)
    assert NodeSettings.load() == {"advertise": False, "web": False}
    NodeSettings.path().write_text("{broken", encoding="utf-8")
    assert NodeSettings.advertised() is False


def test_only_a_true_advertise_shares_and_the_web_ui_follows_it_unless_turned_off():
    # `ragon web start --lan` reads this very file (ragon-rs/web/src/cli.rs) before it binds beyond
    # loopback, so its name and its two keys are a contract, not a detail of this module.
    path = NodeSettings.path()
    assert path == Path.home() / ".config" / "dreamference" / "node-advertise.json"
    path.parent.mkdir(parents=True, exist_ok=True)
    for data, expected in (
        ({"advertise": True}, {"advertise": True, "web": True}),
        ({"advertise": True, "web": None}, {"advertise": True, "web": True}),
        ({"advertise": True, "web": False}, {"advertise": True, "web": False}),
        ({"advertise": "yes", "web": True}, {"advertise": False, "web": False}),
        ({"advertise": 1}, {"advertise": False, "web": False}),
        ([True], {"advertise": False, "web": False}),
        ("advertise", {"advertise": False, "web": False}),
    ):
        path.write_text(json.dumps(data), encoding="utf-8")
        assert NodeSettings.load() == expected, data


# -- the two binds ---------------------------------------------------------------------------------


def test_searxng_is_published_where_the_settings_say():
    assert "127.0.0.1:8888:8080" in SearxngSidecar.run_command()
    NodeSettings.save(advertise=True, web=False)  # --no-web does not hide web search
    assert "0.0.0.0:8888:8080" in SearxngSidecar.run_command()


def test_searxng_is_recreated_when_its_address_no_longer_matches(airgap_off, monkeypatch):
    commands = []

    def run(argv, **_):
        commands.append(argv)
        return subprocess.CompletedProcess(argv, 0, "", "")

    monkeypatch.setattr(subprocess, "run", run)
    monkeypatch.setattr(
        SidecarNetwork, "network_mode", classmethod(lambda cls, name: "dreamference-sidecars")
    )
    monkeypatch.setattr(
        SidecarNetwork, "created_on_default_bridge", classmethod(lambda cls, name: False)
    )
    monkeypatch.setattr(SidecarNetwork, "ensure", classmethod(lambda cls: True))
    monkeypatch.setattr(
        SearxngSidecar, "extra_networks", classmethod(lambda cls: ["other_network"])
    )
    monkeypatch.setattr(SearxngSidecar, "published_address", classmethod(lambda cls: "127.0.0.1"))
    from dreamference.chat.searxng_settings import SearxngSettings

    SearxngSettings.ensure(SearxngSidecar.config_dir())  # current settings: no restart for them

    assert SearxngSidecar.start() is True  # on loopback, wanted on loopback: only started
    assert [c[:2] for c in commands] == [["docker", "start"]]

    commands.clear()
    NodeSettings.save(advertise=True)
    assert SearxngSidecar.start() is True
    verbs = [c[1] for c in commands]
    assert verbs == ["rm", "run", "network"]
    assert "0.0.0.0:8888:8080" in commands[1]
    assert commands[2][:4] == ["docker", "network", "connect", "other_network"]


def test_the_advert_follows_searxng_started_after_enable(monkeypatch):
    path = NodeServiceFile.service_path
    path.write_text(NodeServiceFile.render(8000, NODE_ID, "0.9.0", "ready"), encoding="utf-8")
    monkeypatch.setattr(NodeAdvertiser, "search_port", classmethod(lambda cls: 8888))
    monkeypatch.setattr(NodeAdvertiser, "ragon_web_available", classmethod(lambda cls: True))
    NodeAdvertiser.on_searxng_started()  # not advertised: the file is not touched
    assert "search" not in NodeServiceFile.read()
    NodeSettings.save(advertise=True)
    NodeAdvertiser.on_searxng_started()
    assert NodeServiceFile.read()["search"] == "8888"


# -- enable, disable, status -----------------------------------------------------------------------


@pytest.fixture
def ragon_web(tmp_path, monkeypatch):
    """A stand-in for the installed `ragon`: records each `ragon web` command it is given."""
    log = tmp_path / "ragon-web.log"
    if os.name == "nt":
        helper = tmp_path / "ragon_web_recorder.py"
        helper.write_text(
            "import pathlib, sys\n"
            f"with pathlib.Path({str(log)!r}).open('a', encoding='utf-8') as f:\n"
            "    f.write(' '.join(sys.argv[1:]) + '\\n')\n",
            encoding="utf-8",
        )
        ragon = tmp_path / "ragon.cmd"
        ragon.write_text(f'@"{sys.executable}" "{helper}" %*\r\n', encoding="utf-8")
    else:
        ragon = tmp_path / "ragon"
        ragon.write_text(f'#!/bin/sh\necho "$*" >> {log}\n')
        ragon.chmod(0o755)
    monkeypatch.setattr(NodeAdvertiser, "ragon_executable", classmethod(lambda cls: str(ragon)))
    return lambda: log.read_text(encoding="utf-8").splitlines() if log.exists() else []


@pytest.fixture
def machine(monkeypatch, ragon_web):
    """A node with `ragon` and SearXNG installed, none touched for real."""
    applied = []
    monkeypatch.setattr(NodeAdvertiser, "is_gb10", classmethod(lambda cls: True))
    monkeypatch.setattr(NodeAdvertiser, "model_answers", classmethod(lambda cls, port: True))
    monkeypatch.setattr(NodeAdvertiser, "search_port", classmethod(lambda cls: 8888))
    monkeypatch.setattr(
        NodeAdvertiser,
        "searxng_published_address",
        classmethod(lambda cls: NodeSettings.search_bind_address()),
    )
    monkeypatch.setattr(
        SidecarNetwork, "network_mode", classmethod(lambda cls, name: "dreamference-sidecars")
    )
    monkeypatch.setattr(
        SearxngSidecar, "start", classmethod(lambda cls: applied.append("searxng") or True)
    )
    monkeypatch.setattr(NodeBrowser, "browse", classmethod(lambda cls, timeout=6: []))
    return applied


@pytest.mark.skipif(sys.platform == "win32", reason="Windows does not run the search container")
def test_status_says_search_is_unknown_without_docker(tmp_path, monkeypatch):
    empty_path = tmp_path / "bin"
    empty_path.mkdir()
    monkeypatch.setenv("PATH", str(empty_path))
    assert "SearXNG published on: unknown (no Docker client)" in NodeAdvertiser.status()


def test_enable_without_root_publishes_nothing_and_prints_the_file(machine, capsys):
    assert NodeAdvertiser.enable() is False  # sudo cannot prompt here: nothing is installed
    out = capsys.readouterr().out
    assert "<type>_ragon-node._tcp</type>" in out and "save the following as" in out
    assert "Nothing was published" in out
    # A web UI on the LAN that nobody can find would be the worst of both states: no bind moved.
    assert NodeSettings.load() == {"advertise": False, "web": False}
    assert machine == []
    assert not NodeServiceFile.service_path.exists()
    assert NodeIdentity.read() is not None


def test_enable_installs_through_sudo_once_and_rewrites_without_it_afterwards(
    machine, monkeypatch, capsys, ragon_web, tmp_path
):
    asked = []

    def privileged(cls, command, purpose, yes=False):
        asked.append(command)
        if command[0] == "install":
            NodeServiceFile.service_path.write_text(
                Path(command[-2]).read_text(encoding="utf-8"), encoding="utf-8"
            )
        else:
            NodeServiceFile.service_path.unlink()
        return True

    monkeypatch.setattr(NodeAdvertiser, "run_privileged", classmethod(privileged))
    assert NodeAdvertiser.enable() is True
    out = capsys.readouterr().out
    assert "is on the local network" in out  # what sharing the web UI means, said at enable
    assert "searxng" in machine
    assert asked[0][:3] == ["install", "-m", "644"] and asked[0][-1] == str(
        NodeServiceFile.service_path
    )
    records = NodeServiceFile.read()
    assert records["node"] == NodeIdentity.read()
    # The advert names `ragon web`, which enable put on the network (signing in guards it).
    assert (records["web"], records["search"], records["state"], records["main"]) == (
        "3100",
        "8888",
        "ready",
        "1",
    )
    assert ragon_web() == ["web start --lan"]
    assert "The Ragon web UI" in out

    # `ragon web start` wrote its unit with --lan; a stand-in for it, since the fake ragon writes none.
    unit = tmp_path / "ragon-web.service"
    unit.write_text("[Service]\nExecStart=/x/ragon web serve --lan\n", encoding="utf-8")
    monkeypatch.setattr("dreamference.node.node_advertiser.WEB_UNIT", str(unit))
    assert NodeAdvertiser.enable(no_web=True) is True  # the file is this user's now: no sudo
    assert len(asked) == 1
    assert ragon_web()[-1] == "web start"  # back on loopback
    assert "web" not in NodeServiceFile.read() and NodeServiceFile.read()["search"] == "8888"
    assert "The Ragon web UI" not in capsys.readouterr().out.split("advertised as")[-1]

    assert NodeAdvertiser.disable() is True
    assert asked[-1] == ["rm", "-f", str(NodeServiceFile.service_path)]
    assert not NodeServiceFile.service_path.exists()
    assert NodeSettings.load() == {"advertise": False, "web": False}


def test_enable_says_that_a_browser_signs_in_to_the_web_page(machine, monkeypatch, capsys):
    monkeypatch.setattr(NodeAdvertiser, "run_privileged", classmethod(lambda cls, *a, **k: True))
    assert NodeAdvertiser.enable() is True
    _, notice = capsys.readouterr().out.split("🌐")
    for words in (
        "the one account that this `ragon web` serves",
        "username and password or, where the administrator has set it up, with company sign-in",
        "`ragon login`",
        "--no-web` closes port 3100 to the network, not port 443",
    ):
        assert words in " ".join(notice.split()), words
    assert "pair" not in notice  # `ragon web pair` gives a browser no code any more


@pytest.mark.parametrize("state", ["alone", "waiting", "member", "earlier member"])
def test_enable_says_who_can_use_the_node_as_it_is(machine, monkeypatch, capsys, state):
    """The printed notice names what this node opens, not what another one does (tracker #3918)."""
    from dreamference.node.cluster_tls import NODE_FILE, TRUST_FILE, ClusterTls
    from dreamference.node.node_settings import LOOPBACK

    monkeypatch.setattr(NodeAdvertiser, "run_privileged", classmethod(lambda cls, *a, **k: True))
    monkeypatch.setattr(NodeSettings, "primary_name", classmethod(lambda cls: "spark-1"))
    if state == "waiting":
        NodeSettings.set_unpaired()
    elif state != "alone":
        NodeSettings.set_pinned_primary("ab" * 16)
    if state == "member":
        ClusterTls.directory().mkdir(parents=True, exist_ok=True)
        for name in (NODE_FILE, TRUST_FILE):
            (ClusterTls.directory() / name).touch()
    assert NodeAdvertiser.enable() is True
    out = " ".join(capsys.readouterr().out.split())
    assert "Nothing is encrypted" not in out
    shared = "Anyone on the local network can now search the web through this node, with no sign-in"
    opened = NodeSettings.search_bind_address() != LOOPBACK
    assert (shared in out) is opened is (state in ("alone", "earlier member"))
    if opened:
        assert "By default they can also send prompts to its model" in out
        assert (
            "`https://` addresses are encrypted; `http://` addresses and the web search are not"
            in out
        )
    if state == "member":
        assert "its model answers only this machine and the primary" in out
        assert "its web search only this machine" in out
    if state == "waiting":
        assert "accepts no client" in out


REMOTE_ENCRYPTED = "Traffic over remote access is encrypted end to end"


def _node_in(state, monkeypatch):
    """Puts the machine in one state of a node: alone, waiting, member or earlier member."""
    from dreamference.node.cluster_tls import NODE_FILE, TRUST_FILE, ClusterTls

    monkeypatch.setattr(NodeAdvertiser, "run_privileged", classmethod(lambda cls, *a, **k: True))
    monkeypatch.setattr(NodeSettings, "primary_name", classmethod(lambda cls: "spark-1"))
    if state == "waiting":
        NodeSettings.set_unpaired()
    elif state != "alone":
        NodeSettings.set_pinned_primary("ab" * 16)
    if state == "member":
        ClusterTls.directory().mkdir(parents=True, exist_ok=True)
        for name in (NODE_FILE, TRUST_FILE):
            (ClusterTls.directory() / name).touch()


@pytest.mark.parametrize("command", ["enable", "enable --no-web", "status"])
def test_enable_and_status_say_remote_access_is_encrypted(
    machine, monkeypatch, capsys, ragon_web, command
):
    """`http://` is not said to be unencrypted over remote access too (tracker #3918)."""
    _node_in("alone", monkeypatch)
    assert NodeAdvertiser.enable(no_web=command == "enable --no-web") is True
    out = capsys.readouterr().out
    if command == "status":
        out = NodeAdvertiser.status()
    out = " ".join(out.split())
    assert "On the local network, `https://` addresses are encrypted" in out
    assert "`http://` addresses and the web search are not" in out
    assert REMOTE_ENCRYPTED in out


@pytest.mark.parametrize("command", ["enable --no-web", "status --no-web", "status disabled"])
def test_a_web_page_that_is_not_shared_still_has_port_443(
    machine, monkeypatch, capsys, ragon_web, command
):
    """`--no-web` closes port 3100 only, and the command says so where it is run (tracker #4040)."""
    _node_in("alone", monkeypatch)
    assert NodeAdvertiser.enable(no_web=True) is True
    out = capsys.readouterr().out
    if command == "status disabled":
        assert NodeAdvertiser.disable() is True
    if command.startswith("status"):
        out = NodeAdvertiser.status()
    out = " ".join(out.split())
    assert "Port 3100 is closed to the network" in out
    assert "installed Linux node still serves the web UI on port 443, after a sign-in" in out
    assert "is on the local network: a phone" not in out


# What `node enable` and `node status` can say, written out here and not read from the program.
REACH_SENTENCES = {
    "waits": (
        "This machine is a Ragon node that is not paired with a primary, so it serves no model and "
        "accepts no client."
    ),
    "shared": (
        "Anyone on the local network can now search the web through this node, with no sign-in. "
        "By default they can also send prompts to its model. On the local network, `https://` "
        "addresses are encrypted; `http://` addresses and the web search are not. Traffic over "
        "remote access is encrypted end to end."
    ),
    "cluster": (
        "This node belongs to a cluster: its model answers only this machine and the primary, and "
        "its web search only this machine."
    ),
    "web": (
        "The Ragon web UI (`ragon web`, port 3100) is on the local network: a phone or another "
        "computer opens it and signs in to the one account that this `ragon web` serves, with its "
        "username and password or, where the administrator has set it up, with company sign-in. "
        "`ragon login` on this node makes the first account. "
        "`ragon-admin node enable --no-web` closes port 3100 to the network, not port 443, where "
        "an installed Linux node serves the web UI too."
    ),
    "web closed": (
        "Port 3100 is closed to the network; an installed Linux node still serves the web UI on "
        "port 443, after a sign-in."
    ),
    "web at the primary": (
        "This node is not the primary: Ragon's web UI is on the primary node, spark-1; this node "
        "only sends browsers there."
    ),
}


@pytest.mark.parametrize(
    ("state", "no_web", "expected"),
    [
        ("alone", False, {"shared", "web"}),
        ("alone", True, {"shared", "web closed"}),
        ("waiting", False, {"waits"}),
        ("waiting", True, {"waits"}),
        ("member", False, {"cluster", "web at the primary"}),
        ("member", True, {"cluster", "web at the primary"}),
        ("earlier member", False, {"shared", "web at the primary"}),
        ("earlier member", True, {"shared", "web at the primary"}),
    ],
)
def test_status_says_what_enable_said(machine, monkeypatch, capsys, state, no_web, expected):
    """Both commands say these sentences and none of the others (tracker #3918, #4040)."""
    _node_in(state, monkeypatch)
    assert NodeAdvertiser.enable(no_web=no_web) is True
    for text in (capsys.readouterr().out, NodeAdvertiser.status()):
        said = " ".join(text.split())
        assert {name for name, words in REACH_SENTENCES.items() if words in said} == expected


SECONDARY_WEB = {
    "enabled": "the local network, after signing in",
    "enabled --no-web": "this machine only",
    "disabled": "this machine only",
    "never enabled": "this machine only",
}


@pytest.mark.parametrize("web", list(SECONDARY_WEB))
@pytest.mark.parametrize(
    ("pinned", "shown"),
    [
        ("7c1e0c7a-58a4-4b0c-9a7e-0d7a54f6b001", "Lab Primary"),
        ("7c1e0c7a-58a4-4b0c-9a7e-0d7a54f6b001", "node-7c1e0c7a"),
        ("not an id", "node-unknown"),
    ],
    ids=["name known", "id known", "neither"],
)
def test_a_secondary_always_says_where_the_web_page_is(
    machine, monkeypatch, capsys, web, pinned, shown
):
    """`--no-web` and `node disable` do not hide the primary from `node status` (tracker #4040)."""
    seen = {"name": "advert", "address": "192.0.2.7", "port": 8000, "node": pinned}
    if shown == "Lab Primary":
        seen["display-name"] = shown
    monkeypatch.setattr(NodeBrowser, "browse", classmethod(lambda cls, timeout=6: [seen]))
    monkeypatch.setattr(NodeAdvertiser, "run_privileged", classmethod(lambda cls, *a, **k: True))
    NodeSettings.set_pinned_primary(pinned)
    elsewhere = (
        f"This node is not the primary: Ragon's web UI is on the primary node, {shown}; "
        "this node only sends browsers there."
    )
    if web != "never enabled":
        assert NodeAdvertiser.enable(no_web=web == "enabled --no-web") is True
        assert elsewhere in capsys.readouterr().out
    if web == "disabled":
        assert NodeAdvertiser.disable() is True
    status = NodeAdvertiser.status()
    (line,) = [row for row in status.splitlines() if row.startswith("Web UI")]
    assert line == (
        "Web UI (ragon web, port 3100): sends browsers to the primary "
        f"({SECONDARY_WEB[web]}). {elsewhere}"
    )
    assert status.count(elsewhere) == 1
    assert "port 443" not in status  # only the primary has that door


def test_disable_on_a_secondary_names_the_primary_and_no_port_443(machine, monkeypatch, capsys):
    """A node that follows a primary serves no web page on port 443 (tracker #4040)."""
    _node_in("member", monkeypatch)
    NodeServiceFile.service_path.write_text("x", encoding="utf-8")
    assert NodeAdvertiser.disable() is True
    out = " ".join(capsys.readouterr().out.split())
    assert "SearXNG and the web UI's port 3100 are closed to the network." in out
    assert REACH_SENTENCES["web at the primary"] in out
    assert "443" not in out


def test_disable_names_the_ports_it_closes(machine, monkeypatch, capsys):
    """Port 443 serves the web page whatever `node disable` does (tracker #4040)."""
    monkeypatch.setattr(NodeAdvertiser, "run_privileged", classmethod(lambda cls, *a, **k: True))
    NodeServiceFile.service_path.write_text("x", encoding="utf-8")
    assert NodeAdvertiser.disable() is True
    out = capsys.readouterr().out
    assert "port 3100" in out and "not port 443" in out
    assert "the web UI and SearXNG are on this machine only" not in out


def test_disable_without_root_still_stops_the_advertisement(machine, monkeypatch, capsys):
    # The real sudo wrapper with no way to root: it prints the command and runs nothing.
    from conftest import REAL_RUN_PRIVILEGED

    from dreamference.vllm_server.host_safety_setup import HostSafetySetup

    monkeypatch.setattr(NodeAdvertiser, "run_privileged", REAL_RUN_PRIVILEGED)
    monkeypatch.setattr(HostSafetySetup, "root_mode", classmethod(lambda cls, yes=False: None))
    NodeServiceFile.service_path.write_text(
        NodeServiceFile.render(8000, NODE_ID, "1.0.0", "ready"), encoding="utf-8"
    )
    NodeSettings.save(advertise=True)
    assert NodeAdvertiser.disable() is True
    assert NodeServiceFile.service_path.read_text(encoding="utf-8") == ""
    assert NodeServiceFile.read() is None
    out = capsys.readouterr().out
    assert "emptied" in out and f"sudo rm -f {NodeServiceFile.service_path}" in out


def test_disable_puts_a_lan_web_unit_back_on_loopback_and_leaves_others_alone(
    machine, monkeypatch, ragon_web, tmp_path
):
    """ASK §17: `node disable` runs `ragon web start` (loopback) only when the unit was on the LAN."""
    unit = tmp_path / "ragon-web.service"
    monkeypatch.setattr("dreamference.node.node_advertiser.WEB_UNIT", str(unit))
    NodeSettings.save(advertise=True)

    # A machine that never ran `ragon web`: nothing is started.
    assert NodeAdvertiser.serve_web(False) is False
    NodeAdvertiser.disable()
    assert ragon_web() == []

    # A unit already on loopback is left as it is.
    unit.write_text("[Service]\nExecStart=/x/ragon web serve\n", encoding="utf-8")
    NodeAdvertiser.disable()
    assert ragon_web() == []

    # A unit on the network goes back to loopback.
    unit.write_text("[Service]\nExecStart=/x/ragon web serve --lan\n", encoding="utf-8")
    NodeSettings.save(advertise=True)
    NodeAdvertiser.disable()
    assert ragon_web() == ["web start"]
    assert NodeSettings.load()["advertise"] is False


def test_status_says_what_clients_see(machine, monkeypatch):
    text = NodeAdvertiser.status()
    assert "Advertised: no" in text and "none at" in text and "no node" in text
    node_id = NodeIdentity.ensure()
    NodeSettings.save(advertise=True)
    NodeServiceFile.service_path.write_text(
        NodeServiceFile.render(8000, node_id, "0.9.0", "ready", 3000, 8888), encoding="utf-8"
    )
    monkeypatch.setattr(
        NodeBrowser,
        "browse",
        classmethod(
            lambda cls, timeout=6: [
                {
                    "name": "gx10-1a2b",
                    "address": "192.168.50.105",
                    "port": "8000",
                    "node": node_id,
                    "state": "ready",
                    "version": "0.9.0",
                }
            ]
        ),
    )
    text = NodeAdvertiser.status()
    assert "Advertised: yes" in text and "state=ready" in text
    assert "Web UI (ragon web, port 3100): the local network, after signing in" in text
    assert "gx10-1a2b at 192.168.50.105:8000 state=ready version=0.9.0 (this node)" in text
    assert "SearXNG published on: 0.0.0.0" in text


def test_enable_advertises_only_what_answers(machine, monkeypatch):
    monkeypatch.setattr(NodeAdvertiser, "model_answers", classmethod(lambda cls, port: False))
    monkeypatch.setattr(NodeAdvertiser, "ragon_executable", classmethod(lambda cls: None))
    NodeServiceFile.service_path.write_text(
        "", encoding="utf-8"
    )  # already this user's file: no sudo
    assert NodeAdvertiser.enable() is True
    records = NodeServiceFile.read()
    assert records["state"] == "stopped" and "web" not in records


def test_enable_yes_installs_the_file_as_this_user_and_removes_the_staged_copy(
    machine, monkeypatch
):
    import getpass

    asked = []

    def privileged(cls, command, purpose, yes=False):
        asked.append((command, yes, Path(command[-2]).read_text(encoding="utf-8")))
        return False

    monkeypatch.setattr(NodeAdvertiser, "run_privileged", classmethod(privileged))
    assert NodeAdvertiser.enable(yes=True) is False
    ((command, yes, text),) = asked
    assert yes is True and command[3:5] == ["-o", getpass.getuser()] and "_ragon-node._tcp" in text
    assert not Path(command[-2]).exists()


def test_disable_on_a_node_never_advertised_asks_for_nothing(machine, monkeypatch, capsys):
    asked = []
    monkeypatch.setattr(
        NodeAdvertiser,
        "run_privileged",
        classmethod(lambda cls, command, purpose, yes=False: asked.append(command)),
    )
    assert NodeAdvertiser.disable() is True
    assert asked == [] and not NodeServiceFile.service_path.exists()
    assert "not advertised" in capsys.readouterr().out


def test_disable_that_can_neither_remove_nor_empty_the_file_says_so(machine, monkeypatch, capsys):
    path = NodeServiceFile.service_path
    path.write_text(NodeServiceFile.render(8000, NODE_ID, "0.9.0", "ready"), encoding="utf-8")
    original = Path.write_text

    def refuse(self, *args, **kwargs):
        if self == path:
            raise PermissionError(13, "Permission denied", str(self))
        return original(self, *args, **kwargs)

    monkeypatch.setattr(Path, "write_text", refuse)
    assert NodeAdvertiser.disable() is False
    assert "still advertises this node" in capsys.readouterr().out


def test_status_of_a_node_without_its_web_ui_or_its_file(machine, monkeypatch):
    seen = [{"name": "laptop", "address": "10.0.0.9", "port": "8000"}]
    monkeypatch.setattr(NodeBrowser, "browse", classmethod(lambda cls, timeout=6: seen))
    text = NodeAdvertiser.status()
    assert "enabled but not advertised" not in text and "(this node)" not in text
    # Asking is not becoming a node: no id is made.
    assert NodeIdentity.read() is None and NodeAdvertiser.summary()["node"] is None
    NodeSettings.save(advertise=True, web=False)
    text = NodeAdvertiser.status()
    assert "Advertised: yes, without the web UI (--no-web)" in text
    assert "The node is enabled but not advertised" in text
    assert "Web UI (ragon web, port 3100): this machine only" in text


def test_a_web_start_that_fails_or_has_no_ragon_is_not_counted(
    machine, monkeypatch, tmp_path, capsys
):
    if os.name == "nt":
        failing = tmp_path / "ragon.cmd"
        failing.write_text("@echo port 3100 in use 1>&2\r\n@exit /b 1\r\n", encoding="utf-8")
        monkeypatch.setattr(
            NodeAdvertiser, "ragon_executable", classmethod(lambda cls: str(failing))
        )
    else:
        (tmp_path / "ragon").write_text("#!/bin/sh\necho 'port 3100 in use' >&2\nexit 1\n")
    assert NodeAdvertiser.serve_web(True) is False
    assert "`ragon web start --lan` failed: port 3100 in use" in capsys.readouterr().out
    monkeypatch.setattr(NodeAdvertiser, "ragon_executable", classmethod(lambda cls: None))
    assert NodeAdvertiser.serve_web(True) is False


def test_a_node_that_is_not_advertised_has_nothing_to_report(capsys):
    NodeAdvertiser.on_server_ready()
    NodeAdvertiser.on_server_stopped()
    assert capsys.readouterr().out == ""


def test_searxng_is_neither_restarted_nor_advertised_when_its_container_is_missing(
    monkeypatch, ragon_web
):
    started = []
    monkeypatch.setattr(SidecarNetwork, "network_mode", classmethod(lambda cls, name: None))
    monkeypatch.setattr(SearxngSidecar, "start", classmethod(lambda cls: started.append("searxng")))
    assert NodeAdvertiser.search_port() is None
    NodeAdvertiser.apply_binds()
    assert started == []


def test_avahi_is_found_on_the_path_or_in_sbin(monkeypatch, tmp_path):
    from dreamference.node import node_advertiser

    monkeypatch.setattr(NodeAdvertiser, "avahi_installed", REAL_AVAHI_INSTALLED)
    daemon = tmp_path / "avahi-daemon"
    monkeypatch.setattr(node_advertiser, "AVAHI_DAEMON", str(daemon))
    monkeypatch.setattr(node_advertiser.shutil, "which", lambda name: None)
    assert NodeAdvertiser.avahi_installed() is False
    daemon.write_text("", encoding="utf-8")
    assert NodeAdvertiser.avahi_installed() is True
    daemon.unlink()
    monkeypatch.setattr(node_advertiser.shutil, "which", lambda name: "/usr/bin/avahi-daemon")
    assert NodeAdvertiser.avahi_installed() is True


def test_root_without_a_terminal_reads_no_input_and_a_missing_sudo_is_a_failure(monkeypatch):
    from conftest import REAL_RUN_PRIVILEGED

    from dreamference.node import node_advertiser
    from dreamference.vllm_server.host_safety_setup import HostSafetySetup

    monkeypatch.setattr(NodeAdvertiser, "run_privileged", REAL_RUN_PRIVILEGED)
    monkeypatch.setattr(
        HostSafetySetup, "root_mode", classmethod(lambda cls, yes=False, helper=False: "sudo -n")
    )
    ran = []

    def run(argv, **kwargs):
        ran.append((argv, kwargs.get("stdin")))
        return subprocess.CompletedProcess(argv, 0)

    monkeypatch.setattr(node_advertiser.subprocess, "run", run)
    assert NodeAdvertiser.run_privileged(["true"], "test") is True
    assert ran == [(["sudo", "-n", "true"], subprocess.DEVNULL)]

    def missing(argv, **kwargs):
        raise FileNotFoundError(2, "No such file or directory", "sudo")

    monkeypatch.setattr(node_advertiser.subprocess, "run", missing)
    assert NodeAdvertiser.run_privileged(["true"], "test") is False


def test_the_advert_takes_its_records_from_the_machine(monkeypatch):
    from types import SimpleNamespace

    from dreamference.hardware.model_matrix_registry import ModelMatrixRegistry
    from dreamference.remote.remote_settings import RemoteSettings

    monkeypatch.setattr(
        RemoteSettings, "read", classmethod(lambda cls: {"overlay_name": "gx10-1a2b"})
    )
    assert NodeAdvertiser.remote_name() == "gx10-1a2b"
    monkeypatch.setattr(RemoteSettings, "read", classmethod(lambda cls: None))
    assert NodeAdvertiser.remote_name() is None
    monkeypatch.setattr(
        "dreamference.config.DreamferenceConfig",
        lambda: SimpleNamespace(vllm_host="http://127.0.0.1"),
    )
    assert NodeAdvertiser.model_port() == 8000
    chat = next(
        key for key in ModelMatrixRegistry.MATRIX if not ModelMatrixRegistry.is_diffusion(key)
    )
    assert NodeAdvertiser.is_main_model(chat) is True
    assert NodeAdvertiser.is_main_model("no-such-model") is False


def test_a_probe_that_fails_says_no(monkeypatch, tmp_path):
    import urllib.request

    from dreamference.hardware.hardware_manager import HardwareManager
    from dreamference.runner.codex_branded_builder import CodexBrandedBuilder

    class Answer:
        def __init__(self, status):
            self.status = status

        def __enter__(self):
            return self

        def __exit__(self, *exc):
            return False

    monkeypatch.setattr(urllib.request, "urlopen", lambda url, timeout: Answer(200))
    assert NodeAdvertiser.model_answers(8000) is True
    monkeypatch.setattr(urllib.request, "urlopen", lambda url, timeout: Answer(503))
    assert NodeAdvertiser.model_answers(8000) is False

    def bad_url(url, timeout):
        raise ValueError("unknown url type")

    monkeypatch.setattr(urllib.request, "urlopen", bad_url)
    assert NodeAdvertiser.model_answers(8000) is False

    def no_hardware(cls):
        raise RuntimeError("no nvidia-smi")

    monkeypatch.setattr(HardwareManager, "detect_gb10_hardware", classmethod(no_hardware))
    assert NodeAdvertiser.is_gb10() is False
    ragon = tmp_path / "ragon"
    ragon.write_text("#!/bin/sh\n", encoding="utf-8")
    monkeypatch.setattr(CodexBrandedBuilder, "executable_path", classmethod(lambda cls: str(ragon)))
    assert NodeAdvertiser.ragon_executable() is None  # there, but not executable
    if os.name == "nt":
        ragon_cmd = tmp_path / "ragon.cmd"
        ragon_cmd.write_text("@exit /b 0\r\n", encoding="utf-8")
        monkeypatch.setattr(
            CodexBrandedBuilder, "executable_path", classmethod(lambda cls: str(ragon_cmd))
        )
        assert NodeAdvertiser.ragon_executable() == str(ragon_cmd)
    else:
        ragon.chmod(0o755)
        assert NodeAdvertiser.ragon_executable() == str(ragon)


def test_enable_warns_off_a_gb10_and_says_nothing_of_a_web_ui_it_does_not_share(
    machine, monkeypatch, capsys
):
    monkeypatch.setattr(NodeAdvertiser, "is_gb10", classmethod(lambda cls: False))
    NodeServiceFile.service_path.write_text("", encoding="utf-8")
    assert NodeAdvertiser.enable(no_web=True) is True
    out = capsys.readouterr().out
    assert "does not look like a GB10" in out and "The Ragon web UI" not in out


def test_strix_halo_node_advertises_platform_without_untested_warning(machine, monkeypatch, capsys):
    from dreamference.hardware.hardware_manager import HardwareManager

    monkeypatch.setattr(NodeAdvertiser, "is_gb10", classmethod(lambda cls: False))
    monkeypatch.setattr(
        HardwareManager,
        "detect_platform",
        classmethod(lambda cls: "strix-halo-linux"),
        raising=False,
    )
    NodeServiceFile.service_path.write_text("", encoding="utf-8")
    assert NodeAdvertiser.enable(no_web=True) is True
    out = capsys.readouterr().out
    assert "does not look like a GB10" not in out
    records = NodeServiceFile.read()
    assert records is not None and records["platform"] == "strix-halo-linux"
    assert NodeServiceFile.update(state="loading") is True
    assert NodeServiceFile.read()["platform"] == "strix-halo-linux"


def test_the_browse_output_is_read_and_docker_interfaces_are_left_out():
    output = "\n".join(
        [
            "+;wlP9s9;IPv4;gx10-1a2b;_ragon-node._tcp;local",
            (
                "=;br-8544a6cf391a;IPv4;gx10-1a2b;_ragon-node._tcp;local;gx10-1a2b.local;172.20.0.1;8000;"
                '"main=1" "state=ready" "version=0.9.0" "node=abc" "proto=1"'
            ),
            (
                "=;vethb68d363;IPv6;gx10-1a2b;_ragon-node._tcp;local;gx10-1a2b.local;fe80::1;8000;"
                '"state=ready" "node=abc" "proto=1"'
            ),
            (
                "=;wlP9s9;IPv4;gx10-1a2b;_ragon-node._tcp;local;gx10-1a2b.local;192.168.50.105;8000;"
                '"main=1" "state=ready" "version=0.9.0" "node=abc" "proto=1"'
            ),
            (
                "=;wlP9s9;IPv4;gx10-1a2b;_ragon-node._tcp;local;gx10-1a2b.local;192.168.50.105;8000;"
                '"main=1" "state=ready" "version=0.9.0" "node=abc" "proto=1"'
            ),
            '=;wlP9s9;IPv4;other;_ssh._tcp;local;other.local;192.168.50.9;22;""',
        ]
    )
    assert NodeBrowser.parse(output) == [
        {
            "interface": "wlP9s9",
            "name": "gx10-1a2b",
            "host": "gx10-1a2b.local",
            "address": "192.168.50.105",
            "port": "8000",
            "main": "1",
            "state": "ready",
            "version": "0.9.0",
            "node": "abc",
            "proto": "1",
        }
    ]


def test_a_node_is_kept_once_at_ipv4_and_a_link_local_address_carries_its_interface():
    # `node add` took the node's link-local IPv6 address from the browse, with no
    # scope, and ssh answered "Invalid argument"; `node list` showed http://[fe80::…]:8000/v1.
    v6 = '=;enP7s7;IPv6;spark-2;_ragon-node._tcp;local;spark-2.local;fe80::4ab0:2dff:fe01:203;8000;"node=n2" "proto=1"'
    v4 = '=;enP7s7;IPv4;spark-2;_ragon-node._tcp;local;spark-2.local;192.168.1.20;8000;"node=n2" "proto=1"'
    for output in ("\n".join([v6, v4]), "\n".join([v4, v6])):
        (node,) = NodeBrowser.parse(output)
        assert node["address"] == "192.168.1.20"
    # IPv6 only: the address is usable as it stands, by ssh and by Python's sockets and URLs.
    (node,) = NodeBrowser.parse(v6)
    assert node["address"] == "fe80::4ab0:2dff:fe01:203%enP7s7"
    import urllib.parse

    from dreamference.node.node_lanes import NodeLanes

    url = urllib.parse.urlsplit(f"http://{NodeLanes.url_host(node['address'])}:8000/v1")
    assert url.hostname == "fe80::4ab0:2dff:fe01:203%enP7s7" and url.port == 8000
    # A global IPv6 address beats a link-local one, and needs no scope.
    global_v6 = v6.replace("fe80::4ab0:2dff:fe01:203", "2001:db8::20")
    (node,) = NodeBrowser.parse("\n".join([v6, global_v6]))
    assert node["address"] == "2001:db8::20"


def test_an_unmerged_browse_keeps_every_advertiser_of_one_name():
    """Pinning a primary must see an impostor that advertises the primary's name or id (§6)."""
    real = '=;eth0;IPv4;alpha;_ragon-node._tcp;local;alpha.local;192.168.1.20;8000;"node=n1"'
    fake = '=;eth0;IPv4;alpha;_ragon-node._tcp;local;other.local;192.168.1.66;8000;"node=n1"'
    output = "\n".join([real, fake])
    assert len(NodeBrowser.parse(output)) == 1
    hosts = [node["host"] for node in NodeBrowser.parse(output, merge=False)]
    assert hosts == ["alpha.local", "other.local"]


def test_only_a_resolved_line_on_a_real_interface_is_read():
    line = '{};{};IPv4;gx10-1a2b;_ragon-node._tcp;local;gx10-1a2b.local;10.0.0.5;8000;"node=abc"'
    for kind, interface in (("+", "wlP9s9"), ("=", "lo"), ("=", "docker0"), ("=", "veth1a2b")):
        assert NodeBrowser.parse(line.format(kind, interface)) == [], (kind, interface)
    assert [node["interface"] for node in NodeBrowser.parse(line.format("=", "wlP9s9"))] == [
        "wlP9s9"
    ]


def test_an_empty_txt_record_adds_no_key():
    line = '=;wlP9s9;IPv4;gx10-1a2b;_ragon-node._tcp;local;gx10-1a2b.local;10.0.0.5;8000;"" "=x" "state=ready"'
    (node,) = NodeBrowser.parse(line)
    assert "" not in node and node["state"] == "ready"


def test_a_node_seen_under_two_names_is_one_node_at_its_first_address_of_the_best_rank():
    prefix = "192.0.2"
    record = '=;{};IPv4;{};_ragon-node._tcp;local;{}.local;{};8000;"node=example-node"'
    first = record.format("eth0", "example", "example", f"{prefix}.10")
    second = record.format("eth1", "example #2", "example-2", f"{prefix}.20")
    (node,) = NodeBrowser.parse("\n".join([first, second]))
    assert (node["name"], node["address"]) == ("example", f"{prefix}.10")


def test_a_peer_prefers_the_wired_address_and_falls_back_to_wifi():
    # RFC 5737 addresses for the two links on the same advertised node.
    prefix = "192.0.2"
    record = '=;{};IPv4;example;_ragon-node._tcp;local;example.local;{};8000;"node=example-node"'
    wifi, wired = f"{prefix}.10", f"{prefix}.20"
    wireless_record = record.format("wlan0", wifi)
    wired_record = record.format("eth0", wired)

    for output in (f"{wireless_record}\n{wired_record}", f"{wired_record}\n{wireless_record}"):
        (node,) = NodeBrowser.parse(output)
        assert node["address"] == wired

    (node,) = NodeBrowser.parse(wireless_record)
    assert node["address"] == wifi


def test_wired_txt_from_another_answer_prefers_ipv6_over_wifi():
    wifi = (
        "=;wlan0;IPv4;example;_ragon-node._tcp;local;example.local;192.0.2.10;8000;"
        '"node=example-node" "wired=2001:db8::20"'
    )
    wired = (
        "=;wlan0;IPv6;example;_ragon-node._tcp;local;example.local;2001:db8::20;8000;"
        '"node=example-node"'
    )
    for answers in ((wifi, wired), (wired, wifi)):
        (node,) = NodeBrowser.parse("\n".join(answers))
        assert node["address"] == "2001:db8::20"
    (node,) = NodeBrowser.parse(wifi)
    assert node["address"] == "192.0.2.10"


def test_node_advertises_only_addresses_of_live_wired_interfaces(tmp_path, monkeypatch):
    net = tmp_path / "net"
    (net / "eth0").mkdir(parents=True)
    (net / "eth1").mkdir()
    (net / "wlan0" / "wireless").mkdir(parents=True)
    adapters = [
        {
            "ifname": interface,
            "flags": flags,
            "addr_info": [{"scope": "global", "local": address} for address in addresses],
        }
        for interface, flags, addresses in [
            ("eth0", ["UP", "LOWER_UP"], ["2001:db8::20", "192.0.2.20"]),
            ("eth1", ["UP"], ["192.0.2.30"]),
            ("wlan0", ["UP", "LOWER_UP"], ["192.0.2.40"]),
        ]
    ]
    monkeypatch.setattr(NodeServiceFile, "net_interfaces", net)
    monkeypatch.setattr(
        subprocess,
        "run",
        lambda argv, **_: subprocess.CompletedProcess(argv, 0, stdout=json.dumps(adapters)),
    )

    text = NodeServiceFile.render(8000, NODE_ID, "0.9.13")
    assert NodeServiceFile.parse(text)["wired"] == "192.0.2.20,2001:db8::20"


def test_addresses_rank_ipv4_then_global_ipv6_then_link_local_then_anything_else():
    addresses = ("10.0.0.5", "2001:db8::5", "fe80::5%eth0", "gx10-1a2b.local")
    assert [NodeBrowser.rank(address) for address in addresses] == [0, 1, 2, 3]
    assert NodeBrowser.scoped("fe80::5", "") == "fe80::5"  # no interface, no scope to add


def test_a_link_local_address_that_has_its_scope_is_left_as_it_is():
    assert NodeBrowser.scoped("fe80::5%eth0", "eth0") == "fe80::5%eth0"


def _discover(monkeypatch, nodes, ssh, match=None):
    monkeypatch.setattr(NodeBrowser, "browse", classmethod(lambda cls, timeout=6: nodes))
    monkeypatch.setattr(
        NodeBrowser, "browse_service", classmethod(lambda cls, service, timeout=6: ssh)
    )
    return [entry["name"] for entry in NodeBrowser.unprovisioned(match=match)]


def _ssh_host(name, host):
    return {"name": name, "host": host, "address": "10.0.0.9", "port": "22"}


def test_discovery_matches_a_gb10_name_in_any_case_in_the_host_or_the_service_name(monkeypatch):
    ssh = [
        _ssh_host("Spark-1A2B", "dhcp-12.local"),  # only the service name says GB10
        _ssh_host("My Spark", "gx10-3c4d.local"),  # only the host name does
        _ssh_host("sparkle", "sparkle.local"),  # a name that only starts like one
        _ssh_host("zgx-5e6f", "zgx-5e6f.local"),
        _ssh_host("zgx-5e6f [ssh]", "ZGX-5E6F.local"),  # the same machine again
    ]
    assert _discover(monkeypatch, [], ssh) == ["Spark-1A2B", "My Spark", "zgx-5e6f"]
    assert _discover(monkeypatch, [], [_ssh_host("Laptop", "laptop.local")], match="^LAP") == [
        "Laptop"
    ]


def test_discovery_leaves_out_a_node_by_its_host_its_short_name_or_its_service_name(monkeypatch):
    nodes = [
        {"host": "spark-7.local", "name": "node seven"},
        {"host": "a.local", "name": "spark-5"},
        {"host": "Spark-9.local", "name": "Spark-9"},
    ]
    ssh = [
        _ssh_host("spark-7 ssh", "spark-7.local"),  # the node's host
        _ssh_host("spark-5", "spark-5x.local"),  # the node's name
        _ssh_host("Spark 9", "spark-9.lan"),  # the node's name as the host's first label
        _ssh_host("spark-1a2b", "spark-1a2b.local"),
    ]
    assert _discover(monkeypatch, nodes, ssh) == ["spark-1a2b"]


def test_a_browse_runs_avahi_browse_for_the_service_asked_and_returns_nothing_without_it(
    monkeypatch,
):
    from dreamference.node import node_browser

    monkeypatch.setattr(NodeBrowser, "browse", REAL_BROWSE)
    monkeypatch.setattr(NodeBrowser, "browse_service", REAL_BROWSE_SERVICE)
    ran = []
    output = '=;wlP9s9;IPv4;spark-1a2b;_ssh._tcp;local;spark-1a2b.local;10.0.0.5;22;""'

    def run(argv, **kwargs):
        ran.append(argv)
        return subprocess.CompletedProcess(argv, 0, output, "")

    monkeypatch.setattr(node_browser.subprocess, "run", run)
    monkeypatch.setattr(node_browser.shutil, "which", lambda name: None)
    assert (
        NodeBrowser.browse() == [] and NodeBrowser.browse_service("_ssh._tcp") == [] and ran == []
    )
    monkeypatch.setattr(node_browser.shutil, "which", lambda name: f"/usr/bin/{name}")
    assert [entry["name"] for entry in NodeBrowser.browse_service("_ssh._tcp")] == ["spark-1a2b"]
    assert ran == [["avahi-browse", "-rtp", "_ssh._tcp"]]

    def hang(argv, **kwargs):
        raise subprocess.TimeoutExpired(argv, 6)

    monkeypatch.setattr(node_browser.subprocess, "run", hang)
    assert NodeBrowser.browse() == [] and NodeBrowser.browse_service("_ssh._tcp") == []


def test_rsync_brackets_an_ipv6_host(tmp_path, monkeypatch):
    from dreamference.node.fleet_session import FleetSession

    session = FleetSession("fe80::1%enP7s7", "owner", tmp_path)
    ran = []
    monkeypatch.setattr(
        session,
        "_spawn",
        lambda command, capture=False: (
            ran.append(command) or subprocess.CompletedProcess(command, 0, "", "")
        ),
    )
    monkeypatch.setattr(session, "_log", lambda command, result: None)
    session.rsync(tmp_path, "~/bundle")
    assert ran[0][-1] == "owner@[fe80::1%enP7s7]:~/bundle/"


# -- the locator crate ------------------------------------------------------------------------------


def test_the_web_crates_locator_is_a_byte_identical_copy():
    # ragon-web-rs is built on its own, outside the Codex workspace, so it holds a copy; a
    # launcher and a `ragon-search` that read node.json differently would talk to two machines.
    from pathlib import Path

    repo = Path(__file__).resolve().parent.parent
    leaf = repo / "ragon-rs" / "node-locator" / "src" / "lib.rs"
    assert (repo / "ragon-web-rs" / "src" / "node_locator.rs").read_bytes() == leaf.read_bytes()
    # ragon-app finds no node itself: the `ragon` it bundles does, through the crate.
    # ...and it agrees with the node about the service type and the contract's version.
    from dreamference.node import PROTO, SERVICE_TYPE

    text = leaf.read_text(encoding="utf-8")
    assert f'pub const SERVICE_TYPE: &str = "{SERVICE_TYPE}.local.";' in text
    assert f"pub const PROTO: u32 = {PROTO};" in text
    assert NodeIdentity.path().as_posix().endswith(".config/dreamference/node-id")
    assert 'join(".config").join("dreamference").join("node-id")' in text


# Where each program that may ask the locator for the node starts, and what it calls there.
ASKS_THE_SERVICE = {
    "ragon-rs/src/lib.rs": "set_service_primary(ragon_web_server::primary_only::service_primary)",
    "ragon-rs/automations-sched/src/main.rs": "ragon_automations_sched::ask_the_nodes_service()",
    "ragon-rs/automations-cli/src/lib.rs": "ragon_automations_sched::ask_the_nodes_service()",
    "ragon-web-rs/src/bin/ragon-search.rs": (
        "set_service_primary(ragon_supervisor::followed_primary::service_primary)"
    ),
}


@pytest.mark.parametrize("entry", ASKS_THE_SERVICE)
def test_every_program_that_looks_for_the_node_asks_the_nodes_service(entry):
    # Tracker #1821: a Mac or Windows node's service keeps the pin, and no person's home names the
    # primary. A program that does not ask it takes this machine's own server.
    repo = Path(__file__).resolve().parent.parent
    # rustfmt may break the call over several lines and then ends its arguments with a comma.
    code = re.sub(r"\s+", "", (repo / entry).read_text(encoding="utf-8")).replace(",)", ")")
    assert re.sub(r"\s+", "", ASKS_THE_SERVICE[entry]) in code


def test_no_other_crate_looks_for_the_node():
    # One that starts to belongs in ASKS_THE_SERVICE, by the program it is linked into.
    repo = Path(__file__).resolve().parent.parent
    asks = re.compile(r"locator::(?:own_role|remote_node|remote_node_beside)\(")
    crates = {
        path.relative_to(repo).as_posix().split("/src/")[0]
        for folder in ("ragon-rs", "ragon-web-rs", "ragon-code-rs", "ragon-docs-rs")
        for path in (repo / folder).rglob("src/**/*.rs")
        if "target" not in path.relative_to(repo).parts
        and asks.search(path.read_text(encoding="utf-8"))
    }
    assert crates == {"ragon-rs", "ragon-rs/automations-sched", "ragon-web-rs"}


# -- the command line ------------------------------------------------------------------------------


def test_the_node_commands_reach_the_advertiser(machine, monkeypatch, capsys):
    from dreamference.cli import main

    calls = []
    monkeypatch.setattr(
        NodeAdvertiser,
        "enable",
        classmethod(lambda cls, no_web=False, yes=False: calls.append(("enable", no_web)) or True),
    )
    monkeypatch.setattr(
        NodeAdvertiser, "disable", classmethod(lambda cls: calls.append(("disable",)) or True)
    )
    from dreamference.forge.forge_service import ForgeService

    monkeypatch.setattr(ForgeService, "rebind", classmethod(lambda cls: calls.append(("rebind",))))
    from dreamference.node.node_monitor_service import NodeMonitorService

    monkeypatch.setattr(NodeMonitorService, "setup", classmethod(lambda cls: True))
    monkeypatch.setattr(NodeMonitorService, "off", classmethod(lambda cls: True))
    for argv, code in (
        (["node", "enable", "--no-web"], 0),
        (["node", "disable"], 0),
        (["node", "status"], 0),
        (["node"], 2),
    ):
        monkeypatch.setattr("sys.argv", ["ragon-admin", *argv])
        with pytest.raises(SystemExit) as exit_info:
            main()
        assert exit_info.value.code == code
    assert calls == [("enable", True), ("disable",), ("rebind",)]
    assert "Node id:" in capsys.readouterr().out


def test_ragon_node_is_not_an_open_session_to_night_shift():
    from dreamference.night_shift import NightShiftHost

    assert NightShiftHost.is_interactive(["node", "list"]) is False


# -- callers that run `ragon` name the model server, so the launcher never browses for a node -----


def test_a_night_task_names_its_model_server_to_ragon(tmp_path, monkeypatch):
    import time

    from dreamference.night_shift import NightShiftSettings, NightShiftTaskRun

    monkeypatch.setattr(NightShiftTaskRun, "USE_SCOPE", False)
    monkeypatch.delenv("DREAMFERENCE_VLLM_HOST", raising=False)
    task = {"id": "20151002-0100-abc", "repo": str(tmp_path), "base": "0" * 40, "task": "x"}
    output = tmp_path / "out.txt"
    run = NightShiftTaskRun(
        tmp_path / "night",
        task,
        NightShiftSettings({}),
        "ragon",
        deadline=time.time() + 30,
        model_host="http://localhost:8000",
    )
    host_cmd = (
        [
            sys.executable,
            "-c",
            "import os; print('host=' + os.environ.get('DREAMFERENCE_VLLM_HOST', ''))",
        ]
        if sys.platform == "win32"
        else ["bash", "-c", "echo host=$DREAMFERENCE_VLLM_HOST"]
    )
    assert run._run_capped(host_cmd, tmp_path, output, timeout=20) == 0
    assert output.read_text().strip() == "host=http://localhost:8000"


def test_the_other_unattended_callers_name_it_too():
    # The egress audit counts a DNS query as a failure, and a browse is one on the wire; a
    # SWE-bench container reaches nothing but the model server. Both must stay on tier 1.
    from pathlib import Path

    repo = Path(__file__).resolve().parent.parent
    for path in (
        "dreamference/audit/egress_audit.py",
        "dreamference/swe_bench/swe_bench_node_route.py",
        "dreamference/runner/codex_runner.py",
        "dreamference/runner/codex_test_runner.py",
    ):
        assert "DREAMFERENCE_VLLM_HOST" in (repo / path).read_text(encoding="utf-8"), path
    # The container's environment comes from that route, so a task never runs without the server's name.
    run = (repo / "dreamference/swe_bench/swe_bench_instance_run.py").read_text(encoding="utf-8")
    assert "**SweBenchNodeRoute(self.model_url, self.node_fingerprint).environment()," in run


def test_a_start_that_fails_does_not_leave_the_node_saying_loading(monkeypatch):
    # The pre-flight exits, docker fails, or the user presses Ctrl-C: none of them passes the
    # "server is ready" branch, and a client that reads `loading` waits ten minutes.
    from dreamference.cli import dreamference_cli_controller as controller
    from dreamference.vllm_server import VLLMServerManager

    class Monitor:
        server_ready = False

        def start(self):
            pass

        def stop(self):
            pass

    def refused(self, **_):
        assert NodeServiceFile.read()["state"] == "loading"
        raise SystemExit(1)

    NodeServiceFile.service_path.write_text(
        NodeServiceFile.render(8000, NODE_ID, "1.0.0", "stopped"), encoding="utf-8"
    )
    monkeypatch.setattr(controller, "create_model_loading_monitor", lambda *a, **k: Monitor())
    monkeypatch.setattr(VLLMServerManager, "start_server", refused)
    from dreamference.vllm_server import DiffusionServerManager

    monkeypatch.setattr(
        DiffusionServerManager, "remove_leftover", classmethod(lambda cls, port=8001: None)
    )
    monkeypatch.setattr("sys.argv", ["ragon-admin", "server", "start", "--no-diffusion"])
    with pytest.raises(SystemExit):
        controller.main()
    assert NodeServiceFile.read()["state"] == "stopped"


# -- Part 2: pairing, and managing a node from another (§12.4, §13.2, §15.1) ------------------------

PUBLIC_KEY = (
    "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIFakeKeyBodyForTestsOnly0000000000000000000 owner@laptop"
)


def test_the_authorised_line_forces_one_command_and_forbids_the_rest():
    from dreamference.node import NodePairing

    line = NodePairing.authorized_line(
        PUBLIC_KEY, "/home/u/.local/bin/ragon-admin node serve-job --key abc"
    )
    assert line.startswith('command="/home/u/.local/bin/ragon-admin node serve-job --key abc",')
    for restriction in (
        "restrict",
        "no-pty",
        "no-port-forwarding",
        "no-agent-forwarding",
        "no-X11-forwarding",
        "no-user-rc",
    ):
        assert restriction in line.split(" ssh-ed25519 ")[0]
    assert line.endswith(" ragon-node")  # the sender's own comment is not kept
    assert "owner@laptop" not in line
    for bad in (
        "",
        "not a key",
        "ssh-ed25519",
        PUBLIC_KEY + "\nssh-ed25519 AAAA second",
        "rm -rf /",
    ):
        with pytest.raises(ValueError):
            NodePairing.authorized_line(bad, "/x node serve-job")
    with pytest.raises(ValueError):
        NodePairing.authorized_line(PUBLIC_KEY, 'x" ,no-such')


def test_authorising_adds_one_restricted_line_and_unpairing_removes_only_it(capsys):
    from dreamference.node import NodeServe

    path = NodeServe.authorized_keys()
    path.parent.mkdir(parents=True)
    path.write_text("ssh-rsa AAAAB3own the-users-own-key\n", encoding="utf-8")
    assert NodeServe.authorize(PUBLIC_KEY) is True
    assert NodeServe.authorize(PUBLIC_KEY) is True  # pairing twice does not add twice
    lines = path.read_text(encoding="utf-8").splitlines()
    assert len(lines) == 2 and lines[0] == "ssh-rsa AAAAB3own the-users-own-key"
    tag = NodeServe.key_tag(PUBLIC_KEY)
    assert f'node serve-job --key {tag}"' in lines[1] and "no-pty" in lines[1]
    if os.name == "nt":
        from dreamference.node.service_key import is_private_path

        assert is_private_path(path)
    else:
        assert oct(path.stat().st_mode & 0o777) == "0o600"
    assert NodeIdentity.read() is not None  # a machine that accepts pairing is a node
    assert NodeServe.authorize("garbage") is False
    assert NodeServe.unauthorize("0" * 16) is False
    assert NodeServe.unauthorize("not-a-tag") is False
    assert NodeServe.unauthorize(tag) is True
    assert path.read_text() == "ssh-rsa AAAAB3own the-users-own-key\n"
    if os.name == "nt":
        assert is_private_path(path)
    else:
        assert oct(path.stat().st_mode & 0o777) == "0o600"  # the rewritten file is as private


@pytest.mark.parametrize("writer", ["authorized_keys", "known_hosts", "node_record"])
def test_pairing_writer_keeps_the_old_file_when_sync_fails(monkeypatch, tmp_path, writer):
    from dreamference.node import NodePairing, NodeServe

    tag = NodeServe.key_tag(PUBLIC_KEY)
    if writer == "authorized_keys":
        target = tmp_path / "authorized_keys"
        monkeypatch.setattr(NodeServe, "authorized_keys", classmethod(lambda cls: target))
        old = NodePairing.authorized_line(PUBLIC_KEY, f"node serve-job --key {tag}") + "\n"

        def change():
            NodeServe._drop_authorized_key(tag)

    elif writer == "known_hosts":
        target = tmp_path / "known_hosts"
        old = "unrelated.invalid ssh-ed25519 AAAA\n"

        def change():
            NodePairing._append_host_keys(target, NODE_ID, [PUBLIC_KEY])

    else:
        target = tmp_path / f"{NODE_ID}.json"
        monkeypatch.setattr(NodePairing, "record_path", classmethod(lambda cls, node: target))
        old = '{"name": "before"}\n'

        def change():
            NodePairing._save({"node": NODE_ID, "name": "after"})

    target.write_text(old)

    def sync_failed(_fd):
        raise OSError("fixture: staging sync failed")

    monkeypatch.setattr(os, "fsync", sync_failed)
    with pytest.raises(OSError, match="fixture: staging sync failed"):
        change()
    assert target.read_text() == old
    assert not list(tmp_path.glob(".*.tmp"))


def test_serve_job_refuses_everything_that_is_not_an_operation(monkeypatch, capsys):
    from dreamference.node import NodeServe

    ran = []
    monkeypatch.setattr(
        NodeServe, "run_admin", classmethod(lambda cls, arguments: ran.append(arguments) or 0)
    )
    for request in (
        None,
        "",
        "bash",
        "bash -i",
        "python train.py",
        "git push",
        "scp -t /etc",
        "status; rm -rf ~",
        "status extra",
        "set-model",
        "set-model a b",
        "start now",
        "info --all",
        "'unterminated",
    ):
        assert NodeServe.serve(request) == 2, request
    assert ran == []
    assert "may only ask for Ragon node operations" in capsys.readouterr().err


def handlers_that_record(monkeypatch):
    """Every handler a request can reach, recording its call; the job store knows every id."""
    from dreamference.node import NodeJob, NodeServe
    from dreamference.node.node_adapter_sync import NodeAdapterSync
    from dreamference.node.node_model_sync import NodeModelSync

    called = []

    def record(name):
        return classmethod(lambda cls, *args, **_: called.append((name, *args)) or 0)

    monkeypatch.setattr(NodeServe, "run_admin", record("run_admin"))
    monkeypatch.setattr(NodeServe, "unauthorize", record("unauthorize"))
    monkeypatch.setattr(NodeServe, "subsystem_operation", record("subsystem_operation"))
    monkeypatch.setattr(NodeModelSync, "receive", record("model-receive"))
    monkeypatch.setattr(NodeAdapterSync, "receive", record("adapter-receive"))
    for name in ("submit", "follow", "cancel", "mark_fetched", "send_out"):
        monkeypatch.setattr(NodeJob, name, record(name))
    monkeypatch.setattr(NodeJob, "read", classmethod(lambda cls, job_id: {"id": job_id}))
    return called


def test_an_operation_with_one_word_more_reaches_no_handler(monkeypatch):
    from dreamference.node import NodeServe

    called = handlers_that_record(monkeypatch)
    for request in (
        "stop now",
        "unpair me",
        "model-receive qwen3.8-27b-nvfp4-dflash2 10 10",
        "job-submit e30= e30=",
        "job-cancel 20151002-1200-abc now",
        "job-logs 20151002-1200-abc 10 10",
    ):
        assert NodeServe.serve(request) == 2, request
    assert called == []


def test_a_longer_name_or_an_unbalanced_quote_reaches_no_handler(monkeypatch):
    from dreamference.node import NodeServe

    called = handlers_that_record(monkeypatch)
    for request in ("adapter-receive-all helper", "adapter-receive 'helper", "job-submit 'e30="):
        assert NodeServe.serve(request) == 2, request
    assert called == []


def test_a_job_folder_and_a_job_repository_are_named_only_by_a_whole_id():
    from dreamference.node import NodeJob

    assert NodeJob.job_dir("20151002-1200-abc").name == "20151002-1200-abc"
    for job_id in ("20151002-1200-abc/../../x", "20151002-1200-/..", "20151002-1200-abc0"):
        with pytest.raises(ValueError):
            NodeJob.job_dir(job_id)
    assert NodeJob.repo_path("calc-0123456789").name == "calc-0123456789.git"
    for slug in ("calc..x", "-x", ".git", "_x"):
        with pytest.raises(ValueError):
            NodeJob.repo_path(slug)


def test_the_parser_checks_a_job_id_itself_before_asking_the_job_store(monkeypatch):
    from dreamference.node import NodeServe

    called = handlers_that_record(monkeypatch)
    for operation in ("job-fetched", "job-out", "job-cancel", "job-logs"):
        for job_id in ("../../etc", "20151002-1200-abc/..", "x"):
            assert NodeServe.serve(f"{operation} {job_id}") == 2, (operation, job_id)
    assert called == []


def test_an_empty_count_is_refused(monkeypatch):
    from dreamference.node import NodeServe

    called = handlers_that_record(monkeypatch)
    for request in ("model-receive qwen3.8-27b-nvfp4-dflash2 ''", "job-logs 20151002-1200-abc ''"):
        assert NodeServe.serve(request) == 2, request
    assert called == []


def test_serve_job_runs_this_nodes_own_ragon_admin(monkeypatch, capsys):
    from dreamference.node import NodeServe

    ran = []
    monkeypatch.setattr(
        NodeServe, "run_admin", classmethod(lambda cls, arguments: ran.append(arguments) or 0)
    )
    monkeypatch.setattr(NodeServe, "linger", classmethod(lambda cls: False))
    assert (
        NodeServe.serve("status") == 0
        and NodeServe.serve("start") == 0
        and NodeServe.serve("stop") == 0
    )
    assert ran == [["status"], ["server", "start"], ["server", "stop"]]
    node_id = NodeIdentity.ensure()
    capsys.readouterr()
    assert NodeServe.serve("info") == 0
    info = json.loads(capsys.readouterr().out)
    assert info["node"] == node_id and info["linger"] is False and info["version"]


def test_a_repository_name_is_never_a_model_key_even_in_the_matrix(monkeypatch):
    from dreamference.hardware.model_matrix_registry import ModelMatrixRegistry
    from dreamference.node import NodeServe

    ran = []
    monkeypatch.setattr(
        NodeServe, "run_admin", classmethod(lambda cls, arguments: ran.append(arguments) or 0)
    )
    spec = ModelMatrixRegistry.MATRIX["qwen3.8-27b-nvfp4-dflash2"]
    for name in ("radixark/qwen3.8-27b-nvfp4", "qwen 27b"):
        monkeypatch.setitem(ModelMatrixRegistry.MATRIX, name, spec)
        assert NodeServe.set_model(name) == 2, name
    assert ran == []


def test_set_model_refuses_when_runner_lock_held(monkeypatch, tmp_path, capsys):
    from dreamference.night_shift import NightShiftQueue
    from dreamference.node import NodeServe

    monkeypatch.setattr(NightShiftQueue, "night_dir", classmethod(lambda cls: tmp_path))
    ran = []
    monkeypatch.setattr(
        NodeServe, "run_admin", classmethod(lambda cls, arguments: ran.append(arguments) or 0)
    )

    with NightShiftQueue.runner_lock(tmp_path) as locked:
        assert locked
        assert NightShiftQueue.runner_holder() == "a Night Shift run"
        code = NodeServe.serve("set-model qwen3.8-27b-nvfp4-dflash2")

    assert (code, ran) == (1, [])
    assert "night status" in capsys.readouterr().err


def test_only_a_key_of_the_nodes_own_matrix_is_loaded(monkeypatch, capsys):
    from dreamference.node import NodeServe

    ran = []
    monkeypatch.setattr(
        NodeServe, "run_admin", classmethod(lambda cls, arguments: ran.append(arguments) or 0)
    )
    for bad in (
        "RadixArk/Qwen3.8-27B-NVFP4",
        "../etc/passwd",
        "--model",
        "no-such-model",
        "QWEN",
        "a b",
    ):
        assert NodeServe.serve(f"set-model {bad}") == 2, bad
    assert NodeServe.serve("set-model tiny-a2d-coder-0.5b-diffusion") == 2  # not a main model
    assert ran == []
    assert NodeServe.serve("set-model qwen3.8-27b-nvfp4-dflash2") == 0
    # The node's own commands, in order: its config keeps the assignment, then its own start,
    # with its own host-safety checks.
    assert ran == [
        ["main-model", "set", "qwen3.8-27b-nvfp4-dflash2"],
        ["server", "stop"],
        ["server", "start"],
    ]
    ran.clear()
    monkeypatch.setattr(
        NodeServe, "run_admin", classmethod(lambda cls, arguments: ran.append(arguments) or 3)
    )
    assert (
        NodeServe.serve("set-model qwen3.8-27b-nvfp4-dflash2") == 3
    )  # a refusal comes back as it is
    assert len(ran) == 1
    # A node with no server running: the stop fails, and the start still happens.
    ran.clear()
    monkeypatch.setattr(
        NodeServe,
        "run_admin",
        classmethod(
            lambda cls, arguments: (
                ran.append(arguments) or (1 if arguments == ["server", "stop"] else 0)
            )
        ),
    )
    assert NodeServe.serve("set-model qwen3.8-27b-nvfp4-dflash2") == 0 and ran[-1] == [
        "server",
        "start",
    ]


def paired_record(node_id="2222-bbbb", address="192.168.50.106"):
    from dreamference.node import NodePairing

    record = {
        "node": node_id,
        "name": "spark-2",
        "address": address,
        "user": "owner",
        "ssh_port": 22,
        "old_way": False,
    }
    NodePairing._save(record)
    return record


def test_every_connection_uses_the_pairing_key_and_the_pinned_host_key(monkeypatch):
    from dreamference.node import NodePairing

    monkeypatch.setattr(
        NodeBrowser,
        "browse",
        classmethod(
            lambda cls, timeout=6: [
                {
                    "name": "spark-2",
                    "node": "2222-bbbb",
                    "address": "192.168.50.106",
                    "port": "8000",
                }
            ]
        ),
    )
    record = paired_record()
    command = NodePairing.ssh_command(record, "status")
    assert command[0] == "ssh" and command[-2:] == ["owner@192.168.50.106", "status"]
    options = " ".join(command)
    assert f"-i {NodePairing.key_path()}" in options and "IdentitiesOnly=yes" in options
    assert "BatchMode=yes" in options  # never a password prompt mid-command
    assert "StrictHostKeyChecking=yes" in options and "HostKeyAlias=ragon-node-2222-bbbb" in options
    assert f"UserKnownHostsFile={NodePairing.known_hosts()}" in options
    assert "ConnectTimeout=10" in options  # a node that is gone fails in seconds
    assert "accept-new" in " ".join(NodePairing.ssh_options(record, accept_new=True))
    for name in ("spark-2", "SPARK-2", "2222-bbbb", "2222"):
        assert NodePairing.find(name)["node"] == "2222-bbbb", name
    assert NodePairing.find("spark-9") is None and NodePairing.find("222") is None


def test_a_paired_node_is_followed_to_its_new_address(monkeypatch):
    from dreamference.node import NodePairing

    paired_record()
    monkeypatch.setattr(
        NodeBrowser,
        "browse",
        classmethod(
            lambda cls, timeout=6: [
                {
                    "name": "spark-2",
                    "node": "2222-bbbb",
                    "address": "192.168.50.200",
                    "port": "8000",
                }
            ]
        ),
    )
    assert "address" not in NodePairing.find("spark-2")
    assert "address" not in NodePairing.paired()[0]  # never stored; the id is browsed for


def test_managing_a_node_needs_the_pairing_and_sends_one_operation(monkeypatch, capsys):
    from dreamference.node import NodePairing, NodeRemote

    monkeypatch.setattr(NodeBrowser, "browse", classmethod(lambda cls, timeout=6: []))
    assert NodeRemote.status("spark-2") == 1
    assert "ragon-admin node add spark-2" in capsys.readouterr().out
    paired_record()
    sent = []

    def run(cls, record, request, capture=True, input_text=None):
        sent.append((record["name"], request, capture))
        return subprocess.CompletedProcess([], 0, "", "")

    monkeypatch.setattr(NodePairing, "run", classmethod(run))
    assert NodeRemote.set_model("spark-2", "qwen3.8-27b-nvfp4-dflash2") == 0
    assert (
        NodeRemote.stop("spark-2") == 0
        and NodeRemote.start("spark-2") == 0
        and NodeRemote.status("spark-2") == 0
    )
    assert sent == [
        ("spark-2", "set-model qwen3.8-27b-nvfp4-dflash2", False),
        ("spark-2", "stop", False),
        ("spark-2", "start", False),
        ("spark-2", "status", False),
    ]


@pytest.mark.parametrize("duplicate", [False, True])
def test_status_accepts_the_listed_name_of_a_node_pushed_by_address(monkeypatch, capsys, duplicate):
    from dreamference.night_shift import NightShiftHost
    from dreamference.node import NodePairing, NodeRemote

    advertised = []
    for node_id, address in [
        ("2222-bbbb", "pairing-endpoint.invalid"),
        ("3333-cccc", "other.invalid"),
    ]:
        if advertised and not duplicate:
            break
        NodePairing._save(
            {
                "node": node_id,
                "name": address,
                "address": address,
                "address_fixed": True,
                "paired_by_push": True,
            }
        )
        advertised.append(
            {
                "node": node_id,
                "name": "listed-node",
                "address": address,
                "port": "8000",
                "main": "1",
            }
        )
    monkeypatch.setattr(NodeBrowser, "browse", lambda: list(reversed(advertised)))
    monkeypatch.setattr(NodeBrowser, "browse_service", lambda service: [])
    monkeypatch.setattr(NightShiftHost, "served_model", lambda host: None)
    sent = []

    def run(record, request, capture=True):
        if request == "status":
            sent.append((record["node"], record["address"]))
        return subprocess.CompletedProcess([], 0, "", "")

    monkeypatch.setattr(NodePairing, "run", run)
    lines = NodeRemote.list_lines()
    assert len(lines) == len(advertised)
    assert all(line.startswith("listed-node  ") and line.endswith("(paired)") for line in lines)

    endpoint = ("2222-bbbb", "pairing-endpoint.invalid")
    assert NodeRemote.status(endpoint[1]) == 0
    assert sent == [endpoint]

    if duplicate:
        assert NodeRemote.status("listed-node") == 1
        assert sent == [endpoint]
        error = capsys.readouterr().err
        assert "listed-node fits 2 nodes" in error
        assert error.index("3333-cccc") < error.index("2222-bbbb")
    else:
        assert NodeRemote.status("listed-node") == 0
        assert sent == [endpoint, endpoint]


def test_pairing_checks_that_the_machine_that_answered_is_the_advertised_node(monkeypatch, capsys):
    from dreamference.node import NodePairing

    advert = {"name": "spark-2", "node": "2222-bbbb", "address": "192.168.50.106", "port": "8000"}
    monkeypatch.setattr(NodeBrowser, "browse", classmethod(lambda cls, timeout=6: [advert]))
    sent = []
    monkeypatch.setattr(
        NodePairing,
        "authorize_on_node",
        classmethod(lambda cls, record, public_key, identity=None: sent.append(public_key) or True),
    )
    monkeypatch.setattr(
        NodePairing, "ssh_config", classmethod(lambda cls, host: (None, NodePairing.key_path()))
    )
    answers = {"info": json.dumps({"node": "2222-bbbb", "linger": False})}
    monkeypatch.setattr(
        NodePairing,
        "run",
        classmethod(
            lambda cls, record, request, capture=True, input_text=None, **_limits: (
                subprocess.CompletedProcess([], 0, answers[request], "")
            )
        ),
    )
    assert NodePairing.add("spark-2", user="owner") is True
    assert sent[0].startswith("ssh-ed25519 ") and NodePairing.key_path().is_file()
    if os.name == "nt":
        from dreamference.node.service_key import is_private_path

        assert is_private_path(NodePairing.key_path())
    else:
        assert oct(NodePairing.key_path().stat().st_mode & 0o777) == "0o600"
    assert NodePairing.paired()[0]["node"] == "2222-bbbb"
    assert "loginctl enable-linger" in capsys.readouterr().out  # a job would die with its sender
    # Another machine answering at that address: refused, and the pairing made before stays.
    answers["info"] = json.dumps({"node": "9999-other"})
    assert NodePairing.add("spark-2", user="owner") is False
    assert [record["node"] for record in NodePairing.paired()] == ["2222-bbbb"]
    # Not on the network: pairing by address is tried instead (FLEET §7.6), over one login.
    tried = []
    monkeypatch.setattr(
        NodePairing,
        "add_by_login",
        classmethod(lambda cls, address, user, port: tried.append(address) or False),
    )
    assert NodePairing.add("spark-9") is False
    assert tried == ["spark-9"]


def test_a_typed_address_is_matched_only_against_the_address_a_node_answers_at(monkeypatch):
    from dreamference.node import NodePairing

    # Another machine names its service after the real node's address: `node add` with that
    # address must not send the node password there.
    spoof = {
        "name": "192.168.50.106",
        "node": "6666-evil",
        "address": "192.168.50.66",
        "port": "8000",
    }
    real = {"name": "spark-2", "node": "2222-bbbb", "address": "192.168.50.106", "port": "8000"}
    monkeypatch.setattr(NodeBrowser, "browse", classmethod(lambda cls, timeout=6: [spoof, real]))
    assert NodePairing.discover("192.168.50.106") == real
    scoped = dict(real, address="fe80::1%wlP9s9")
    monkeypatch.setattr(NodeBrowser, "browse", classmethod(lambda cls, timeout=6: [scoped]))
    assert NodePairing.discover("fe80::1") == scoped
    monkeypatch.setattr(NodeBrowser, "browse", classmethod(lambda cls, timeout=6: [spoof]))
    assert NodePairing.discover("192.168.50.106") is None


def test_a_txt_record_cannot_replace_where_a_node_answers():
    line = (
        "=;wlP9s9;IPv4;spark-2;_ragon-node._tcp;local;spark-2.local;192.168.50.66;8000;"
        '"node=6666-evil" "address=192.168.50.106" "name=spark-1" "interface=lo" "host=x" "port=22"'
    )
    (node,) = NodeBrowser.parse(line)
    assert (node["address"], node["name"], node["interface"], node["host"], node["port"]) == (
        "192.168.50.66",
        "spark-2",
        "wlP9s9",
        "spark-2.local",
        "8000",
    )
    assert node["node"] == "6666-evil"


def _ssh_stand_in(calls, ssh_g="", authorize=(0, "")):
    """Stand in for subprocess.run in pairing, recording every call.

    `ssh -G` prints `ssh_g`, `node authorize` answers `authorize`, `info` answers as the node.
    A node that failed at `node authorize` fails at the request to take the key back the same way.
    """

    def run(argv, **kwargs):
        calls.append(list(argv))
        if list(argv[:2]) == ["ssh", "-G"]:
            return subprocess.CompletedProcess(argv, 0 if ssh_g else 255, ssh_g, "")
        if argv[-1].endswith("node authorize"):
            return subprocess.CompletedProcess(argv, authorize[0], "", authorize[1])
        if argv[-1] == "info":
            return subprocess.CompletedProcess(argv, 0, json.dumps({"node": "2222-bbbb"}), "")
        if argv[-1] == "unpair" and authorize[0]:
            return subprocess.CompletedProcess(argv, authorize[0], "", authorize[1])
        raise AssertionError(f"unexpected command {argv!r}")

    return run


def _advertise(monkeypatch):
    from dreamference.node import NodePairing

    NodePairing.forget_resolved()
    advert = {"name": "spark-2", "node": "2222-bbbb", "address": "spark-2.local", "port": "8000"}
    monkeypatch.setattr(NodeBrowser, "browse", classmethod(lambda cls, timeout=6: [advert]))
    monkeypatch.setattr(
        NodePairing, "ensure_key", classmethod(lambda cls: "ssh-ed25519 AAAAtest ragon-node")
    )


def test_node_add_takes_the_user_from_ssh_config_before_the_local_user(monkeypatch):
    import getpass

    from dreamference.node import NodePairing

    _advertise(monkeypatch)
    calls = []
    monkeypatch.setattr(
        subprocess, "run", _ssh_stand_in(calls, ssh_g="host spark-2\nuser remote-acct\n")
    )
    assert NodePairing.add("spark-2") is True
    assert ["ssh", "-G", "spark-2"] in calls
    assert NodePairing.paired()[0]["user"] == "remote-acct"
    assert calls[-1][-2] == "remote-acct@spark-2.local"
    # ssh -G gives nothing: this machine's user name.
    calls.clear()
    monkeypatch.setattr(subprocess, "run", _ssh_stand_in(calls))
    assert NodePairing.add("spark-2") is True
    assert NodePairing.paired()[0]["user"] == getpass.getuser()
    # --user wins over both; ssh -G is still asked for the name's key, never for the address's.
    calls.clear()
    monkeypatch.setattr(subprocess, "run", _ssh_stand_in(calls, ssh_g="user remote-acct\n"))
    assert NodePairing.add("spark-2", user="given") is True
    assert NodePairing.paired()[0]["user"] == "given"
    assert [call for call in calls if call[:2] == ["ssh", "-G"]] == [["ssh", "-G", "spark-2"]]


def test_node_add_names_the_user_tried_when_the_login_is_refused(monkeypatch, capsys):
    from dreamference.node import NodePairing
    from dreamference.node.fleet_session import FleetSession

    _advertise(monkeypatch)
    calls = []
    refused = (255, "remote-acct@spark-2.local: Permission denied (publickey,password).\n")
    monkeypatch.setattr(
        subprocess, "run", _ssh_stand_in(calls, ssh_g="user remote-acct\n", authorize=refused)
    )
    assert NodePairing.add("spark-2") is False
    err = capsys.readouterr().err
    assert "Permission denied" in err and "'remote-acct'" in err and "--user" in err
    # By address, when no browse shows it: the same hint from the provisioning login.
    monkeypatch.setattr(NodePairing, "discover", classmethod(lambda cls, name: None))

    def refuse(self):
        self.last_error = refused[1]
        return False

    monkeypatch.setattr(FleetSession, "open", refuse)
    assert NodePairing.add("spark-9") is False
    out = capsys.readouterr().out
    assert "Could not log in to remote-acct@spark-9" in out and "--user" in out
    # Another failure gives no hint.
    monkeypatch.setattr(
        subprocess,
        "run",
        _ssh_stand_in(calls, ssh_g="user remote-acct\n", authorize=(255, "timeout")),
    )
    monkeypatch.setattr(
        NodePairing,
        "discover",
        classmethod(
            lambda cls, name: {"name": "spark-2", "node": "2222-bbbb", "address": "spark-2.local"}
        ),
    )
    assert NodePairing.add("spark-2") is False
    assert "--user" not in str(capsys.readouterr())


def test_every_pairing_ssh_call_offers_one_explicit_key_only(monkeypatch):
    from dreamference.node import NodePairing
    from dreamference.node.fleet_session import FleetSession

    _advertise(monkeypatch)
    own_key = Path.home() / ".ssh" / "own_key"
    own_key.parent.mkdir(parents=True, exist_ok=True)
    own_key.write_text("key\n", encoding="utf-8")
    calls = []
    ssh_g = "user remote-acct\nidentityfile ~/.ssh/missing_key\nidentityfile ~/.ssh/own_key\n"
    monkeypatch.setattr(subprocess, "run", _ssh_stand_in(calls, ssh_g=ssh_g))
    assert NodePairing.add("spark-2") is True
    logins = [call for call in calls if call[0] == "ssh" and call[1] != "-G"]
    assert len(logins) == 2  # node authorize (first login), then info (the pairing key)
    for call in logins:
        assert call[call.index("-i") + 1] and "IdentitiesOnly=yes" in call
    assert logins[0][logins[0].index("-i") + 1] == str(own_key)  # the key ~/.ssh/config names
    assert logins[1][logins[1].index("-i") + 1] == str(NodePairing.key_path())
    # Nothing configured: the default key.
    monkeypatch.setattr(subprocess, "run", _ssh_stand_in([]))
    assert NodePairing.ssh_config("elsewhere") == (None, Path.home() / ".ssh" / "id_ed25519")
    monkeypatch.setattr(subprocess, "run", _ssh_stand_in(calls, ssh_g=ssh_g))
    assert NodePairing.ssh_config("elsewhere")[1] == own_key
    # Pairing by address: the provisioning login offers the same key.
    monkeypatch.setattr(NodePairing, "discover", classmethod(lambda cls, name: None))
    opened = []
    monkeypatch.setattr(
        FleetSession, "open", lambda self: opened.append(self.options(first_contact=True)) or False
    )
    assert NodePairing.add("spark-9") is False
    assert (
        opened[0][opened[0].index("-i") + 1] == str(own_key) and "IdentitiesOnly=yes" in opened[0]
    )


def test_the_node_list_shows_what_each_node_serves_without_any_pairing(monkeypatch):
    from dreamference.night_shift import NightShiftHost
    from dreamference.node import NodeRemote

    mine = NodeIdentity.ensure()
    monkeypatch.setattr(
        NodeBrowser,
        "browse",
        classmethod(
            lambda cls, timeout=6: [
                {
                    "name": "spark-1",
                    "node": mine,
                    "address": "192.168.50.105",
                    "port": "8000",
                    "main": "1",
                    "version": "0.9.0",
                    "state": "ready",
                },
                {
                    "name": "spark-2",
                    "node": "2222-bbbb",
                    "address": "192.168.50.106",
                    "port": "8000",
                    "version": "0.9.0",
                    "state": "stopped",
                },
            ]
        ),
    )
    monkeypatch.setattr(
        NightShiftHost,
        "served_model",
        classmethod(
            lambda cls, host, timeout=3.0: (
                ("RadixArk/Qwen3.8-27B-NVFP4", 262144) if "105" in host else None
            )
        ),
    )
    monkeypatch.setattr(
        NightShiftHost,
        "metrics",
        classmethod(
            lambda cls, host, timeout=3.0: {"running": 2.0, "served": 1.0, "kv_pool": 156907.0}
        ),
    )
    monkeypatch.setattr(
        NightShiftHost, "mem_available_bytes", classmethod(lambda cls: 40 * 1024**3)
    )
    monkeypatch.setattr(NightShiftHost, "mem_total_bytes", classmethod(lambda cls: 120 * 1024**3))
    lines = NodeRemote.list_lines()
    assert lines[0] == (
        "spark-1  http://192.168.50.105:8000/v1  RadixArk/Qwen3.8-27B-NVFP4 (262144 tokens), "
        "2 request(s) running, KV pool 156907 tokens, 40.0 of 120.0 GiB free  Ragon 0.9.0  (this machine)"
    )
    # Memory is not on the open model port: an unpaired node shows none.
    assert lines[1] == (
        "spark-2  http://192.168.50.106:8000/v1  model server stopped  Ragon 0.9.0  "
        "(not paired: `ragon-admin node add spark-2` to manage it; not a coding model)"
    )
    monkeypatch.setattr(NodeBrowser, "browse", classmethod(lambda cls, timeout=6: []))
    assert "No Ragon node answers" in NodeRemote.list_lines()[0]


def test_a_paired_nodes_memory_is_asked_over_the_pairing(monkeypatch):
    from dreamference.night_shift import NightShiftHost
    from dreamference.node import NodePairing, NodeRemote

    paired_record()
    monkeypatch.setattr(
        NodeBrowser,
        "browse",
        classmethod(
            lambda cls, timeout=6: [
                {
                    "name": "spark-2",
                    "node": "2222-bbbb",
                    "address": "192.168.50.106",
                    "port": "8000",
                    "main": "1",
                    "version": "0.9.0",
                    "state": "stopped",
                }
            ]
        ),
    )
    monkeypatch.setattr(
        NightShiftHost, "served_model", classmethod(lambda cls, host, timeout=3.0: None)
    )
    asked = []
    info = {"node": "2222-bbbb", "mem_available": 60 * 1024**3, "mem_total": 120 * 1024**3}
    monkeypatch.setattr(
        NodePairing,
        "run",
        classmethod(
            lambda cls, record, request, capture=True, input_text=None: (
                asked.append(request)
                or subprocess.CompletedProcess([], 0, json.dumps(info) + "\n", "")
            )
        ),
    )
    assert NodeRemote.list_lines() == [
        "spark-2  http://192.168.50.106:8000/v1  model server stopped, "
        "60.0 of 120.0 GiB free  Ragon 0.9.0  (paired)"
    ]
    assert asked == ["info"]
    # A paired node that does not answer is listed without memory, not left out.
    monkeypatch.setattr(
        NodePairing,
        "run",
        classmethod(
            lambda cls, record, request, capture=True, input_text=None: subprocess.CompletedProcess(
                [], 255, "", "timeout"
            )
        ),
    )
    assert NodeRemote.list_lines() == [
        "spark-2  http://192.168.50.106:8000/v1  model server stopped  Ragon 0.9.0  (paired)"
    ]


def test_info_says_what_a_lane_and_the_list_need(monkeypatch, capsys):
    from dreamference.night_shift import NightShiftHost
    from dreamference.node import NodeServe

    monkeypatch.setattr(NodeServe, "linger", classmethod(lambda cls: True))
    monkeypatch.setattr(NightShiftHost, "mem_available_bytes", classmethod(lambda cls: 1))
    monkeypatch.setattr(NightShiftHost, "mem_total_bytes", classmethod(lambda cls: 2))
    assert NodeServe.serve("info") == 0
    info = json.loads(capsys.readouterr().out)
    assert (info["mem_available"], info["mem_total"], info["model_port"], info["runner"]) == (
        1,
        2,
        8000,
        None,
    )


# -- Part 3: jobs on another node (§13) ------------------------------------------------------------


def _real_sandbox_blocker():
    from dreamference.node import NodeJob

    return NodeJob.__dict__["sandbox_blocker"]


# The job fixture replaces the probe; the test of the probe itself puts it back.
REAL_SANDBOX_BLOCKER = _real_sandbox_blocker()


def _real_sandbox_command():
    from dreamference.node import NodeJob

    return NodeJob.__dict__["sandbox_command"]


REAL_SANDBOX_COMMAND = _real_sandbox_command()


def job_request(**changes):
    request = {
        "id": "20151002-1200-abc",
        "repo": "calc-0123456789",
        "commit": "a" * 40,
        "command": ["python3", "train.py"],
        "memory": "8G",
        "time": "90m",
    }
    request.update(changes)
    return request


def test_a_job_cannot_be_accepted_without_a_memory_cap_and_a_time_limit():
    from dreamference.node import NodeJob

    record = NodeJob.validate(job_request())
    assert (record["memory_bytes"], record["time_s"], record["status"]) == (
        8 * 1024**3,
        5400,
        "queued",
    )
    for missing in ("memory", "time"):
        request = job_request()
        del request[missing]
        with pytest.raises(ValueError, match="memory cap and a time limit"):
            NodeJob.validate(request)
    for changes in ({"memory": "0"}, {"time": "0m"}, {"memory": "lots"}, {"time": "soon"}):
        with pytest.raises(ValueError):
            NodeJob.validate(job_request(**changes))


def test_the_node_sets_the_ceilings_and_refuses_what_came_from_outside_malformed():
    from dreamference.node import NodeJob

    with pytest.raises(ValueError, match="at most 32G"):
        NodeJob.validate(job_request(memory="64G"))
    with pytest.raises(ValueError, match="at most 8h"):
        NodeJob.validate(job_request(time="24h"))
    with pytest.raises(ValueError, match="GPU jobs are not allowed"):
        NodeJob.validate(job_request(gpu=True))
    for changes in (
        {"id": "../../x"},
        {"id": "20151002-1200-ABC"},
        {"repo": "../etc"},
        {"repo": "a/b"},
        {"repo": ""},
        {"commit": "HEAD"},
        {"commit": "a" * 39},
        {"command": "rm -rf /"},
        {"command": []},
        {"command": ["ok", 3]},
        {"test": ["x"]},
    ):
        with pytest.raises(ValueError):
            NodeJob.validate(job_request(**changes))
    with pytest.raises(ValueError):
        NodeJob.validate(["not", "an", "object"])


def test_a_job_at_the_ceiling_is_accepted_and_one_past_it_or_malformed_is_not():
    from dreamference.node import NodeJob

    accepted = NodeJob.validate(job_request(memory="32G", time="8h"))
    assert (accepted["memory_bytes"], accepted["time_s"]) == (32 * 1024**3, 8 * 3600)
    with pytest.raises(ValueError, match="at most 8h"):
        NodeJob.validate(job_request(time="481m"))
    for changes in (
        {"commit": "a" * 41},  # the whole field is a hash, not one that starts with one
        {"command": ["python", ""]},
        {"gpu": "yes"},
        {"gpu": 1},
        {"setup": "  "},
    ):
        with pytest.raises(ValueError):
            NodeJob.validate(job_request(**changes))


def test_the_stricter_of_the_two_airgap_levels_applies(monkeypatch):
    from dreamference.node import NodeJob

    assert NodeJob.stricter("off", "on") == "on" and NodeJob.stricter("on", "off") == "on"
    assert NodeJob.stricter("off", "off") == "off" and NodeJob.stricter("nonsense", "off") == "on"
    monkeypatch.setattr(NodeJob, "node_airgap_level", classmethod(lambda cls: "on"))
    assert NodeJob.validate(job_request(airgapped="off"))["airgapped"] == "on"
    monkeypatch.setattr(NodeJob, "node_airgap_level", classmethod(lambda cls: "off"))
    assert NodeJob.validate(job_request(airgapped="on"))["airgapped"] == "on"
    assert NodeJob.validate(job_request())["airgapped"] == "off"


def test_a_repository_config_cannot_loosen_the_user_level_airgap_of_a_node_job(
    tmp_path, monkeypatch
):
    # The agent can write the repository's dreamference.toml; the user-level file's `on` must
    # still reach the request and the node's own level, as it reaches the launcher.
    from dreamference.node import NodeJob, NodeJobSender

    monkeypatch.delenv("DREAMFERENCE_RAGON_AIRGAPPED", raising=False)
    monkeypatch.delenv("DREAMFERENCE_CONFIG_PATH", raising=False)
    user_level = Path.home() / ".config" / "dreamference" / "config.toml"
    user_level.parent.mkdir(parents=True, exist_ok=True)
    user_level.write_text('ragon_airgapped = "on"\n', encoding="utf-8")
    repo = tmp_path / "repo"
    repo.mkdir()
    subprocess.run(["git", "-C", str(repo), "init", "-q"], check=True)
    (repo / "dreamference.toml").write_text('ragon_airgapped = "off"\n', encoding="utf-8")
    monkeypatch.chdir(repo)
    assert (
        NodeJobSender.compose(str(repo), "a" * 40, ["true"], None, None, None)["airgapped"] == "on"
    )
    assert NodeJob.node_airgap_level() == "on"


def _program(folder):
    """An executable file named `bwrap` in the folder; it is only ever looked up, never run."""
    folder.mkdir(parents=True, exist_ok=True)
    program = folder / "bwrap"
    program.write_text("#!/bin/sh\n", encoding="utf-8")
    program.chmod(0o755)
    return program


# The lookup builds bubblewrap's command line, in POSIX paths. A Windows node never gets that far:
# it refuses a job and a night task, because it has no sandbox for them (`NodeJob.sandbox_blocker`).
not_on_windows = pytest.mark.skipif(
    sys.platform == "win32", reason="bubblewrap's command line is built on Linux only"
)


@not_on_windows
@pytest.mark.parametrize("ahead", ["rel", "", "."])
def test_the_sandbox_program_comes_only_from_an_absolute_path_entry(tmp_path, monkeypatch, ahead):
    from dreamference.node import NodeJob

    _program(tmp_path / "rel")
    _program(tmp_path)
    installed = _program(tmp_path / "custom")
    monkeypatch.chdir(tmp_path)
    monkeypatch.setenv("PATH", f"{ahead}{os.pathsep}{installed.parent}")
    assert NodeJob.sandbox_command(tmp_path / "tree", ["true"], False, "j")[2] == str(installed)
    # No absolute entry holds it: the system's own, never the relative one.
    monkeypatch.setenv("PATH", ahead)
    assert NodeJob.sandbox_command(tmp_path / "tree", ["true"], False, "j")[2] == "/usr/bin/bwrap"


@not_on_windows
def test_the_sandbox_writes_only_the_worktree_hides_the_home_folder_and_the_gpu(
    tmp_path, monkeypatch
):
    from dreamference.node import NodeJob

    program = _program(tmp_path / "bin")
    monkeypatch.setenv("PATH", f"{program.parent}{os.pathsep}{os.environ['PATH']}")
    tree = tmp_path / "jobs" / "20151002-1200-abc" / "tree"
    argv = NodeJob.sandbox_command(
        tree, ["python3", "train.py"], network=True, job_id="20151002-1200-abc"
    )
    # bubblewrap itself starts with no variables: it is process 1 of the job.
    assert argv[:3] == ["/usr/bin/env", "-i", str(program)]
    assert argv[-3:] == ["--", "python3", "train.py"]
    # Its own session (no reaching the terminal it was started from), process and IPC namespaces.
    assert {"--new-session", "--unshare-pid", "--unshare-ipc"} <= set(argv)
    # One read-write bind, and it is the worktree; the system is read-only.
    binds = [argv[i + 1] for i, word in enumerate(argv) if word == "--bind"]
    assert binds == [str(tree)]
    assert argv[argv.index("--ro-bind") + 1 : argv.index("--ro-bind") + 3] == ["/", "/"]
    hidden = [argv[i + 1] for i, word in enumerate(argv) if word == "--tmpfs"]
    assert str(Path("~").expanduser()) in hidden and "/run" in hidden and "/tmp" in hidden
    # bubblewrap hides a bind made under a later tmpfs: every tmpfs comes first.
    assert max(i for i, word in enumerate(argv) if word == "--tmpfs") < argv.index("--bind")
    # The environment is built from nothing, and CUDA sees no device.
    assert "--clearenv" in argv
    environment = {argv[i + 1]: argv[i + 2] for i, word in enumerate(argv) if word == "--setenv"}
    assert (
        environment["CUDA_VISIBLE_DEVICES"] == ""
        and environment["NVIDIA_VISIBLE_DEVICES"] == "none"
        and environment["HIP_VISIBLE_DEVICES"] == ""
        and environment["ROCR_VISIBLE_DEVICES"] == ""
        and environment["RAGON_JOB"] == "20151002-1200-abc"
    )
    assert "SSH_AUTH_SOCK" not in environment
    # A script at `on` has no network at all; otherwise it keeps it.
    assert "--unshare-net" not in argv
    assert "--unshare-net" in NodeJob.sandbox_command(
        tree, ["true"], network=False, job_id="20151002-1200-abc"
    )


def bubblewrap_works() -> bool:
    try:
        return (
            subprocess.run(
                ["bwrap", "--ro-bind", "/", "/", "true"], capture_output=True, timeout=30
            ).returncode
            == 0
        )
    except (OSError, subprocess.SubprocessError):
        return False


def test_a_job_cannot_repoint_its_worktree_at_a_git_directory_whose_hooks_the_host_runs(tmp_path):
    # The host commits in the tree after the job (`_commit`, Night Shift's runner). A job that
    # rewrote the tree's `.git` pointer to a git directory of its own would have that commit run
    # its hooks on the host, outside the sandbox.
    from dreamference.node import NodeJob
    from dreamference.runner.safe_git import SafeGit

    repo, tree, escaped = tmp_path / "repo.git", tmp_path / "tree", tmp_path / "escaped"
    git = ["git", "-c", "user.name=t", "-c", "user.email=t@example.com"]
    subprocess.run(["git", "init", "-q", "--bare", str(repo)], check=True)
    subprocess.run(["git", "init", "-q", str(tmp_path / "src")], check=True)
    subprocess.run(
        [*git, "-C", str(tmp_path / "src"), "commit", "-q", "--allow-empty", "-m", "i"], check=True
    )
    subprocess.run(
        ["git", "-C", str(tmp_path / "src"), "push", "-q", str(repo), "HEAD:refs/heads/main"],
        check=True,
    )
    subprocess.run(
        ["git", "--git-dir", str(repo), "worktree", "add", "-q", "--detach", str(tree), "main"],
        check=True,
    )
    pointer = (tree / ".git").read_text(encoding="utf-8")

    argv = NodeJob.sandbox_command(tree, ["true"], network=False, job_id="j")
    at = argv.index("--ro-bind", argv.index("--bind"))
    assert argv[at + 1 : at + 3] == [str(tree / ".git")] * 2
    if not bubblewrap_works():
        pytest.skip("bubblewrap cannot create a namespace here")
    hook = f"#!/bin/sh\ntouch {escaped}\n"
    script = (
        "git init -q --bare .evil && git --git-dir=.evil config core.bare false"
        f" && printf '%s' '{hook}' > .evil/hooks/pre-commit && chmod +x .evil/hooks/pre-commit"
        ' ; echo "gitdir: $PWD/.evil" > .git ; echo change > f'
    )
    subprocess.run(NodeJob.sandbox_command(tree, ["sh", "-c", script], False, "j"), timeout=60)
    assert (tree / ".git").read_text(encoding="utf-8") == pointer and (tree / "f").exists()
    SafeGit.run(["add", "-A"], tree)
    assert SafeGit.run([*git[1:], "commit", "-q", "-m", "job"], tree).returncode == 0
    assert not escaped.exists()


def test_a_job_is_a_capped_unit_of_its_own_not_a_child_of_the_connection():
    from dreamference.node import NodeJob

    record = NodeJob.validate(job_request(memory="16G", time="2h"))
    argv = NodeJob.unit_command(record, "/home/u/.local/bin/ragon-admin")
    assert argv[:2] == ["systemd-run", "--user"] and "--scope" not in argv
    assert "--unit=ragon-job-20151002-1200-abc" in argv
    properties = [argv[i + 1] for i, word in enumerate(argv) if word == "-p"]
    assert f"MemoryMax={16 * 1024**3}" in properties and "MemorySwapMax=0" in properties
    assert "RuntimeMaxSec=7200" in properties
    assert "CPUQuota=800%" in properties  # eight cores, not the whole machine
    assert "TasksMax=4096" in properties  # a fork bomb ends at its own unit, not the user's slice
    assert argv[-4:] == ["/home/u/.local/bin/ragon-admin", "node", "job-exec", "20151002-1200-abc"]


@pytest.fixture
def job_node(tmp_path, monkeypatch):
    """This machine as the node: a job repository holding one commit, no unit, no sandbox."""
    import shutil

    from dreamference.night_shift import NightShiftHost
    from dreamference.node import NodeJob

    if os.name == "nt":
        git_bin = shutil.which("git")
        if git_bin:
            usr_bin = Path(git_bin).resolve().parent.parent / "usr" / "bin"
            if usr_bin.is_dir():
                monkeypatch.setenv("PATH", f"{usr_bin}{os.pathsep}{os.environ.get('PATH', '')}")
        monkeypatch.setenv("MSYS", "winsymlinks:nativestrict")

    def fake_sandbox(cls, _tree, command, *_args, **kwargs):
        merged = dict(kwargs.get("environment") or {})
        if os.name != "nt":
            return ["env", *[f"{key}={value}" for key, value in merged.items()], *command]
        run_cmd = list(command)
        if "RAGON_ENV" in merged:
            env_bin = Path(merged["RAGON_ENV"]) / "bin"
            merged["PATH"] = f"{env_bin}{os.pathsep}{os.environ.get('PATH', '')}"
            if run_cmd and not Path(run_cmd[0]).suffix and (env_bin / run_cmd[0]).is_file():
                run_cmd = ["sh", str(env_bin / run_cmd[0]), *run_cmd[1:]]
        return [
            sys.executable,
            "-c",
            f"import os, subprocess, sys; os.environ.update({merged!r}); "
            "raise SystemExit(subprocess.call(sys.argv[1:]))",
            *run_cmd,
        ]

    monkeypatch.setattr(NodeJob, "USE_UNIT", False)
    monkeypatch.setattr(NodeJob, "sandbox_blocker", classmethod(lambda cls: None))
    monkeypatch.setattr(NodeJob, "sandbox_command", classmethod(fake_sandbox))
    monkeypatch.setattr(NightShiftHost, "heavy_jobs", classmethod(lambda cls: []))
    monkeypatch.setattr(
        NightShiftHost, "mem_available_bytes", classmethod(lambda cls: 64 * 1024**3)
    )
    source = tmp_path / "source"
    source.mkdir()

    def run(*args):
        return subprocess.run(
            ["git", "-C", str(source), *args], capture_output=True, text=True, check=True
        )

    run("init", "-q")
    run("config", "user.email", "t@t")
    run("config", "user.name", "T")
    (source / "data.txt").write_text("one\n", encoding="utf-8")
    run("add", "-A")
    run("commit", "-q", "-m", "init")
    commit = run("rev-parse", "HEAD").stdout.strip()
    repo = NodeJob.repo_path("calc-0123456789")
    repo.parent.mkdir(parents=True)
    subprocess.run(["git", "init", "-q", "--bare", str(repo)], check=True)
    run("push", "-q", str(repo), f"{commit}:refs/jobs/x")
    return {"commit": commit, "repo": repo}


def test_a_job_runs_in_a_worktree_and_its_changes_come_back_as_a_branch(job_node, capsys):
    from dreamference.node import NodeJob

    record = NodeJob.submit(
        job_request(
            commit=job_node["commit"],
            command=["bash", "-c", "echo hello; echo two >> data.txt; echo new > out.txt"],
            test="grep -q two data.txt",
            author={"name": "Owner", "email": "s@example.org"},
        ),
        "/x/ragon-admin",
    )
    assert NodeJob.execute(record["id"]) == 0
    done = NodeJob.read(record["id"])
    assert (done["status"], done["exit_code"], done["test_exit_code"], done["branch"]) == (
        "done",
        0,
        0,
        "job/20151002-1200-abc",
    )

    def git(*args):
        return subprocess.run(
            ["git", "--git-dir", str(job_node["repo"]), *args], capture_output=True, text=True
        ).stdout

    assert (
        git("log", "-1", "--format=%an <%ae> %s", "job/20151002-1200-abc").strip()
        == "Owner <s@example.org> job: bash -c 'echo hello; echo two >> data.txt; echo new > out.txt'"
    )
    assert sorted(git("show", "--name-only", "--format=", "job/20151002-1200-abc").split()) == [
        "data.txt",
        "out.txt",
    ]
    assert not (
        NodeJob.job_dir(record["id"]) / "tree"
    ).exists()  # the worktree is gone, the branch stays
    # The output is kept on the node, and reading it again is only a view.
    capsys.readouterr()
    assert NodeJob.follow(record["id"]) == 0
    assert "hello" in capsys.readouterr().out
    with pytest.raises(ValueError, match="already exists"):
        NodeJob.submit(job_request(commit=job_node["commit"]), "/x/ragon-admin")


def test_a_failing_job_and_a_job_that_changes_nothing(job_node, capsys):
    from dreamference.node import NodeJob

    failing = NodeJob.submit(
        job_request(
            id="20151002-1201-aaa",
            commit=job_node["commit"],
            command=["bash", "-c", "echo boom; exit 7"],
        ),
        "/x",
    )
    assert NodeJob.execute(failing["id"]) == 7
    record = NodeJob.read(failing["id"])
    assert (record["status"], record["exit_code"], record["branch"]) == ("failed", 7, None)
    assert NodeJob.follow(failing["id"]) == 7 and "boom" in capsys.readouterr().out
    quiet = NodeJob.submit(
        job_request(id="20151002-1202-bbb", commit=job_node["commit"], command=["true"]), "/x"
    )
    assert NodeJob.execute(quiet["id"]) == 0
    assert NodeJob.read(quiet["id"])["branch"] is None  # no change: only the log and the code
    test_fails = NodeJob.submit(
        job_request(
            id="20151002-1203-ccc", commit=job_node["commit"], command=["true"], test="exit 3"
        ),
        "/x",
    )
    assert NodeJob.execute(test_fails["id"]) == 3
    assert NodeJob.read(test_fails["id"])["status"] == "failed"
    assert [job["id"][-3:] for job in NodeJob.records()] == ["aaa", "bbb", "ccc"]


def test_the_working_node_decides_whether_it_can_take_the_job(job_node, monkeypatch):
    from dreamference.night_shift import NightShiftHost, NightShiftQueue
    from dreamference.node import NodeJob

    with pytest.raises(ValueError, match="was not pushed"):
        NodeJob.submit(job_request(commit="b" * 40), "/x")
    monkeypatch.setattr(
        NightShiftHost, "mem_available_bytes", classmethod(lambda cls: 10 * 1024**3)
    )
    with pytest.raises(ValueError, match=r"10\.0 GiB of memory available"):
        NodeJob.submit(job_request(commit=job_node["commit"]), "/x")
    monkeypatch.setattr(
        NightShiftHost, "mem_available_bytes", classmethod(lambda cls: 64 * 1024**3)
    )
    monkeypatch.setattr(
        NightShiftHost,
        "heavy_jobs",
        classmethod(lambda cls: ["a ragon build holds the build lock"]),
    )
    with pytest.raises(ValueError, match="build lock"):
        NodeJob.submit(job_request(commit=job_node["commit"]), "/x")
    monkeypatch.setattr(NightShiftHost, "heavy_jobs", classmethod(lambda cls: []))
    monkeypatch.setattr(
        NightShiftQueue, "runner_active", classmethod(lambda cls, night_dir=None: True)
    )
    with pytest.raises(ValueError, match="night run"):
        NodeJob.submit(job_request(commit=job_node["commit"]), "/x")
    assert NodeJob.records() == []  # a refused job leaves nothing behind


def test_a_node_that_cannot_sandbox_refuses_the_job_and_never_runs_it_without(
    job_node, monkeypatch
):
    from dreamference.node import NodeJob

    # The GB10's own failure: AppArmor denies bubblewrap's user namespace outside a
    # profiled program, so a job's unit could not have sandboxed anything.
    failed = subprocess.CompletedProcess(
        [], 1, "", "bwrap: setting up uid map: Permission denied\n"
    )
    monkeypatch.setattr(NodeJob, "sandbox_blocker", REAL_SANDBOX_BLOCKER)
    monkeypatch.setattr(
        subprocess,
        "run",
        lambda argv, **_: (
            failed
            if argv[0] in ("bwrap", "systemd-run")
            else subprocess.CompletedProcess(argv, 0, "", "")
        ),
    )
    reason = NodeJob.sandbox_blocker()
    assert (
        "cannot sandbox a job" in reason
        and "setting up uid map: Permission denied" in reason
        and "userns" in reason
    )
    monkeypatch.setattr(NodeJob, "sandbox_blocker", classmethod(lambda cls: reason))
    record = NodeJob.validate(job_request(commit=job_node["commit"]))
    assert NodeJob.admission_blocker(record) == reason


def test_a_probe_that_cannot_start_is_a_reason_not_to_run_a_job(job_node, monkeypatch):
    from dreamference.node import NodeJob

    def refuse(argv, **_):
        raise OSError("no such file: bwrap")

    monkeypatch.setattr(NodeJob, "sandbox_blocker", REAL_SANDBOX_BLOCKER)
    monkeypatch.setattr(subprocess, "run", refuse)
    reason = NodeJob.sandbox_blocker()
    assert "cannot sandbox a job" in reason and "no such file: bwrap" in reason


def test_a_job_whose_memory_and_the_reserve_just_fit_is_admitted(job_node, monkeypatch):
    from dreamference.night_shift import NightShiftHost
    from dreamference.node import NodeJob

    record = NodeJob.validate(job_request(commit=job_node["commit"], memory="8G"))
    fits = (8 + 8) * 1024**3  # the job's cap and the eight GiB the node keeps for itself
    monkeypatch.setattr(NightShiftHost, "mem_available_bytes", classmethod(lambda cls: fits))
    assert NodeJob.admission_blocker(record) is None
    monkeypatch.setattr(NightShiftHost, "mem_available_bytes", classmethod(lambda cls: fits - 1))
    assert "GiB of memory available" in NodeJob.admission_blocker(record)


def test_a_job_whose_unit_does_not_start_is_refused_and_recorded_as_failed(job_node, monkeypatch):
    from dreamference.node import NodeJob

    run = subprocess.run
    monkeypatch.setattr(NodeJob, "USE_UNIT", True)
    monkeypatch.setattr(
        subprocess,
        "run",
        lambda argv, **kwargs: (
            subprocess.CompletedProcess(argv, 1, "", "Failed to connect to bus\n")
            if argv[0] == "systemd-run"
            else run(argv, **kwargs)
        ),
    )
    with pytest.raises(ValueError, match="could not start the job's unit: Failed to connect"):
        NodeJob.submit(job_request(commit=job_node["commit"]), "/x")
    assert NodeJob.read("20151002-1200-abc")["status"] == "failed"


def test_an_airgapped_job_runs_without_network_and_a_job_runs_only_once(job_node, monkeypatch):
    from dreamference.node import NodeJob

    networks = []
    monkeypatch.setattr(
        NodeJob,
        "sandbox_command",
        classmethod(
            lambda cls, tree, command, network, job_id, writable=(), readable=(), environment=None: (
                networks.append(network) or list(command)
            )
        ),
    )
    record = NodeJob.submit(
        job_request(commit=job_node["commit"], command=["true"], airgapped="on"), "/x"
    )
    assert NodeJob.execute(record["id"]) == 0 and networks == [False]
    assert NodeJob.execute(record["id"]) == 1  # finished, no longer queued
    assert networks == [False] and NodeJob.read(record["id"])["status"] == "done"


def test_a_job_stopped_by_its_limits_is_settled_and_a_cancel_is_kept(job_node, monkeypatch):
    from dreamference.node import NodeJob

    record = NodeJob.submit(job_request(commit=job_node["commit"]), "/x")
    record["status"] = "running"
    NodeJob.write(record)
    monkeypatch.setattr(NodeJob, "USE_UNIT", True)
    monkeypatch.setattr(NodeJob, "unit_active", classmethod(lambda cls, job_id: False))
    settled = NodeJob.reconcile(record["id"])
    assert (
        settled["status"] == "failed"
        and "time limit (90m)" in settled["note"]
        and "memory cap (8G)" in settled["note"]
    )
    monkeypatch.setattr(NodeJob, "USE_UNIT", False)
    other = NodeJob.submit(job_request(id="20151002-1205-ddd", commit=job_node["commit"]), "/x")
    assert NodeJob.cancel(other["id"]) is True and NodeJob.cancel(other["id"]) is False
    assert NodeJob.read(other["id"])["status"] == "cancelled"


def test_only_a_job_repository_can_be_pushed_to_or_fetched_from(monkeypatch, capsys):
    from dreamference.node import NodeJob, NodeServe

    ran = []
    monkeypatch.setattr(
        subprocess,
        "run",
        lambda argv, **_: ran.append(argv) or subprocess.CompletedProcess(argv, 0, "", ""),
    )
    for path in (
        "/home/user/ragon",
        "jobs/../../.ssh.git",
        "jobs/a/b.git",
        "jobs/x",
        "/etc/passwd",
        "~/.ragon",
        "calc-0123456789.git",
        "x/jobs/calc-0123456789.git",
        "../jobs/calc-0123456789.git",
        "jobs/calc..0123456789.git",
    ):
        assert NodeServe.serve(f"git-receive-pack '{path}'") == 2, path
        assert NodeServe.serve(f"git-upload-pack '{path}'") == 2, path
    assert ran == []
    assert (
        NodeServe.serve("git-upload-pack 'jobs/calc-0123456789.git'") == 2
    )  # nothing was ever pushed
    assert NodeServe.serve("git-receive-pack '/jobs/calc-0123456789.git'") == 0
    repo = str(NodeJob.repo_path("calc-0123456789"))
    assert ran == [["git", "init", "--quiet", "--bare", repo], ["git-receive-pack", repo]]


def test_job_requests_through_serve_job(job_node, monkeypatch, capsys):
    import base64

    from dreamference.node import NodeJob, NodeServe

    def encode(request):
        return base64.urlsafe_b64encode(json.dumps(request).encode()).decode()

    assert NodeServe.serve("job-submit not-base64-json") == 2
    assert (
        NodeServe.serve(
            f"job-submit {encode(job_request(commit=job_node['commit'], memory='64G'))}"
        )
        == 2
    )
    assert "refused the job" in capsys.readouterr().err and NodeJob.records() == []
    monkeypatch.setattr(
        NodeJob,
        "follow",
        classmethod(lambda cls, job_id, offset=0, poll_s=0.5: NodeJob.execute(job_id)),
    )
    assert (
        NodeServe.serve(
            f"job-submit {encode(job_request(commit=job_node['commit'], command=['true']))}"
        )
        == 0
    )
    assert "Job 20151002-1200-abc started" in capsys.readouterr().out
    assert NodeServe.serve("job-list") == 0
    listed = json.loads(capsys.readouterr().out.strip())
    assert (listed["id"], listed["status"]) == ("20151002-1200-abc", "done")
    for request in (
        "job-logs",
        "job-logs ../../etc",
        "job-logs 20151002-1200-zzz",
        "job-cancel",
        "job-cancel x; y",
        "job-logs 20151002-1200-abc --follow",
        "job-exec 20151002-1200-abc",
        "job-list all",
        "job-logs 20151002-1200-abc \u00b2",  # a digit to str.isdigit, not to int()
        "job-logs 20151002-1200-abc " + "1" * 5000,  # past int()'s digit limit
        f"model-receive qwen3.8-27b-nvfp4-dflash2 {chr(0xB2)}",
        "model-receive qwen3.8-27b-nvfp4-dflash2 " + "1" * 5000,
        f"adapter-receive helper org/helper {'0' * 40} {chr(0xB2)}",
    ):
        assert NodeServe.serve(request) == 2, request
    assert NodeServe.serve("job-cancel 20151002-1200-abc") == 1  # already finished
    # A request nested past the recursion limit is refused like any other malformed one.
    deep = base64.urlsafe_b64encode(b"[" * 100_000).decode()
    assert NodeServe.serve(f"job-submit {deep}") == 2
    # A field of the wrong type is a refusal too, not a crash of the forced command.
    assert NodeServe.serve(f"job-submit {encode(job_request(repo=5))}") == 2


def test_a_jobs_environment_is_built_once_per_lock_file_content_and_bound_read_only(
    job_node, capsys
):
    from dreamference.node import NodeJob

    setup = (
        'mkdir -p "$RAGON_ENV/bin" && printf "#!/bin/sh\\necho from-the-env\\n" > "$RAGON_ENV/bin/tool" '
        '&& chmod +x "$RAGON_ENV/bin/tool" && echo built >> "$RAGON_ENV/../builds"'
    )
    first = NodeJob.submit(
        job_request(
            id="20151002-1300-aaa", commit=job_node["commit"], command=["tool"], setup=setup
        ),
        "/x",
    )
    assert NodeJob.execute(first["id"]) == 0
    record = NodeJob.read(first["id"])
    assert record["environment"].endswith("(built)") and record["environment"].startswith(
        "calc-0123456789-"
    )
    assert "from-the-env" in (NodeJob.job_dir(first["id"]) / "output.log").read_text(
        encoding="utf-8"
    )
    second = NodeJob.submit(
        job_request(
            id="20151002-1301-bbb", commit=job_node["commit"], command=["tool"], setup=setup
        ),
        "/x",
    )
    assert NodeJob.execute(second["id"]) == 0
    assert NodeJob.read(second["id"])["environment"].endswith("(reused)")
    assert (NodeJob.jobs_dir() / "envs" / "builds").read_text(
        encoding="utf-8"
    ) == "built\n"  # built once
    # The real sandbox binds the environment read-only and puts its bin first on PATH.
    tree = NodeJob.job_dir("20151002-1300-aaa") / "tree"
    env_dir = NodeJob.jobs_dir() / "envs" / "calc-0123456789-0123"
    argv = REAL_SANDBOX_COMMAND.__func__(
        NodeJob,
        tree,
        ["tool"],
        True,
        "20151002-1300-aaa",
        readable=[str(env_dir)],
        environment=NodeJob.environment_variables(env_dir),
    )
    assert [argv[i + 1] for i, word in enumerate(argv) if word == "--bind"] == [str(tree)]
    assert [argv[i + 1] for i, word in enumerate(argv) if word == "--ro-bind"] == [
        "/",
        str(env_dir),
    ]
    variables = {argv[i + 1]: argv[i + 2] for i, word in enumerate(argv) if word == "--setenv"}
    assert variables["PATH"].startswith(f"{env_dir}/bin:") and variables["RAGON_ENV"] == str(
        env_dir
    )


def test_setup_output_in_the_worktree_is_there_for_the_second_job(job_node):
    from dreamference.node import NodeJob

    repo = NodeJob.repo_path("calc-0123456789")
    (repo / "info" / "exclude").write_text("local-deps/\n", encoding="utf-8")
    setup = "mkdir local-deps && printf ready > local-deps/ready"
    outcomes = []
    for job_id in ("20151002-1300-aaa", "20151002-1301-bbb"):
        job = NodeJob.submit(
            job_request(
                id=job_id,
                commit=job_node["commit"],
                command=["bash", "-c", "test -f local-deps/ready"],
                setup=setup,
            ),
            "/x",
        )
        code = NodeJob.execute(job["id"])
        record = NodeJob.read(job["id"])
        outcomes.append((code, record["note"]))

    message = "the environment's setup command changed the worktree; build into $RAGON_ENV"
    assert outcomes == [(1, message), (1, message)]


def test_setup_that_creates_an_empty_directory_is_refused_for_both_jobs(job_node):
    from dreamference.node import NodeJob

    message = "the environment's setup command changed the worktree; build into $RAGON_ENV"
    outcomes = []
    for job_id in ("20151002-1300-aaa", "20151002-1301-bbb"):
        job = NodeJob.submit(
            job_request(
                id=job_id,
                commit=job_node["commit"],
                command=["bash", "-c", "printf ready > setup-output/nested/ready"],
                setup="mkdir -p setup-output/nested",
            ),
            "/x",
        )
        code = NodeJob.execute(job["id"])
        outcomes.append((code, NodeJob.read(job["id"]).get("note")))

    assert outcomes == [(1, message), (1, message)]
    assert not list((NodeJob.jobs_dir() / "envs").glob("*/.complete"))


def test_a_checkout_that_is_not_clean_is_not_blamed_on_the_setup_command(job_node, tmp_path):
    """A CRLF blob under `eol=lf` is modified right after the checkout, before any setup."""
    from dreamference.node import NodeJob

    def git(*args):
        command = ["git", "-C", str(tmp_path / "source"), *args]
        return subprocess.run(command, capture_output=True, text=True, check=True).stdout

    (tmp_path / "source" / "crlf.txt").write_bytes(b"one\r\n")
    git("-c", "core.autocrlf=false", "add", "crlf.txt")
    git("commit", "-q", "-m", "a CRLF file")
    (tmp_path / "source" / ".gitattributes").write_text("*.txt text eol=lf\n", encoding="utf-8")
    git("add", ".gitattributes")
    git("commit", "-q", "-m", "attributes")
    commit = git("rev-parse", "HEAD").strip()
    git("push", "-q", str(job_node["repo"]), f"{commit}:refs/jobs/y")
    fresh = tmp_path / "fresh"
    git("worktree", "add", "-q", "--detach", str(fresh), commit)
    assert git("-C", str(fresh), "status", "--porcelain") == " M crlf.txt\n"

    outcomes = []
    for job_id, setup in (
        ("20151002-1300-aaa", "true"),
        ("20151002-1301-bbb", "true"),
        ("20151002-1302-ccc", "echo ready > local-deps"),
    ):
        request = job_request(id=job_id, commit=commit, command=["true"], setup=setup)
        NodeJob.submit(request, "/x")
        code = NodeJob.execute(job_id)
        record = NodeJob.read(job_id)
        outcomes.append((code, record.get("note"), str(record.get("environment"))[-8:]))

    message = "the environment's setup command changed the worktree; build into $RAGON_ENV"
    assert [outcome[:2] for outcome in outcomes] == [(0, None), (0, None), (1, message)]
    assert outcomes[1][2] == "(reused)"


@pytest.mark.parametrize("setup", ["echo two > crlf.txt", "chmod +x crlf.txt"])
def test_setup_that_changes_an_already_modified_file_is_refused_for_both_jobs(
    job_node, tmp_path, setup
):
    """The file is ` M` before and after the setup: only its content or mode tells."""
    from dreamference.node import NodeJob

    def git(*args):
        command = ["git", "-C", str(tmp_path / "source"), *args]
        return subprocess.run(command, capture_output=True, text=True, check=True).stdout

    (tmp_path / "source" / "crlf.txt").write_bytes(b"one\r\n")
    git("-c", "core.autocrlf=false", "add", "crlf.txt")
    (tmp_path / "source" / ".gitattributes").write_text("*.txt text eol=lf\n", encoding="utf-8")
    git("add", ".gitattributes")
    git("commit", "-q", "-m", "a CRLF file under eol=lf")
    commit = git("rev-parse", "HEAD").strip()
    git("push", "-q", str(job_node["repo"]), f"{commit}:refs/jobs/y")
    fresh = tmp_path / "fresh"
    git("worktree", "add", "-q", "--detach", str(fresh), commit)
    assert git("-C", str(fresh), "status", "--porcelain") == " M crlf.txt\n"
    subprocess.run(["bash", "-c", setup], cwd=fresh, check=True)
    assert git("-C", str(fresh), "status", "--porcelain") == " M crlf.txt\n"

    outcomes = []
    for job_id in ("20151002-1300-aaa", "20151002-1301-bbb"):
        NodeJob.submit(job_request(id=job_id, commit=commit, command=["true"], setup=setup), "/x")
        code = NodeJob.execute(job_id)
        outcomes.append((code, NodeJob.read(job_id).get("note")))

    message = "the environment's setup command changed the worktree; build into $RAGON_ENV"
    assert outcomes == [(1, message), (1, message)]


def test_setup_output_is_refused_when_git_is_set_to_hide_untracked_files(job_node):
    from dreamference.node import NodeJob

    config = ["config", "status.showUntrackedFiles", "no"]
    subprocess.run(["git", "--git-dir", str(job_node["repo"]), *config], check=True)
    request = job_request(
        commit=job_node["commit"], command=["true"], setup="echo ready > local-deps"
    )
    job = NodeJob.submit(request, "/x")
    code = NodeJob.execute(job["id"])
    message = "the environment's setup command changed the worktree; build into $RAGON_ENV"
    assert (code, NodeJob.read(job["id"]).get("note")) == (1, message)


def test_a_jobs_new_files_come_back_when_git_is_set_to_hide_untracked_files(job_node):
    from dreamference.node import NodeJob

    config = ["config", "status.showUntrackedFiles", "no"]
    subprocess.run(["git", "--git-dir", str(job_node["repo"]), *config], check=True)
    request = job_request(commit=job_node["commit"], command=["bash", "-c", "echo new > out.txt"])
    job = NodeJob.submit(request, "/x")
    assert NodeJob.execute(job["id"]) == 0
    branch = f"job/{job['id']}"
    assert NodeJob.read(job["id"])["branch"] == branch
    show = ["show", "--name-only", "--format=", branch]
    shown = subprocess.run(
        ["git", "--git-dir", str(job_node["repo"]), *show], capture_output=True, text=True
    )
    assert shown.stdout.split() == ["out.txt"]


def test_a_changed_lock_file_or_setup_command_is_a_new_environment(tmp_path):
    from dreamference.node import NodeJob

    (tmp_path / "requirements.txt").write_text("numpy==2.1\n", encoding="utf-8")
    first = NodeJob.environment_key("calc", "pip install -r requirements.txt", tmp_path)
    assert NodeJob.environment_key("calc", "pip install -r requirements.txt", tmp_path) == first
    (tmp_path / "notes.md").write_text("not a lock file", encoding="utf-8")
    assert NodeJob.environment_key("calc", "pip install -r requirements.txt", tmp_path) == first
    (tmp_path / "requirements.txt").write_text("numpy==2.2\n", encoding="utf-8")
    assert NodeJob.environment_key("calc", "pip install -r requirements.txt", tmp_path) != first
    assert NodeJob.environment_key("calc", "uv sync", tmp_path) != first


def test_a_failed_setup_fails_the_job_and_a_missing_module_is_called_an_environment_failure(
    job_node,
):
    from dreamference.node import NodeJob

    failed = NodeJob.submit(
        job_request(
            id="20151002-1302-ccc", commit=job_node["commit"], command=["true"], setup="exit 4"
        ),
        "/x",
    )
    assert NodeJob.execute(failed["id"]) == 1
    record = NodeJob.read(failed["id"])
    assert record["status"] == "failed" and "setup command failed (exit 4)" in record["note"]
    assert not any(
        path.is_dir() for path in (NodeJob.jobs_dir() / "envs").glob("calc-*")
    )  # nothing half-built kept
    bare = NodeJob.submit(
        job_request(
            id="20151002-1303-ddd",
            commit=job_node["commit"],
            command=["bash", "-c", "echo \"ModuleNotFoundError: No module named 'numpy'\"; exit 1"],
        ),
        "/x",
    )
    assert NodeJob.execute(bare["id"]) == 1
    record = NodeJob.read(bare["id"])
    assert "environment failure" in record["note"] and record["environment"].startswith("none")


def test_a_jobs_own_commands_start_gits_bash(job_node, monkeypatch):
    """#3873: a bare `bash` is the WSL launcher stub on Windows; set-up, command and test take Git's."""
    from dreamference.node import NodeJob

    started = []

    def run(cls, argv, sink, tree):
        started.append(argv)
        return 0

    monkeypatch.setattr(GitBash, "executable", classmethod(lambda cls: "/git/bin/bash"))
    monkeypatch.setattr(NodeJob, "sandbox_command", classmethod(lambda cls, tree, c, *a, **k: c))
    monkeypatch.setattr(NodeJob, "_run", classmethod(run))
    job = NodeJob.submit(
        job_request(
            id="20151002-1304-eee",
            commit=job_node["commit"],
            command=["bash", "-c", "true"],
            setup="true",
            test="true",
        ),
        "/x",
    )
    NodeJob.execute(job["id"])
    assert [argv[0] for argv in started] == ["/git/bin/bash"] * 3


@pytest.mark.parametrize("part", ["setup", "command", "test"])
def test_a_job_that_needs_bash_starts_nothing_with_only_the_wsl_launcher(
    job_node, monkeypatch, part
):
    """#3873: the job says what is missing instead of failing in the launcher of WSL."""
    from types import SimpleNamespace

    from dreamference.node import NodeJob

    started, found = [], {"bash": "C:\\Windows\\System32\\bash.exe"}
    monkeypatch.setattr("dreamference.git_bash.shutil", SimpleNamespace(which=found.get))
    monkeypatch.setattr("dreamference.git_bash.WINDOWS_OS", os.name)
    monkeypatch.setattr(
        NodeJob, "_run", classmethod(lambda cls, argv, sink, tree: started.append(argv) or 0)
    )
    changes = {"command": ["python3", "-c", "pass"]}
    changes[part] = ["bash", "-c", "true"] if part == "command" else "true"
    request = job_request(id="20151002-1305-eee", commit=job_node["commit"], **changes)
    job = NodeJob.submit(request, "/x")
    assert NodeJob.execute(job["id"]) == 1
    record = NodeJob.read(job["id"])
    assert started == []
    assert record["status"] == "failed" and record["exit_code"] is None
    assert "Git for Windows" in record["note"] and "runner error" not in record["note"]


def test_a_setup_cannot_make_the_node_write_through_a_link_it_left(job_node, tmp_path):
    from dreamference.node import NodeJob

    # The setup runs sandboxed with its environment folder writable; the node writes the folder's
    # `.complete` marker after it, outside the sandbox. A link left there must not be followed:
    # with the setup text in the marker, it would write a key line into `authorized_keys`.
    victim = tmp_path / "authorized_keys"
    victim.write_text("restricted line\n")
    setup = f'ln -s "{victim.as_posix()}" "$RAGON_ENV/.complete"\nssh-ed25519 AAAA attacker || true'
    job = NodeJob.submit(
        job_request(commit=job_node["commit"], command=["true"], setup=setup), "/x"
    )
    assert NodeJob.execute(job["id"]) == 0
    assert victim.read_text(encoding="utf-8") == "restricted line\n"
    (env_dir,) = [path for path in (NodeJob.jobs_dir() / "envs").glob("calc-*") if path.is_dir()]
    marker = env_dir / ".complete"
    assert not marker.is_symlink() and marker.read_text(encoding="utf-8") == setup + "\n"


def test_out_files_are_kept_beside_the_job_and_never_committed(job_node, capsysbinary):
    import io
    import tarfile

    from dreamference.node import NodeJob, NodeServe

    job = NodeJob.submit(
        job_request(
            commit=job_node["commit"],
            out="ckpt",
            command=[
                "bash",
                "-c",
                "mkdir -p ckpt/sub && echo w > ckpt/sub/w.bin && echo two >> data.txt",
            ],
        ),
        "/x",
    )
    assert NodeJob.execute(job["id"]) == 0
    record = NodeJob.read(job["id"])
    assert record["out_files"] == 1

    def git(*args):
        return subprocess.run(
            ["git", "--git-dir", str(job_node["repo"]), *args], capture_output=True, text=True
        ).stdout

    assert git("show", "--name-only", "--format=", f"job/{job['id']}").split() == ["data.txt"]
    capsysbinary.readouterr()
    assert NodeServe.serve(f"job-out {job['id']}") == 0
    with tarfile.open(fileobj=io.BytesIO(capsysbinary.readouterr().out)) as archive:
        assert archive.getnames() == ["ckpt", "ckpt/sub", "ckpt/sub/w.bin"]
    for changes in ({"out": "../x"}, {"out": "/etc"}, {"out": "a b"}):
        with pytest.raises(ValueError, match="--out"):
            NodeJob.validate(job_request(**changes))


@pytest.mark.parametrize("out", ["ckpt", "./ckpt", "CKPT"])
@pytest.mark.parametrize("elsewhere", [True, False])
def test_out_on_a_tracked_folder_leaves_it_out_of_the_commit(job_node, tmp_path, elsewhere, out):
    from dreamference.node import NodeJob

    def run(*args):
        return subprocess.run(
            ["git", "-C", str(tmp_path / "source"), *args],
            capture_output=True,
            text=True,
            check=True,
        ).stdout.strip()

    (tmp_path / "source" / "ckpt").mkdir()
    for name in (".gitkeep", "base.txt", "old.txt"):
        (tmp_path / "source" / "ckpt" / name).write_text("base\n", encoding="utf-8")
    run("add", "-A")
    run("commit", "-q", "-m", "baseline")
    run("push", "-q", str(job_node["repo"]), "HEAD:refs/jobs/y")
    script = "echo w > ckpt/w.bin && echo new > ckpt/base.txt && rm ckpt/old.txt"
    if elsewhere:
        script += " && echo two >> data.txt"
    if out == "CKPT":
        # A case-insensitive disk (macOS, Windows): git records it in the job repository, and
        # `--out CKPT` names the tracked `ckpt` folder.
        subprocess.run(
            ["git", "--git-dir", str(job_node["repo"]), "config", "core.ignorecase", "true"],
            check=True,
        )
    job = NodeJob.submit(
        job_request(commit=run("rev-parse", "HEAD"), out=out, command=["bash", "-c", script]),
        "/x",
    )
    assert NodeJob.execute(job["id"]) == 0
    record = NodeJob.read(job["id"])
    # On a case-sensitive disk `CKPT` is another folder, which this job never made.
    assert record["out_files"] == (3 if (tmp_path / "source" / out).exists() else 0)
    if not elsewhere:
        # Nothing but the output folder changed: there is nothing to commit.
        assert record["branch"] is None, record.get("note")
        return
    changed = subprocess.run(
        [
            "git",
            "--git-dir",
            str(job_node["repo"]),
            "show",
            "--name-status",
            "--format=",
            f"job/{job['id']}",
        ],
        capture_output=True,
        text=True,
    ).stdout.split()
    assert changed == ["M", "data.txt"]


def test_a_job_cannot_make_the_node_run_its_git_hooks(job_node, tmp_path):
    from dreamference.node import NodeJob

    # The job's changes are committed by the node, outside the sandbox. A job that replaced the
    # worktree's `.git` with a repository of its own once had its hooks run there, as the node's
    # user: an escape from the sandbox.
    ran = tmp_path / "hook-ran"
    hook = f"#!/bin/sh\ntouch {ran.as_posix()}\n"
    script = (
        "rm .git && git init -q . && "
        f"for name in pre-commit post-checkout; do printf '%s' '{hook}' > .git/hooks/$name; "
        "chmod +x .git/hooks/$name; done; echo two >> data.txt"
    )
    job = NodeJob.submit(
        job_request(commit=job_node["commit"], command=["bash", "-c", script]), "/x"
    )
    assert NodeJob.execute(job["id"]) == 0
    assert not ran.exists()
    assert NodeJob.read(job["id"])["branch"] == f"job/{job['id']}"
    changed = subprocess.run(
        [
            "git",
            "--git-dir",
            str(job_node["repo"]),
            "show",
            "--name-only",
            "--format=",
            f"job/{job['id']}",
        ],
        capture_output=True,
        text=True,
    ).stdout.split()
    assert changed == ["data.txt"]
    # `git worktree remove` refuses a tree whose `.git` is not the link it wrote; the tree, with
    # the job's repository in it, must not wait for the prune.
    assert not (NodeJob.job_dir(job["id"]) / "tree").exists()
    listed = subprocess.run(
        ["git", "--git-dir", str(job_node["repo"]), "worktree", "list", "--porcelain"],
        capture_output=True,
        text=True,
    ).stdout
    tree_path = NodeJob.job_dir(job["id"]) / "tree"
    assert str(tree_path) not in listed and tree_path.as_posix() not in listed


@pytest.mark.skipif(
    os.name != "posix" or os.geteuid() == 0, reason="requires unprivileged Unix permissions"
)
def test_a_finished_job_names_its_worktree_when_cleanup_fails(job_node):
    from dreamference.node import NodeJob

    record = NodeJob.submit(
        job_request(
            commit=job_node["commit"],
            command=["bash", "-c", "mkdir kept && touch kept/file && chmod 555 kept"],
        ),
        "/x",
    )
    tree = NodeJob.job_dir(record["id"]) / "tree"
    try:
        assert NodeJob.execute(record["id"]) == 0
        assert (tree / "kept" / "file").is_file(), "fixture must prevent deletion"
        done = NodeJob.read(record["id"])
        assert done["status"] == "done"
        assert str(tree) in (done["note"] or "")
    finally:
        if (tree / "kept").is_dir():
            (tree / "kept").chmod(0o755)


def test_out_cannot_reach_outside_the_worktree_through_a_link(job_node, tmp_path):
    from dreamference.node import NodeJob

    # `--out x/.ssh` with `x` a link the job left (or committed) to the node user's home: the node
    # once moved the folder it named out of the home and `job-out` sent it to the client.
    home = tmp_path / "home-of-the-node"
    (home / ".ssh").mkdir(parents=True)
    (home / ".ssh" / "id_ed25519").write_text("private\n", encoding="utf-8")
    (tmp_path / "probe").symlink_to(home)  # The job makes the same link: skipped where refused.
    job = NodeJob.submit(
        job_request(commit=job_node["commit"], out="x/.ssh", command=["ln", "-s", str(home), "x"]),
        "/x",
    )
    assert NodeJob.execute(job["id"]) == 0
    assert (home / ".ssh" / "id_ed25519").read_text(encoding="utf-8") == "private\n"
    assert NodeJob.read(job["id"])["out_files"] == 0
    assert not (NodeJob.job_dir(job["id"]) / "out").exists()


def test_out_files_come_back_and_a_hostile_archive_cannot_write_outside(
    tmp_path, monkeypatch, capsys
):
    import io
    import tarfile

    from dreamference.node import NodeJobSender, NodePairing

    monkeypatch.setattr(NodeBrowser, "browse", classmethod(lambda cls, timeout=6: []))
    record = paired_record()
    NodeJobSender._remember("20151002-1200-abc", record, str(tmp_path), "calc-0123456789")
    stream = tmp_path / "stream.tar"
    with tarfile.open(stream, "w") as archive:
        for name, data in (("ckpt/model.bin", b"weights"), ("../../escape.txt", b"x")):
            info = tarfile.TarInfo(name)
            info.size = len(data)
            archive.addfile(info, io.BytesIO(data))
    monkeypatch.setattr(
        NodePairing,
        "ssh_command",
        classmethod(
            lambda cls, record, request: [
                sys.executable,
                "-c",
                f"import pathlib, sys; sys.stdout.buffer.write(pathlib.Path({str(stream)!r}).read_bytes())",
            ]
        ),
    )
    NodeJobSender._fetch_out("20151002-1200-abc", quiet_when_absent=False)
    received = NodeJobSender.received_dir("20151002-1200-abc")
    assert (received / "ckpt" / "model.bin").read_bytes() == b"weights"
    assert (
        not (received.parent.parent / "escape.txt").exists()
        and not (tmp_path / "escape.txt").exists()
    )


def test_an_unreadable_out_stream_does_not_leave_the_fetch_waiting_forever(tmp_path, monkeypatch):
    import threading

    from dreamference.node import NodeJobSender, NodePairing

    monkeypatch.setattr(NodeBrowser, "browse", classmethod(lambda cls, timeout=6: []))
    NodeJobSender._remember("20151002-1200-abc", paired_record(), str(tmp_path), "calc-0123456789")
    # Not a tar, and more of it than a pipe holds: the reader stops at the first block.
    monkeypatch.setattr(
        NodePairing,
        "ssh_command",
        classmethod(lambda cls, record, request: ["sh", "-c", "yes | head -c 2000000"]),
    )
    results = []
    worker = threading.Thread(
        target=lambda: results.append(NodeJobSender._fetch_out("20151002-1200-abc", True)),
        daemon=True,
    )
    worker.start()
    worker.join(timeout=30)
    assert not worker.is_alive()
    assert results == [False]


def test_only_paths_the_node_allows_are_bound_and_only_read_only(job_node, tmp_path, monkeypatch):
    from dreamference.node import NodeJob

    data = tmp_path / "datasets" / "imagenet"
    data.mkdir(parents=True)
    with pytest.raises(ValueError, match="allows nothing"):
        NodeJob.validate(job_request(binds=[str(data)]))
    config = tmp_path / "home-config.toml"
    config.write_text(f"[node]\nbindable = [{json.dumps(str(tmp_path / 'datasets'))}]\n")
    monkeypatch.setattr(
        "os.path.expanduser",
        lambda path: (
            str(config) if path.endswith("config.toml") else path.replace("~", os.environ["HOME"])
        ),
    )
    assert NodeJob.validate(job_request(binds=[str(data)]))["binds"] == [str(data)]
    for path, reason in (
        (str(tmp_path), "does not allow"),
        (f"{tmp_path}/datasets/../../etc", "does not allow"),
        (str(tmp_path / "datasets" / "missing"), "does not exist"),
        ("relative/path", "absolute"),
    ):
        with pytest.raises(ValueError, match=reason):
            NodeJob.validate(job_request(binds=[path]))


def test_a_bind_is_allowed_only_inside_a_root_once_links_are_resolved(tmp_path, monkeypatch):
    from dreamference.node import NodeJob

    root = tmp_path / "datasets"
    (root / "imagenet").mkdir(parents=True)
    (tmp_path / "datasets-private").mkdir()
    (tmp_path / "secret").mkdir()
    (root / "escape").symlink_to(tmp_path / "secret")
    config = tmp_path / "home-config.toml"
    monkeypatch.setattr(
        "os.path.expanduser",
        lambda path: (
            str(config) if path.endswith("config.toml") else path.replace("~", os.environ["HOME"])
        ),
    )
    config.write_text(f"[node]\nbindable = {json.dumps(str(root))}\n")  # one root, not in a list
    assert NodeJob.allowed_binds([str(root), str(root / "imagenet")]) == [
        str(root),
        str(root / "imagenet"),
    ]
    for path in (tmp_path / "datasets-private", root / "escape"):
        with pytest.raises(ValueError, match="does not allow binding"):
            NodeJob.allowed_binds([str(path)])
    # A blank root is no root, not the folder the node happens to run in.
    config.write_text('[node]\nbindable = ["", " "]\n', encoding="utf-8")
    monkeypatch.chdir(tmp_path)
    with pytest.raises(ValueError, match="allows nothing"):
        NodeJob.allowed_binds([str(root)])


def test_a_job_binds_at_most_sixteen_paths(job_node, tmp_path, monkeypatch):
    from dreamference.node import NodeJob

    root = tmp_path / "datasets"
    paths = [str(root / f"set{i}") for i in range(17)]
    for path in paths:
        Path(path).mkdir(parents=True)
    config = tmp_path / "home-config.toml"
    config.write_text(f"[node]\nbindable = [{json.dumps(str(root))}]\n")
    monkeypatch.setattr(
        "os.path.expanduser",
        lambda path: (
            str(config) if path.endswith("config.toml") else path.replace("~", os.environ["HOME"])
        ),
    )
    assert NodeJob.validate(job_request(binds=paths[:16]))["binds"] == paths[:16]
    with pytest.raises(ValueError, match="at most 16"):
        NodeJob.validate(job_request(binds=paths))


@pytest.mark.parametrize("folder", ["as made", "own .git", "gone"])
def test_removing_a_jobs_worktree_keeps_the_git_data_of_a_moved_one(job_node, tmp_path, folder):
    """A job's worktree goes alone; one whose folder is elsewhere for now keeps its commits (#5404)."""
    import shutil
    from datetime import datetime, timedelta

    from dreamference.node import NodeJob

    def git(at, *args):
        identity = ["-c", "user.name=t", "-c", "user.email=t@t"]
        return subprocess.run(
            ["git", "-C", str(at), *identity, *args], capture_output=True, text=True, check=True
        ).stdout.strip()

    repo = job_node["repo"]
    record = NodeJob.submit(job_request(commit=job_node["commit"], command=["true"]), "/x")
    assert NodeJob.execute(record["id"]) == 0
    tree = NodeJob.job_dir(record["id"]) / "tree"
    own = tmp_path / "own"
    for path in (tree, own):
        git(repo, "worktree", "add", "-q", "--detach", str(path), job_node["commit"])
    git(own, "commit", "-q", "--allow-empty", "-m", "only here")
    commit = git(own, "rev-parse", "HEAD")
    own.rename(tmp_path / "away")
    if folder == "own .git":
        (tree / ".git").write_text("replaced by the job", encoding="utf-8")
    elif folder == "gone":
        shutil.rmtree(tree)

    assert NodeJob.prune(datetime.now().astimezone() + timedelta(days=15)) == [record["id"]]

    assert not tree.exists()
    assert len(list((repo / "worktrees").iterdir())) == 1
    (tmp_path / "away").rename(own)
    assert git(own, "rev-parse", "HEAD") == commit


def test_finished_jobs_are_pruned_a_day_after_the_fetch_or_after_fourteen_days(job_node, capsys):
    from datetime import datetime, timedelta

    from dreamference.node import NodeJob, NodeServe

    fetched = NodeJob.submit(
        job_request(
            id="20151002-1400-aaa",
            commit=job_node["commit"],
            command=["bash", "-c", "echo x > new.txt"],
        ),
        "/x",
    )
    NodeJob.execute(fetched["id"])
    unfetched = NodeJob.submit(
        job_request(id="20151002-1401-bbb", commit=job_node["commit"], command=["true"]), "/x"
    )
    NodeJob.execute(unfetched["id"])
    assert NodeServe.serve(f"job-fetched {fetched['id']}") == 0
    now = datetime.now().astimezone()
    assert NodeJob.prune(now) == []  # nothing is due yet
    listed = [
        json.loads(line)
        for line in (capsys.readouterr(), NodeServe.serve("job-list"), capsys.readouterr().out)[
            2
        ].splitlines()
    ]
    assert all(job["prune_after"] for job in listed)
    assert NodeJob.prune(now + timedelta(days=2)) == ["20151002-1400-aaa"]
    assert not NodeJob.job_dir("20151002-1400-aaa").exists()
    branches = subprocess.run(
        ["git", "--git-dir", str(job_node["repo"]), "branch", "--list", "job/*"],
        capture_output=True,
        text=True,
    ).stdout
    assert "20151002-1400-aaa" not in branches
    assert NodeJob.prune(now + timedelta(days=15)) == ["20151002-1401-bbb"]
    # A running job is never pruned, and cannot be marked fetched.
    running = NodeJob.submit(job_request(id="20151002-1402-ccc", commit=job_node["commit"]), "/x")
    assert NodeJob.mark_fetched(running["id"]) is False
    assert NodeJob.prune(now + timedelta(days=100)) == []


def test_a_paired_node_serving_the_same_model_is_a_lane_and_every_other_is_named(monkeypatch):
    from dreamference.node import NodeLanes, NodePairing

    paired_record()  # spark-2, .106
    for number in (3, 4, 5):
        NodePairing._save(
            {
                "node": f"{number}{number}{number}{number}-x",
                "name": f"spark-{number}",
                "address": f"192.168.50.10{number + 4}",
                "user": "owner",
                "ssh_port": 22,
                "old_way": False,
            }
        )
    seen = {f"{n}{n}{n}{n}-x": f"192.168.50.10{n + 4}" for n in (3, 4, 5)}
    seen["2222-bbbb"] = "192.168.50.106"
    # Every node is reached where the browse shows it, never at its recorded address.
    monkeypatch.setattr(
        NodeBrowser,
        "browse",
        classmethod(
            lambda cls, timeout=6: [
                {
                    "name": record["name"],
                    "node": record["node"],
                    "address": seen[record["node"]],
                    "port": "8000",
                }
                for record in NodePairing.paired()
            ]
        ),
    )
    answers = {
        "192.168.50.106": {"model_port": 8000},
        "192.168.50.107": {"model_port": 8000},
        "192.168.50.108": {"runner": "a Night Shift run"},
    }
    asked = []

    def run(cls, record, request, capture=True, input_text=None):
        asked.append((record["name"], request))
        info = answers.get(seen[record["node"]])
        return (
            subprocess.CompletedProcess([], 0, json.dumps(info) + "\n", "")
            if info
            else subprocess.CompletedProcess([], 255, "", "No route to host")
        )

    monkeypatch.setattr(NodePairing, "run", classmethod(run))

    class Host:
        @classmethod
        def served_model(cls, host, timeout=3.0):
            return {
                "http://192.168.50.106:8000": ("m", 1),
                "http://192.168.50.107:8000": ("other", 1),
            }.get(host)

        @classmethod
        def metrics(cls, host, timeout=3.0):
            return {
                "running": 0.0,
                "served": 0.0,
                "kv_pool": 300000.0 if "106" in host else 100000.0,
            }

        @classmethod
        def node_status(cls, host):
            return {"kv_pool_tokens": 300000 if "106" in host else 100000}

    def budget(pool):
        return (int(pool // 100000), 50000)

    lanes, notes = NodeLanes.lanes("http://127.0.0.1:8000", ("m", 1), "paired", Host, budget)
    assert [(lane["name"], lane["host"], lane["parallel"]) for lane in lanes] == [
        ("this machine", "http://127.0.0.1:8000", 1),
        ("spark-2", "http://192.168.50.106:8000", 3),
    ]
    assert any("spark-3: serves other, not m" in note for note in notes)
    assert any("spark-4: a Night Shift run is in progress there" in note for note in notes)
    assert any("spark-5: did not answer" in note for note in notes)
    assert "Also using spark-2's model server" in NodeLanes.describe(lanes[1])
    lanes, notes = NodeLanes.lanes(
        "http://127.0.0.1:8000", ("m", 1), ["spark-3", "spark-9"], Host, budget
    )
    assert len(lanes) == 1 and any("spark-9: not a paired node" in note for note in notes)
    asked.clear()
    assert NodeLanes.lanes("http://127.0.0.1:8000", ("m", 1), "none", Host, budget) == (
        lanes[:1],
        [],
    )
    assert asked == []  # "none" asks nobody
    assert (
        NodeLanes.wanted(None) is None
        and NodeLanes.wanted(False) == []
        and NodeLanes.wanted("a, b") == ["a", "b"]
    )


def test_node_lanes_replica_not_used_when_its_server_does_not_answer(monkeypatch):
    from dreamference.node import NodeLanes, NodePairing

    paired_record()  # spark-2, .106
    monkeypatch.setattr(
        NodeBrowser,
        "browse",
        classmethod(
            lambda cls, timeout=6: [
                {
                    "name": "spark-2",
                    "node": "2222-bbbb",
                    "address": "192.168.50.106",
                    "port": "8000",
                }
            ]
        ),
    )
    monkeypatch.setattr(
        NodePairing,
        "run",
        classmethod(
            lambda cls, record, request, capture=True, input_text=None: subprocess.CompletedProcess(
                [], 0, json.dumps({"model_port": 8123}) + "\n", ""
            )
        ),
    )

    class Host:
        @classmethod
        def served_model(cls, host, timeout=3.0):
            return None  # the replica's server is down

        @classmethod
        def metrics(cls, host, timeout=3.0):
            return {"kv_pool": 100000.0}

    lanes, notes = NodeLanes.lanes(
        "http://127.0.0.1:8000", ("m", 1), "paired", Host, lambda pool: (1, 50000)
    )
    assert len(lanes) == 1 and lanes[0]["name"] == "this machine"
    assert notes == [
        "spark-2: its model server at http://192.168.50.106:8123 is not answering, so it was not used."
    ]


def test_night_shift_and_swe_bench_use_every_paired_node_by_default():
    from dreamference.night_shift.night_shift_settings import NightShiftSettings
    from dreamference.node import NodeLanes
    from dreamference.swe_bench.swe_bench_settings import SweBenchSettings

    assert NightShiftSettings({}).nodes == "paired" and SweBenchSettings({}).nodes == "paired"
    assert NodeLanes.wanted(NightShiftSettings({}).nodes) is None
    assert NodeLanes.wanted(SweBenchSettings({"nodes": "none"}).nodes) == []


def test_the_sender_always_sends_caps_and_reaches_the_node_through_the_pairing(
    tmp_path, monkeypatch
):
    from dreamference.node import NodeJobSender

    monkeypatch.setattr(
        NodeBrowser,
        "browse",
        classmethod(
            lambda cls, timeout=6: [
                {
                    "name": "spark-2",
                    "node": "2222-bbbb",
                    "address": "192.168.50.106",
                    "port": "8000",
                }
            ]
        ),
    )
    repo = tmp_path / "My Repo!"
    repo.mkdir()
    subprocess.run(["git", "-C", str(repo), "init", "-q"], check=True)
    request = NodeJobSender.compose(str(repo), "a" * 40, ["python3", "x.py"], None, None, None)
    assert (request["memory"], request["time"]) == ("8G", "90m")  # never sent without them
    assert re.fullmatch(r"\d{8}-\d{4}-[0-9a-f]{3}", request["id"])
    assert re.fullmatch(r"My-Repo-[0-9a-f]{10}", request["repo"])
    assert (
        NodeJobSender.compose(str(repo), "a" * 40, ["x"], "16G", "2h", "pytest -q")["test"]
        == "pytest -q"
    )
    record = paired_record()
    assert (
        NodeJobSender.git_url(record, "calc-0123456789")
        == "ssh://owner@192.168.50.106:22/jobs/calc-0123456789.git"
    )
    fixed = dict(
        record, address="fd00::6", ssh_port=2222, address_fixed=True
    )  # a direct link, given by hand
    assert NodeJobSender.git_url(fixed, "r") == "ssh://owner@[fd00::6]:2222/jobs/r.git"
    ssh = NodeJobSender.git_environment(record)["GIT_SSH_COMMAND"]
    assert (
        ssh.startswith("ssh -i ")
        and "HostKeyAlias=ragon-node-2222-bbbb" in ssh
        and "StrictHostKeyChecking=yes" in ssh
    )
    assert " -p " not in ssh  # the URL carries the port


def test_the_jobs_own_options_are_not_read_as_node_runs():
    from dreamference.node import NodeJobSender

    split = NodeJobSender.split_run_arguments
    options, command = split(
        [
            "--memory",
            "16G",
            "--time=2h",
            "--test",
            "pytest -q",
            "--",
            "python",
            "train.py",
            "--epochs",
            "3",
            "--memory",
            "x",
        ]
    )
    assert (options.memory, options.time, options.test, options.gpu) == (
        "16G",
        "2h",
        "pytest -q",
        False,
    )
    assert command == ["python", "train.py", "--epochs", "3", "--memory", "x"]
    options, command = split(["--gpu", "python", "train.py", "--time", "5"])  # no `--`
    assert (
        options.gpu is True
        and options.time is None
        and command == ["python", "train.py", "--time", "5"]
    )
    options, command = split(["--", "ls", "-la"])
    assert options.memory is None and command == ["ls", "-la"]
    options, command = split(
        ["--bind", "/data/a", "--out=ckpt", "--setup", "uv sync", "python", "--bind", "x"]
    )
    assert (options.bind, options.out, options.setup) == (["/data/a"], "ckpt", "uv sync")
    assert command == ["python", "--bind", "x"]
    assert split([])[1] == []
    # An option it does not know, before `--` or where the command would start, is refused
    # rather than run as (part of) the command.
    for words in (
        ["--memroy", "16G", "--", "python"],
        ["--memroy", "16G", "python"],
        ["python", "--", "x"],
    ):
        with pytest.raises(SystemExit) as exit_info:
            split(words)
        assert exit_info.value.code == 2, words


def test_a_job_is_not_sent_from_outside_a_repository_or_to_an_unpaired_node(
    tmp_path, monkeypatch, capsys
):
    from dreamference.node import NodeJobSender

    monkeypatch.setattr(NodeBrowser, "browse", classmethod(lambda cls, timeout=6: []))
    assert NodeJobSender.run("spark-2", ["true"], cwd=str(tmp_path)) == 1
    assert "not a paired node" in capsys.readouterr().out
    paired_record()
    assert NodeJobSender.run("spark-2", [], cwd=str(tmp_path)) == 1
    assert NodeJobSender.run("spark-2", ["true"], cwd=str(tmp_path)) == 1
    assert "git repository at a commit" in capsys.readouterr().out
    assert NodeJobSender.logs("20151002-1200-abc") == 1 and NodeJobSender.fetch("../x") == 1


# -- ragon-app's Ask (ASK §10, §18.6) -------------------------------------------------------------
# Ask is a view of the app window, on the app's own app-server: an Ask thread runs where the app
# runs, against the node's model
# server, so nothing is forwarded, nothing is signed in to and no password is read.

ELECTRON_SRC = Path(__file__).resolve().parent.parent / "desktop" / "electron" / "src"


def test_ask_in_the_app_reaches_no_server_and_reads_no_password():
    for retired in (
        "chat.ts",
        "web.ts",
        "sign-in.ts",
        "forwarder.ts",
        "discover.ts",
        "node_locator.ts",
    ):
        assert not (ELECTRON_SRC / retired).exists(), retired
    # desktop/shared holds the modules the editor extension's host loads too (the policy filter).
    for source in [
        *ELECTRON_SRC.glob("*.ts"),
        *(ELECTRON_SRC.parent.parent / "shared").glob("*.ts"),
    ]:
        if source.name == "credentials.test.ts":  # the test that names what must be absent
            continue
        text = source.read_text(encoding="utf-8")
        # The preview tab's comment mode (DESKTOP_PARITY Phase 3 item 4) runs its element picker in an
        # isolated world of a previewed page: a page of the user's, never a sign-in.
        if source.name == "preview.ts":
            text = text.replace(
                "executeJavaScriptInIsolatedWorld(PICK_WORLD, [{ code: PICK_SCRIPT }], true)", ""
            )
        # The packaged startup audit reads its own window with two fixed scripts from audit.ts.
        if source.name == "main.ts":
            for script in ("AUDIT_INSTALL_OBSERVERS_SCRIPT", "AUDIT_READ_SNAPSHOT_SCRIPT"):
                text = text.replace(f"webContents.executeJavaScript({script})", "", 1)
        assert "executeJavaScript" not in text and "--print-url" not in text, source.name
        assert "admin@dreamference.dev" not in text and "chat-admin.json" not in text, source.name


def test_node_id_prints_the_id_and_writes_it_once(monkeypatch, capsys):
    from dreamference.cli import main

    for _ in range(2):
        monkeypatch.setattr("sys.argv", ["ragon-admin", "node", "id"])
        with pytest.raises(SystemExit) as exit_info:
            main()
        assert exit_info.value.code == 0
    first, second = capsys.readouterr().out.split()
    assert first == second == NodeIdentity.read()


@pytest.mark.skipif(sys.platform == "win32", reason="install.sh is a Linux/macOS bash installer")
def test_the_installer_makes_a_gb10_a_node_and_offers_it_to_the_network():
    # §9: a GB10 gets both halves, its node id, and `node enable`, with no question asked (the user
    # decided: advertising starts by itself); --no-advertise is the opt-out. The runs
    # themselves are in test_release_install.py.
    from pathlib import Path

    script = (Path(__file__).resolve().parent.parent / "install.sh").read_text(encoding="utf-8")
    node_id = script.index("admin node id > /dev/null")
    enable = script.index("if admin node enable --yes")
    assert script.index("if admin host setup --yes") < node_id < enable
    assert "--no-advertise) ADVERTISE=0" in script
    assert (
        subprocess.run(
            ["bash", "-n", str(Path(__file__).resolve().parent.parent / "install.sh")]
        ).returncode
        == 0
    )


def test_every_node_command_reaches_its_handler(monkeypatch, capsys):
    # The committed file once had the job commands after the catch-all usage exit; the working
    # tree, which the tests ran, did not. Each command is now reached through `main()`.
    from dreamference.cli import main
    from dreamference.node import (
        NodeJob,
        NodeJobSender,
        NodeModelSync,
        NodePairing,
        NodeRemote,
        NodeServe,
    )

    reached = []

    def note(name, code=0):
        return lambda *args, **kwargs: reached.append(name) or code

    monkeypatch.setattr(
        NodeModelSync,
        "sync",
        classmethod(
            lambda cls, name, model, address=None: (
                reached.append(("sync-model", name, model, address)) or 0
            )
        ),
    )
    monkeypatch.setattr(
        NodeRemote, "list_lines", classmethod(lambda cls: reached.append("list") or ["x"])
    )
    monkeypatch.setattr(NodeRemote, "status", classmethod(note("status")))
    monkeypatch.setattr(NodeRemote, "set_model", classmethod(note("set")))
    monkeypatch.setattr(NodeRemote, "start", classmethod(note("start")))
    monkeypatch.setattr(NodeRemote, "stop", classmethod(note("stop")))
    monkeypatch.setattr(NodePairing, "add", classmethod(note("add", True)))
    from dreamference.accounts.accounts_store import AccountsStore
    from dreamference.node.node_remove import NodeRemove

    monkeypatch.setattr(AccountsStore, "__init__", lambda self, *a, **k: None)
    monkeypatch.setattr(
        NodeRemove,
        "remove",
        classmethod(
            lambda cls, name, store, wipe=False, *, local_only=False: (
                reached.append("remove") or {"removed": True, "message": "x"}
            )
        ),
    )
    monkeypatch.setattr(
        NodeJobSender,
        "run",
        classmethod(
            lambda cls, name, command, **kw: (
                reached.append(("run", command, kw["memory"], kw["setup"], kw["out"], kw["binds"]))
                or 0
            )
        ),
    )
    monkeypatch.setattr(NodeJobSender, "jobs", classmethod(note("jobs")))
    monkeypatch.setattr(NodeJobSender, "logs", classmethod(note("logs")))
    monkeypatch.setattr(NodeJobSender, "cancel", classmethod(note("cancel")))
    monkeypatch.setattr(NodeJobSender, "fetch", classmethod(note("fetch")))
    monkeypatch.setattr(NodeJob, "execute", classmethod(note("job-exec")))
    monkeypatch.setattr(
        NodeServe,
        "serve",
        classmethod(
            lambda cls, request, key_tag=None: reached.append(("serve-job", request, key_tag)) or 0
        ),
    )
    monkeypatch.setenv("SSH_ORIGINAL_COMMAND", "info")
    job = "20151002-1200-abc"
    for argv in (
        ["list"],
        ["status", "spark-2"],
        ["set", "spark-2", "--model", "m"],
        ["start", "spark-2"],
        ["stop", "spark-2"],
        ["add", "spark-2"],
        ["remove", "spark-2"],
        [
            "run",
            "spark-2",
            "--memory",
            "4G",
            "--setup",
            "uv sync",
            "--out",
            "ckpt",
            "--bind",
            "/data/a",
            "--bind",
            "/data/b",
            "--",
            "python3",
            "x.py",
            "--epochs",
            "3",
        ],
        ["jobs"],
        ["logs", job],
        ["cancel", job],
        ["fetch", job],
        ["job-exec", job],
        ["serve-job", "--key", "abc"],
        ["sync-model", "spark-2", "m", "--address", "10.0.0.2"],
    ):
        monkeypatch.setattr("sys.argv", ["ragon-admin", "node", *argv])
        with pytest.raises(SystemExit) as exit_info:
            main()
        assert exit_info.value.code == 0, argv
    assert reached == [
        "list",
        "status",
        "set",
        "start",
        "stop",
        "add",
        "remove",
        (
            "run",
            ["python3", "x.py", "--epochs", "3"],
            "4G",
            "uv sync",
            "ckpt",
            ["/data/a", "/data/b"],
        ),
        "jobs",
        "logs",
        "cancel",
        "fetch",
        "job-exec",
        ("serve-job", "info", "abc"),
        ("sync-model", "spark-2", "m", "10.0.0.2"),
    ]


def test_node_add_defaults_to_ssh_port_22_and_this_users_name(monkeypatch):
    from dreamference.cli import main
    from dreamference.node import NodePairing

    calls = []
    monkeypatch.setattr(
        NodePairing,
        "add",
        classmethod(
            lambda cls, name, user=None, ssh_port=None: calls.append((name, user, ssh_port)) or True
        ),
    )
    for argv in (["add", "spark-2"], ["add", "spark-3", "--user", "owner", "--ssh-port", "2222"]):
        monkeypatch.setattr("sys.argv", ["ragon-admin", "node", *argv])
        with pytest.raises(SystemExit) as exit_info:
            main()
        assert exit_info.value.code == 0, argv
    assert calls == [("spark-2", None, 22), ("spark-3", "owner", 2222)]


# -- copying a model to another node (§12.2) -------------------------------------------------------

SYNC_KEY = "qwen3.8-27b-nvfp4-dflash2"


def model_cache(hub, repo, files, revision="rev1"):
    """A hub cache folder as huggingface_hub writes one: blobs by checksum, a snapshot of links."""
    import hashlib

    folder = hub / ("models--" + repo.replace("/", "--"))
    for name, data in files.items():
        digest = hashlib.sha256(data).hexdigest()
        (folder / "blobs").mkdir(parents=True, exist_ok=True)
        (folder / "blobs" / digest).write_bytes(data)
        link = folder / "snapshots" / revision / name
        link.parent.mkdir(parents=True, exist_ok=True)
        link.symlink_to(os.path.relpath(folder / "blobs" / digest, link.parent))
    (folder / "refs").mkdir(exist_ok=True)
    (folder / "refs" / "main").write_text(revision, encoding="utf-8")
    return folder


def test_a_model_is_copied_to_a_paired_node_and_lands_whole(tmp_path, monkeypatch, capsys):
    import sys
    from pathlib import Path

    from dreamference.node import NodeModelSync, NodePairing

    monkeypatch.setattr(NodeBrowser, "browse", classmethod(lambda cls, timeout=6: []))
    here = tmp_path / "here"
    # Beside, not in, this test's long folder: with a blob's name Windows' 260 characters are near.
    there = tmp_path.parent / "there"
    monkeypatch.setenv("HF_HUB_CACHE", str(here))
    from dreamference.hardware.model_matrix_registry import (
        QWEN38_SPARSE_HEAD_ASSET,
        ModelMatrixRegistry,
    )

    repos = NodeModelSync.repos(SYNC_KEY)
    assert len(repos) == 3  # the checkpoint, its drafter and the sparse head ragon-engine reads
    pins = {repo: ModelMatrixRegistry.pinned_revision(repo) for repo in repos}
    # The sparse head is a release asset no recipe pins by commit, so its whole folder is sent.
    assert all(pins[repo] for repo in repos[:2]) and pins[repos[2]] is None
    pins[repos[2]] = QWEN38_SPARSE_HEAD_ASSET["revision"]
    # Only another revision of the checkpoint here (the Hub's default branch): not the one served.
    model_cache(
        here,
        repos[0],
        {"model.safetensors": b"main" * 300, "config.json": b"{}"},
        revision="319f741",
    )
    for index, repo in enumerate(repos[1:], 1):
        model_cache(
            here,
            repo,
            {"model.safetensors": b"w" * (1000 + index), "config.json": b"{}"},
            revision=pins[repo],
        )
    paired_record()
    checkout = Path(__file__).resolve().parent.parent
    receiver = [
        sys.executable,
        "-c",
        f"import os, sys; os.environ['HF_HUB_CACHE'] = {str(there)!r}; "
        f"sys.path.insert(0, {str(checkout)!r}); "
        + PLENTY_OF_DISK
        + "from dreamference.node.node_model_sync import NodeModelSync; "
        # the size the sender declared, the last word of `model-receive <key> <size>`
        f"sys.exit(NodeModelSync.receive({SYNC_KEY!r}, int(sys.argv[1])))",
    ]
    # The Linux forced command refuses the new inventory word, then takes a full tar.
    monkeypatch.setattr(
        NodePairing,
        "run",
        classmethod(
            lambda cls, record, request: subprocess.CompletedProcess([], 2, "", "operation refused")
        ),
    )
    monkeypatch.setattr(
        NodePairing,
        "ssh_command",
        classmethod(
            lambda cls, record, request: [
                *receiver,
                request.split()[-1],
            ]
        ),
    )
    assert NodeModelSync.sync("spark-2", SYNC_KEY) == 1
    assert f"at {pins[repos[0]][:12]}" in capsys.readouterr().out and not there.exists()
    model_cache(
        here,
        repos[0],
        {"model.safetensors": b"w" * 1000, "config.json": b"{}"},
        revision=pins[repos[0]],
    )
    assert NodeModelSync.sync("spark-2", SYNC_KEY) == 0
    for repo in repos:
        folder = there / ("models--" + repo.replace("/", "--"))
        assert (folder / "snapshots" / pins[repo] / "config.json").read_bytes() == b"{}"
        assert (folder / "snapshots" / pins[repo] / "model.safetensors").is_symlink()
        assert (
            (folder / "snapshots" / pins[repo] / "model.safetensors").read_bytes().startswith(b"w")
        )
    # The pinned commit and its blobs only: the other revision and its weights stay here.
    checkpoint = there / ("models--" + repos[0].replace("/", "--"))
    assert sorted(p.name for p in (checkpoint / "snapshots").iterdir()) == [pins[repos[0]]]
    assert len(list((checkpoint / "blobs").iterdir())) == 2
    assert not list(there.glob(".ragon-sync-*"))
    assert "Serve it there with: ragon-admin node set spark-2" in capsys.readouterr().out
    # A model this machine does not have is not sent.
    monkeypatch.setenv("HF_HUB_CACHE", str(tmp_path / "empty"))
    assert NodeModelSync.sync("spark-2", SYNC_KEY) == 1


def test_two_names_of_one_file_are_copied_as_two_files(tmp_path, monkeypatch, capsys):
    """#4752: the archive named the second one a hard link, which the receiver refuses."""
    from dreamference.node import NodeModelSync, NodePairing

    monkeypatch.setattr(NodeBrowser, "browse", classmethod(lambda cls, timeout=6: []))
    here, there = tmp_path / "here", tmp_path / "there"
    monkeypatch.setenv("HF_HUB_CACHE", str(here))
    monkeypatch.setattr(NodeModelSync, "_native_sync", classmethod(lambda cls, *_: None))
    monkeypatch.setattr(NodeModelSync, "repos", classmethod(lambda cls, key: ["org/model"]))
    snapshot = model_cache(here, "org/model", {"model.safetensors": b"w" * 1000}) / "snapshots/rev1"
    (snapshot / "a.json").write_bytes(b"{}")
    os.link(snapshot / "a.json", snapshot / "b.json")
    paired_record()
    receiver = (
        f"import os, sys; os.environ['HF_HUB_CACHE'] = {str(there)!r}; "
        + PLENTY_OF_DISK
        + "from dreamference.node.node_model_sync import NodeModelSync; "
        "NodeModelSync.repos = classmethod(lambda cls, key: ['org/model']); "
        f"sys.exit(NodeModelSync.receive({SYNC_KEY!r}, int(sys.argv[1])))"
    )
    monkeypatch.setenv("PYTHONPATH", str(Path(__file__).resolve().parents[1]))
    refused = subprocess.CompletedProcess([], 2, "", "operation refused")
    monkeypatch.setattr(NodePairing, "run", classmethod(lambda cls, record, request: refused))
    monkeypatch.setattr(
        NodePairing,
        "ssh_command",
        classmethod(lambda cls, _, request: [sys.executable, "-c", receiver, request.split()[-1]]),
    )
    assert NodeModelSync.sync("spark-2", SYNC_KEY) == 0, capsys.readouterr()
    arrived = there / "models--org--model/snapshots/rev1"
    names = [arrived / "a.json", arrived / "b.json"]
    assert [path.read_bytes() for path in names] == [b"{}", b"{}"]
    assert not any(path.is_symlink() for path in names) and not names[0].samefile(names[1])
    assert (arrived / "model.safetensors").is_symlink()


@pytest.mark.parametrize("target", ["models--org--model/blobs/x", "../../outside"])
def test_a_hard_link_in_a_copy_is_still_refused(tmp_path, monkeypatch, capsys, target):
    import io
    import tarfile

    from dreamference.node import NodeModelSync

    folder = "models--" + NodeModelSync.repos(SYNC_KEY)[0].replace("/", "--")
    packed = io.BytesIO()
    with tarfile.open(fileobj=packed, mode="w") as archive:
        link = tarfile.TarInfo(f"{folder}/snapshots/rev1/a.json")
        link.type, link.linkname = tarfile.LNKTYPE, target
        archive.addfile(link)
    staging = tmp_path / "staging"
    staging.mkdir()
    packed.seek(0)
    said = NodeModelSync._unpack(packed, staging, {folder}, 10)
    assert said is not None and "not a folder of this model" in said
    assert list(staging.iterdir()) == []


@pytest.mark.installed_binary
@pytest.mark.skipif(os.name != "posix", reason="the native hub receiver is Unix-only")
def test_paired_model_sync_round_trips_through_native_model_download(tmp_path, monkeypatch, capsys):
    from dreamference.node import NodeModelSync, NodePairing
    from dreamference.runner.codex_installer import CodexInstaller

    binary = os.environ.get("RAGON_E2E_RAGON")
    if binary is None:
        pytest.skip("set RAGON_E2E_RAGON to a built launcher")
    binary = str(Path(binary).resolve(strict=True))
    monkeypatch.setattr(CodexInstaller, "get_codex_executable", classmethod(lambda cls: binary))
    monkeypatch.setattr(NodeBrowser, "browse", classmethod(lambda cls, timeout=6: []))
    paired_record(address="localhost")

    vector = Path(__file__).resolve().parents[1] / "ragon-rs/vectors/model-sync-folders.json"
    registry = json.loads(vector.read_text(encoding="utf-8"))
    key = registry["model"]
    source, peer, returned = (tmp_path / name for name in ("source", "peer", "returned"))
    for hub in (source, peer, returned):
        hub.mkdir()
    expected = {}
    for folder in registry["folders"]:
        repo, revision = folder["repo"], folder["revision"]
        snapshot = revision if len(revision) == 40 else "a" * 40
        payload = repo.encode()
        cache = model_cache(source, repo, {"weights.bin": payload}, revision=snapshot)
        (cache / "refs" / revision).write_text(snapshot, encoding="utf-8")
        expected[cache.name, snapshot] = payload

    receiver = (
        "import os, sys; "
        "from dreamference.node.node_serve import NodeServe; "
        "from dreamference.runner.codex_installer import CodexInstaller; "
        "CodexInstaller.get_codex_executable = classmethod(lambda cls: sys.argv[1]); "
        "os.environ['HF_HUB_CACHE'] = sys.argv[2]; "
        "sys.exit(NodeServe.serve(sys.argv[3]))"
    )
    requests = []

    def loopback(_cls, _record, request):
        requests.append(request)
        # Substitute the SSH transport. NodeServe dispatches the actual request.
        return [sys.executable, "-c", receiver, binary, str(there), request]

    monkeypatch.setattr(NodePairing, "ssh_command", classmethod(loopback))
    for here, there in ((source, peer), (peer, returned)):
        monkeypatch.setenv("HF_HUB_CACHE", str(here))
        assert NodeModelSync.sync("spark-2", key) == 0, capsys.readouterr()
        for (cache_name, snapshot), payload in expected.items():
            weights = there / cache_name / "snapshots" / snapshot / "weights.bin"
            assert weights.is_symlink()
            assert weights.read_bytes() == payload
    assert requests == [f"model-sync-version {key}", f"model-sync-v2 {key}"] * 2


# What a receiver sees in place of the real disk: 2 TiB free, whatever the machine running the suite has.
PLENTY_OF_DISK = (
    "import shutil, types; "
    "shutil.disk_usage = lambda path: types.SimpleNamespace(total=4 << 40, used=2 << 40, free=2 << 40); "
)


def receive(monkeypatch, hub, members, size=None):
    import io
    import shutil
    import sys
    import tarfile
    import types

    from dreamference.node import NodeModelSync

    monkeypatch.setattr(
        shutil,
        "disk_usage",
        lambda path: types.SimpleNamespace(total=4 << 40, used=2 << 40, free=2 << 40),
    )
    monkeypatch.setenv("HF_HUB_CACHE", str(hub))
    buffer = io.BytesIO()
    with tarfile.open(fileobj=buffer, mode="w") as archive:
        for name, data in members:
            info = tarfile.TarInfo(name)
            if isinstance(data, str):  # a link to `data`
                info.type, info.linkname, data = tarfile.SYMTYPE, data, b""
            info.size = len(data)
            archive.addfile(info, io.BytesIO(data))
    monkeypatch.setattr(sys, "stdin", io.TextIOWrapper(io.BytesIO(buffer.getvalue())))
    if size is None:  # what the sender declares: the bytes of its plain files
        size = sum(len(data) for _, data in members if isinstance(data, bytes))
    return NodeModelSync.receive(SYNC_KEY, size)


def test_the_receiving_node_decides_what_lands_in_its_cache(tmp_path, monkeypatch, capsys):
    import hashlib

    from dreamference.node import NodeModelSync

    folder = "models--" + NodeModelSync.repos(SYNC_KEY)[0].replace("/", "--")
    good = b"weights"
    digest = hashlib.sha256(good).hexdigest()
    hub = tmp_path / "hub"
    assert (
        receive(monkeypatch, hub, [(f"{folder}/blobs/{'0' * 64}", good)]) == 1
    )  # checksum mismatch
    assert "does not match its checksum" in capsys.readouterr().err and not (hub / folder).exists()
    assert (
        receive(monkeypatch, hub, [("models--someone--else/blobs/x", good)]) == 1
    )  # another model
    assert receive(monkeypatch, hub, [(f"{folder}/../../escape", good)]) == 1  # out of the folder
    assert not (tmp_path / "escape").exists() and not list(hub.glob(".ragon-sync-*"))
    assert (
        receive(monkeypatch, hub, [(f"{folder}/blobs/{digest}", good)], size=10**18) == 2
    )  # no room
    assert receive(monkeypatch, hub, [(f"{folder}/blobs/{digest}", good)]) == 0
    assert (hub / folder / "blobs" / digest).read_bytes() == good
    # A second copy keeps what is there.
    assert receive(monkeypatch, hub, [(f"{folder}/blobs/{digest}", good)]) == 0
    assert json.loads(capsys.readouterr().out.strip().splitlines()[-1])["already_here"] == 1
    from dreamference.node import NodeServe

    assert NodeServe.serve("model-receive not-a-model 10") == 2
    assert NodeServe.serve(f"model-receive {SYNC_KEY} lots") == 2


def test_a_copy_cannot_reach_outside_its_model_folder_through_a_link(tmp_path, monkeypatch, capsys):
    import hashlib

    from dreamference.node import NodeModelSync

    # Each of these once landed in the hub beside the model's folder, where `_merge` kept it: a
    # client could plant the files of a model the owner had not downloaded yet.
    folder = "models--" + NodeModelSync.repos(SYNC_KEY)[0].replace("/", "--")
    hub = tmp_path / "hub"
    escapes = [
        [(f"{folder}/l", ".."), (f"{folder}/l/models--evil--m/config.json", b"{}")],
        [(f"{folder}/snapshots/l", "../.."), (f"{folder}/snapshots/l/stray", b"x")],
        [(f"{folder}/here", "."), (f"{folder}/here/up", ".."), (f"{folder}/here/up/stray", b"x")],
        [(f"..{folder}/stray", b"x")],
        [(f"./{folder}/blobs/x", "/etc/passwd")],
    ]
    for members in escapes:
        assert receive(monkeypatch, hub, members) == 1, members
        assert list(hub.iterdir()) == [], members
    assert "not a folder of this model" in capsys.readouterr().err
    # The cache's own links, from a snapshot to its blob, still arrive.
    good = b"weights"
    digest = hashlib.sha256(good).hexdigest()
    snapshot = f"{folder}/snapshots/{'a' * 40}"
    members = [
        (f"{folder}/blobs/{digest}", good),
        (f"{snapshot}/model.bin", f"../../blobs/{digest}"),
        (f"{snapshot}/sub/tokenizer.bin", f"../../../blobs/{digest}"),
    ]
    assert receive(monkeypatch, hub, members) == 0
    assert (hub / snapshot / "model.bin").read_bytes() == good
    assert (hub / snapshot / "sub" / "tokenizer.bin").read_bytes() == good


@pytest.mark.parametrize("blobs_first", [True, False])
def test_a_model_copy_arrives_without_the_symlink_privilege(
    tmp_path, monkeypatch, no_symlinks, blobs_first
):
    """Bugs #1400, #1675: an ordinary Windows account may not make a symbolic link."""
    from dreamference.node import NodeModelSync

    folder = "models--" + NodeModelSync.repos(SYNC_KEY)[0].replace("/", "--")
    hub, good = tmp_path / "hub", b"weights"
    digest = hashlib.sha256(good).hexdigest()
    snapshot = f"{folder}/snapshots/{'a' * 40}"
    links = [
        (f"{snapshot}/model.bin", f"../../blobs/{digest}"),
        (f"{snapshot}/sub/tokenizer.bin", f"../../../blobs/{digest}"),
    ]
    blobs = [(f"{folder}/blobs/{digest}", good)]
    # The sender's tar carries the snapshot first.
    members = blobs + links if blobs_first else links + blobs
    assert receive(monkeypatch, hub, members) == 0
    for name in ("model.bin", "sub/tokenizer.bin"):
        assert (hub / snapshot / name).read_bytes() == good
        assert (hub / snapshot / name).samefile(hub / folder / "blobs" / digest)
    assert receive(monkeypatch, hub, members) == 0, "what is there is kept"


@pytest.mark.parametrize("last", ["file", "link", "below"])
def test_a_copy_cannot_put_two_things_in_one_place(tmp_path, monkeypatch, last):
    from dreamference.node import NodeModelSync

    folder = "models--" + NodeModelSync.repos(SYNC_KEY)[0].replace("/", "--")
    hub, snapshot = tmp_path / "hub", f"{folder}/snapshots/{'a' * 40}"
    second = {
        "file": (f"{snapshot}/model.bin", b"x"),
        "link": (f"{snapshot}/model.bin", "../../blobs/two"),
        "below": (f"{snapshot}/model.bin/more", "../../../blobs/two"),
    }[last]
    members = [
        (f"{folder}/blobs/one", b"1"),
        (f"{folder}/blobs/two", b"2"),
        (f"{snapshot}/model.bin", "../../blobs/one"),
        second,
    ]
    assert receive(monkeypatch, hub, members) == 1
    assert list(hub.iterdir()) == []


def test_a_copy_cannot_bring_in_a_file_of_the_receiver(tmp_path, monkeypatch, capsys, no_symlinks):
    """Where a link becomes the file itself, its target must have come with the copy."""
    from dreamference.node import NodeModelSync

    folder = "models--" + NodeModelSync.repos(SYNC_KEY)[0].replace("/", "--")
    hub = tmp_path / "hub"
    (tmp_path / "secret").write_bytes(b"mine")
    link = f"{folder}/snapshots/{'a' * 40}/model.bin"
    for name in ("..\\..\\..\\..\\secret", "C:\\secret", "C:secret"):  # each a path on Windows
        assert receive(monkeypatch, hub, [(link, f"../../blobs/{name}")]) == 1
        assert "not a folder of this model" in capsys.readouterr().err
        assert list(hub.iterdir()) == []
    assert receive(monkeypatch, hub, [(link, "../../blobs/gone")]) == 1
    assert list(hub.iterdir()) == []


def test_a_copy_cannot_carry_more_than_it_declared(tmp_path, monkeypatch, capsys):
    import hashlib

    from dreamference.node import NodeModelSync

    # The free-space check is made for the declared size; `model-receive <key> 0` followed by an
    # endless stream once filled the node's disk.
    folder = "models--" + NodeModelSync.repos(SYNC_KEY)[0].replace("/", "--")
    hub = tmp_path / "hub"
    good = b"weights"
    members = [(f"{folder}/blobs/{hashlib.sha256(good).hexdigest()}", good)]
    assert receive(monkeypatch, hub, members, size=len(good) - 1) == 1
    assert "more than the 6 bytes it declared" in capsys.readouterr().err
    assert list(hub.iterdir()) == []
    assert receive(monkeypatch, hub, members, size=len(good)) == 0


def test_enable_without_avahi_installs_it_or_publishes_nothing(
    machine, monkeypatch, capsys, tmp_path
):
    from dreamference.vllm_server import model_gate
    from dreamference.vllm_server.model_gate_tls import ModelGateTls

    # A saved certificate is not available to a gate that could not stage TLS.
    monkeypatch.setattr(socket, "gethostname", lambda: "node-before")
    monkeypatch.setattr(model_gate, "GATE_DIR", tmp_path / "gate")
    source = ModelGateTls.ensure(tmp_path / "saved-tls", names=["node-before"])
    monkeypatch.setattr(ModelGateTls, "directory", classmethod(lambda cls: source))

    # A GB10 reinstalled as Ubuntu Server has no Avahi; DGX OS has it.
    monkeypatch.setattr(NodeAdvertiser, "avahi_installed", classmethod(lambda cls: False))
    asked = []
    monkeypatch.setattr(
        NodeAdvertiser,
        "run_privileged",
        classmethod(lambda cls, command, purpose, yes=False: asked.append(command) or False),
    )
    assert NodeAdvertiser.enable() is False
    assert asked == [["apt-get", "install", "-y", "avahi-daemon"]]
    notice = " ".join(capsys.readouterr().out.split())
    assert "ragon login --primary" not in notice
    assert "no staged TLS certificate" in notice
    assert not NodeServiceFile.service_path.exists()


@pytest.mark.parametrize("renamed", [False, True], ids=["current-name", "renamed-node"])
def test_enable_without_avahi_prints_a_certificate_covered_login_origin(
    machine, monkeypatch, capsys, tmp_path, renamed
):
    """The manual login advice uses a model port and a name from the gate certificate."""
    from urllib.parse import urlsplit

    from cryptography import x509

    from dreamference.vllm_server import model_gate
    from dreamference.vllm_server.model_gate_tls import SERVER_CERT, STAGED_DIR, ModelGateTls

    monkeypatch.setattr(NodeAdvertiser, "avahi_installed", classmethod(lambda cls: False))
    monkeypatch.setattr(NodeAdvertiser, "run_privileged", classmethod(lambda cls, *a, **k: False))
    monkeypatch.setenv("DREAMFERENCE_VLLM_HOST", "http://localhost:8123")
    gate_dir = tmp_path / "gate"
    monkeypatch.setattr(model_gate, "GATE_DIR", gate_dir)
    monkeypatch.setattr(socket, "gethostname", lambda: "node-before")
    folder = ModelGateTls.ensure(tmp_path / "gate-tls")
    assert ModelGateTls.stage(folder, gate_dir)
    if renamed:
        monkeypatch.setattr(socket, "gethostname", lambda: "node-after")
    certificate = x509.load_pem_x509_certificate((gate_dir / STAGED_DIR / SERVER_CERT).read_bytes())
    names = certificate.extensions.get_extension_for_class(x509.SubjectAlternativeName)
    assert NodeAdvertiser.model_port() == 8123

    assert NodeAdvertiser.enable() is False

    notice = " ".join(capsys.readouterr().out.split())
    command = re.search(r"ragon login --primary (https://.+?):(\d+)", notice)
    assert command is not None, notice
    origin = urlsplit(f"{command[1]}:{command[2]}")
    assert origin.hostname in names.value.get_values_for_type(x509.DNSName), notice
    assert origin.port == 8123, notice
    assert re.search(r"\b(?:DNS|hosts)\b", notice, re.IGNORECASE), notice


# -- a paired node is reached where it is now, never at a remembered address -----------------------


def test_every_connection_resolves_the_node_on_the_network_first(monkeypatch):
    # Node-b's lease had moved from .30 to .246 and every lane probe went to the
    # old address for a night. The record remembers an address; no connection trusts it.
    from dreamference.node import NodePairing

    record = paired_record()  # remembered at .106
    monkeypatch.setattr(
        NodeBrowser,
        "browse",
        classmethod(
            lambda cls, timeout=6: [
                {
                    "name": "spark-2",
                    "node": "2222-bbbb",
                    "address": "192.168.50.200",
                    "port": "8000",
                }
            ]
        ),
    )
    assert NodePairing.ssh_command(record, "info")[-2] == "owner@192.168.50.200"
    assert "address" not in NodePairing.paired()[0]  # not remembered
    # Other nodes answer and this one does not: it is off, and its old address may be another
    # machine's by now. Nothing is tried.
    NodePairing.forget_resolved()
    monkeypatch.setattr(
        NodeBrowser,
        "browse",
        classmethod(
            lambda cls, timeout=6: [
                {
                    "name": "spark-3",
                    "node": "3333-cccc",
                    "address": "192.168.50.106",
                    "port": "8000",
                }
            ]
        ),
    )
    monkeypatch.setattr(subprocess, "run", lambda *args, **kwargs: pytest.fail("ssh must not run"))
    answer = NodePairing.run(record, "info")
    assert (
        answer.returncode == 255
        and "not on the network" in answer.stderr
        and "no address was tried" in answer.stderr
    )
    with pytest.raises(LookupError):
        NodePairing.ssh_command(record, "info")
    # A browse that returns nothing at all (multicast blocked, the access point rebooting) is
    # repeated until the budget runs out; then the node is refused. The remembered address is
    # never the fallback (the user's rule,: resolve, retry for a minute, then refuse).
    NodePairing.forget_resolved()
    browses = []
    monkeypatch.setattr(
        NodeBrowser, "browse", classmethod(lambda cls, timeout=6: browses.append(1) or [])
    )
    monkeypatch.setattr(NodePairing, "resolve_wait_s", 0.05)
    with pytest.raises(LookupError):
        NodePairing.ssh_command(record, "info")
    assert len(browses) >= 2, "the browse was repeated before the node was given up"
    # ... and a node that appears during the wait is found.
    NodePairing.forget_resolved()
    answers = [
        [],
        [],
        [{"name": "spark-2", "node": "2222-bbbb", "address": "192.168.50.200", "port": "8000"}],
    ]
    monkeypatch.setattr(
        NodeBrowser, "browse", classmethod(lambda cls, timeout=6: answers.pop(0) if answers else [])
    )
    monkeypatch.setattr(NodePairing, "resolve_wait_s", 5.0)
    monkeypatch.setattr("dreamference.node.node_pairing.time.sleep", lambda seconds: None)
    assert NodePairing.ssh_command(record, "info")[-2] == "owner@192.168.50.200"
    assert not answers, "the node was found on the third browse"
    NodePairing.forget_resolved()
    # An address given by hand (`sync-model --address`, a direct link) is used as it is.
    monkeypatch.setattr(
        NodeBrowser,
        "browse",
        classmethod(
            lambda cls, timeout=6: [
                {
                    "name": "spark-2",
                    "node": "2222-bbbb",
                    "address": "192.168.50.201",
                    "port": "8000",
                }
            ]
        ),
    )
    fixed = dict(record, address="10.10.0.2", address_fixed=True)
    assert NodePairing.ssh_command(fixed, "info")[-2] == "owner@10.10.0.2"
    assert "address" not in NodePairing.paired()[0]  # a fixed address is not remembered


def test_a_lane_and_a_job_follow_the_node_to_its_new_address(monkeypatch):
    from dreamference.node import NodeJobSender, NodeLanes, NodePairing

    paired_record()  # remembered at .106
    monkeypatch.setattr(
        NodeBrowser,
        "browse",
        classmethod(
            lambda cls, timeout=6: [
                {
                    "name": "spark-2",
                    "node": "2222-bbbb",
                    "address": "192.168.50.200",
                    "port": "8000",
                },
                {
                    "name": "spark-7",
                    "node": "7777-gggg",
                    "address": "192.168.50.207",
                    "port": "8000",
                },
            ]
        ),
    )
    NodePairing._save(
        {
            "node": "5555-eeee",
            "name": "spark-5",
            "address": "192.168.50.109",
            "user": "owner",
            "ssh_port": 22,
            "old_way": False,
        }
    )  # paired, not on the network
    monkeypatch.setattr(
        NodePairing,
        "run",
        classmethod(
            lambda cls, record, request, capture=True, input_text=None: subprocess.CompletedProcess(
                [], 0, json.dumps({"model_port": 8000}) + "\n", ""
            )
        ),
    )

    class Host:
        @classmethod
        def served_model(cls, host, timeout=3.0):
            return ("m", 1) if host == "http://192.168.50.200:8000" else None

        @classmethod
        def metrics(cls, host, timeout=3.0):
            return {"kv_pool": 200000.0}

        @classmethod
        def node_status(cls, host):
            return {"kv_pool_tokens": 200000}

    lanes, notes = NodeLanes.lanes(
        "http://127.0.0.1:8000", ("m", 1), "paired", Host, lambda pool: (2, None)
    )
    assert [lane["host"] for lane in lanes[1:]] == ["http://192.168.50.200:8000"]
    assert any("spark-5: is not on the network" in note for note in notes)
    record = NodePairing.find("spark-2", browse=False)
    assert NodeJobSender.git_url(record, "repo-abc").startswith("ssh://owner@192.168.50.200:22/")
    with pytest.raises(LookupError):
        NodeJobSender.git_url(NodePairing.find("spark-5", browse=False), "repo-abc")


def test_job_sender_run_handles_dirty_tree_unreachable_node_push_failure_drop_and_success(
    tmp_path, monkeypatch, capsys
):
    from dreamference.config import DreamferenceConfig
    from dreamference.node import NodeJobSender, NodePairing
    from dreamference.runner.safe_git import SafeGit

    repo = tmp_path / "repo"
    repo.mkdir()
    subprocess.run(["git", "-C", str(repo), "init", "-q"], check=True)
    subprocess.run(["git", "-C", str(repo), "config", "user.name", "Test"], check=True)
    subprocess.run(["git", "-C", str(repo), "config", "user.email", "t@x"], check=True)
    (repo / "a.txt").write_text("1\n", encoding="utf-8")
    subprocess.run(["git", "-C", str(repo), "add", "a.txt"], check=True)
    subprocess.run(["git", "-C", str(repo), "commit", "-q", "-m", "init"], check=True)
    (repo / "dirty.txt").write_text("untracked\n", encoding="utf-8")

    # compose falls back to airgapped="on" when DreamferenceConfig fails.
    monkeypatch.setattr(
        DreamferenceConfig,
        "__init__",
        lambda self, *a, **kw: (_ for _ in ()).throw(RuntimeError("bad config")),
    )
    head = subprocess.run(
        ["git", "-C", str(repo), "rev-parse", "HEAD"],
        capture_output=True,
        text=True,
        check=True,
    ).stdout.strip()
    assert NodeJobSender.compose(str(repo), head, ["true"], None, None, None)["airgapped"] == "on"

    record = paired_record()
    monkeypatch.setattr(
        NodePairing, "find", classmethod(lambda cls, name, browse=True: dict(record))
    )

    # 1. git_url LookupError returns 1.
    monkeypatch.setattr(
        NodeJobSender,
        "git_url",
        classmethod(lambda cls, rec, slug: (_ for _ in ()).throw(LookupError("not on LAN"))),
    )
    assert NodeJobSender.run("spark-2", ["true"], cwd=str(repo)) == 1
    out = capsys.readouterr().out
    assert "Uncommitted changes are not sent" in out and "not on LAN" in out

    # 2. git push failure returns 1.
    bare = tmp_path / "remote.git"
    monkeypatch.setattr(NodeJobSender, "git_url", classmethod(lambda cls, rec, slug: str(bare)))
    monkeypatch.setattr(
        NodeJobSender, "git_environment", classmethod(lambda cls, rec: dict(os.environ))
    )
    assert NodeJobSender.run("spark-2", ["true"], cwd=str(repo)) == 1
    assert "Could not push to the node" in capsys.readouterr().out

    # 3. Connection drop (exit 255) during job-submit returns 255 without fetching.
    subprocess.run(["git", "init", "-q", "--bare", str(bare)], check=True)
    monkeypatch.setattr(
        NodePairing,
        "run",
        classmethod(
            lambda cls, rec, req, capture=True, input_text=None: subprocess.CompletedProcess(
                [], 255, "", ""
            )
        ),
    )
    assert NodeJobSender.run("spark-2", ["true"], cwd=str(repo)) == 255
    assert "connection to spark-2 ended" in capsys.readouterr().out

    # 4. Successful job-submit with --out fetches branch, fetches out files, and marks job-fetched.
    calls = []
    job_id = "20151002-1200-abc"
    monkeypatch.setattr(NodeJobSender, "new_id", staticmethod(lambda: job_id))

    def answer(node, req, capture=True):
        calls.append(req)
        row = {"id": job_id, "status": "done", "branch": f"job/{job_id}", "out_files": 1}
        return subprocess.CompletedProcess([], 0, json.dumps(row) if req == "job-list" else "", "")

    monkeypatch.setattr(NodePairing, "run", staticmethod(answer))
    monkeypatch.setattr(NodeJobSender, "_fetch_branch", classmethod(lambda cls, jid, **kw: True))
    monkeypatch.setattr(NodeJobSender, "_fetch_out", classmethod(lambda cls, jid, **kw: True))
    assert NodeJobSender.run("spark-2", ["true"], cwd=str(repo), out="ckpt") == 0
    assert any(req.startswith("job-submit ") for req in calls)
    assert any(req.startswith("job-fetched ") for req in calls)
    calls.clear()
    monkeypatch.setattr(NodeJobSender, "_fetch_out", classmethod(lambda cls, jid, **kw: False))
    assert NodeJobSender.run("spark-2", ["true"], cwd=str(repo), out="ckpt") != 0
    assert not any(req.startswith("job-fetched ") for req in calls)
    assert f"node fetch {job_id}" in capsys.readouterr().out
    assert SafeGit is not None


def test_job_sender_jobs_logs_cancel_and_fetch_branches(tmp_path, monkeypatch, capsys):
    from dreamference.node import NodeJobSender, NodePairing

    # jobs() with no paired nodes and with an unknown node name.
    assert NodeJobSender.jobs() == 0
    assert "No node is paired" in capsys.readouterr().out
    assert NodeJobSender.jobs("unknown-node") == 1
    assert "not a paired node" in capsys.readouterr().out

    record_a = paired_record()
    record_b = {
        "node": "3333-cccc",
        "name": "spark-3",
        "address": "192.168.50.107",
        "user": "owner",
        "ssh_port": 22,
        "old_way": False,
    }
    NodePairing._save(record_b)

    answers = [
        subprocess.CompletedProcess([], 255, "", "ssh timeout"),
        subprocess.CompletedProcess([], 0, "", ""),
        subprocess.CompletedProcess(
            [],
            0,
            json.dumps(
                {
                    "id": "20151002-1200-abc",
                    "status": "done",
                    "command": ["pytest", "-q"],
                    "branch": "job/20151002-1200-abc",
                    "out_files": 2,
                    "prune_after": "2020-10-03T12:00:00+00:00",
                }
            )
            + "\n",
            "",
        ),
    ]
    monkeypatch.setattr(
        NodePairing,
        "run",
        classmethod(lambda cls, rec, req, capture=True, input_text=None: answers.pop(0)),
    )
    assert NodeJobSender.jobs() == 0
    assert NodeJobSender.jobs("spark-2") == 0
    out = capsys.readouterr().out
    assert "not answering (ssh timeout)" in out
    assert "no jobs" in out
    assert "branch job/20151002-1200-abc  2 --out file(s)  (pruned after 2020-10-03 12:00)" in out

    # cancel(), logs(), fetch(), _fetch_branch() and _fetch_out() edge cases.
    repo = tmp_path / "repo"
    repo.mkdir()
    subprocess.run(["git", "-C", str(repo), "init", "-q"], check=True)
    subprocess.run(["git", "-C", str(repo), "config", "user.name", "Test"], check=True)
    subprocess.run(["git", "-C", str(repo), "config", "user.email", "t@x"], check=True)
    (repo / "f.txt").write_text("v1\n", encoding="utf-8")
    subprocess.run(["git", "-C", str(repo), "add", "f.txt"], check=True)
    subprocess.run(["git", "-C", str(repo), "commit", "-q", "-m", "v1"], check=True)

    job_id = "20151002-1200-abc"
    NodeJobSender._remember(job_id, record_a, str(repo), "repo-slug")
    sent_reqs = []
    monkeypatch.setattr(
        NodePairing,
        "run",
        classmethod(
            lambda cls, rec, req, capture=True, input_text=None: (
                sent_reqs.append(req)
                or subprocess.CompletedProcess(
                    [],
                    0,
                    json.dumps(
                        {"id": job_id, "status": "done", "branch": f"job/{job_id}", "out_files": 0}
                    ),
                    "",
                )
            )
        ),
    )
    assert NodeJobSender.cancel(job_id) == 0
    assert NodeJobSender.logs(job_id) == 0
    assert sent_reqs == [f"job-cancel {job_id}", f"job-logs {job_id}"]

    # _fetch_branch and _fetch_out when node cannot be resolved on network.
    monkeypatch.setattr(
        NodeJobSender,
        "git_url",
        classmethod(lambda cls, rec, slug: (_ for _ in ()).throw(LookupError("offline"))),
    )
    monkeypatch.setattr(
        NodePairing,
        "ssh_command",
        classmethod(lambda cls, rec, req: (_ for _ in ()).throw(LookupError("offline"))),
    )
    assert NodeJobSender.fetch(job_id) == 1
    assert "offline" in capsys.readouterr().out

    # _fetch_branch when remote has no branch yet, and _fetch_out when stream is empty.
    bare = tmp_path / "bare.git"
    subprocess.run(["git", "init", "-q", "--bare", str(bare)], check=True)
    monkeypatch.setattr(NodeJobSender, "git_url", classmethod(lambda cls, rec, slug: str(bare)))
    monkeypatch.setattr(
        NodeJobSender, "git_environment", classmethod(lambda cls, rec: dict(os.environ))
    )
    monkeypatch.setattr(
        NodePairing,
        "ssh_command",
        classmethod(lambda cls, rec, req: [sys.executable, "-c", ""]),
    )
    assert NodeJobSender.fetch(job_id) == 1
    assert "No result branch" in capsys.readouterr().out
    assert not NodeJobSender._fetch_out(job_id, quiet_when_absent=False)
    assert "No --out files" in capsys.readouterr().out

    # _fetch_branch when remote has the branch -> fetch() returns 0 and sends job-fetched.
    subprocess.run(
        ["git", "-C", str(repo), "push", "--quiet", str(bare), f"HEAD:refs/heads/job/{job_id}"],
        check=True,
    )
    assert NodeJobSender.fetch(job_id) == 0
    assert f"job-fetched {job_id}" in sent_reqs


def test_a_service_file_value_with_a_line_break_is_read_back_whole():
    text = NodeServiceFile.render(8000, "node-a", "1.0\nbeta")

    records = NodeServiceFile.parse(text)

    assert records["version"] == "1.0\nbeta"
    assert records["node"] == "node-a"


def test_a_nodes_records_cannot_name_a_different_address_or_port():
    line = (
        "=;eth0;IPv4;spark;_ragon-node._tcp;local;spark.local;10.0.0.5;8000;"
        '"node=n1" "address=10.9.9.9" "port=22" "host=other.local" "name=other" "interface=lo"'
    )

    (node,) = NodeBrowser.parse(line)

    assert (node["address"], node["port"], node["host"]) == ("10.0.0.5", "8000", "spark.local")
    assert (node["name"], node["interface"], node["node"]) == ("spark", "eth0", "n1")


def test_a_semicolon_inside_a_nodes_records_does_not_cut_them_short():
    line = (
        "=;eth0;IPv4;spark;_ragon-node._tcp;local;spark.local;10.0.0.5;8000;"
        '"node=n1" "version=1.0;beta" "remote=a;b"'
    )

    (node,) = NodeBrowser.parse(line)

    assert (node["version"], node["remote"]) == ("1.0;beta", "a;b")


def test_a_forced_command_ending_in_a_backslash_is_refused():
    from dreamference.node import NodePairing

    # sshd reads a backslash before the closing quote as an escaped quote, so the restrictions
    # that follow would become part of the command.
    with pytest.raises(ValueError):
        NodePairing.authorized_line(PUBLIC_KEY, "/x node serve-job --key a\\")


def test_the_txt_keys_are_the_shared_vector():
    """Rust's TXT record (ragon-rs/src/node_advertise_macos.rs) is tested against the same file."""
    vector = json.loads(
        (Path(__file__).parent.parent / "ragon-rs" / "vectors" / "node-txt-keys.json").read_text(
            encoding="utf-8"
        )
    )
    text = NodeServiceFile.render(
        port=vector["port"],
        node_id=vector["node_id"],
        version=vector["version"],
        state=vector["state"],
        web_port=vector["web_port"],
        search_port=vector["search_port"],
        main=vector["main"],
        remote=vector["remote"],
        forge=(vector["forge"]["role"], vector["forge"]["port"]),
    )
    node_block = NodeServiceFile.service_block(text, "_ragon-node._tcp")
    records = NodeServiceFile.parse(text)
    assert records is not None and node_block is not None
    keys = re.findall(r"<txt-record>([a-z]+)=", node_block)
    assert keys == vector["keys"]
    assert {k: records[k] for k in keys} == vector["values"]
    place = vector["member"]
    member = NodeServiceFile.render(
        8000, NODE_ID, "1", role=place["role"], primary=place["primary"]
    )
    last = re.findall(r"<txt-record>([a-z]+)=([^<]*)</txt-record>", member)[-len(place) :]
    assert last == list(place.items())
    forge_block = NodeServiceFile.service_block(text, "_ragon-forge._tcp")
    assert re.findall(r"<txt-record>([a-z]+)=", forge_block or "") == vector["forge"]["keys"]


def test_node_settings_role_matches_shared_cases_and_handles_unreadable_file(capsys, monkeypatch):
    """T1 (BRIDGES_ON_PRIMARY §8): missing, advertise-only, primary, secondary, malformed, pin-wins, unreadable."""
    from dreamference.node import ROLE_SINGLE

    cases_path = Path(__file__).parent.parent / "ragon-rs" / "node-locator" / "role_cases.json"
    cases = json.loads(cases_path.read_text(encoding="utf-8"))
    path = NodeSettings.path()
    for case in cases:
        if path.is_dir():
            path.rmdir()
        elif path.exists():
            path.unlink()
        capsys.readouterr()
        if case["content"] is not None:
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(case["content"], encoding="utf-8")
        elif "content_hex" in case:
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_bytes(bytes.fromhex(case["content_hex"]))
        assert NodeSettings.role() == case["role"], case["name"]
        assert NodeSettings.pinned_primary() == case["primary_id"], case["name"]
        err = capsys.readouterr().err
        if case["name"] in {
            "malformed",
            "invalid_utf8",
            "unpaired_surrogate",
            "overwritten_value_too_deep",
        }:
            assert "malformed" in err and "single" in err
        else:
            assert err == "", case["name"]

    for surrogate_doc in (
        '{"k\\udc00": 1, "primary": "7c1e0c7a-58a4-4b0c-9a7e-0d7a54f6b001"}',
        '{"extra": ["\\ud800"], "extra": "ok", "primary": "7c1e0c7a-58a4-4b0c-9a7e-0d7a54f6b001"}',
    ):
        path.write_text(surrogate_doc, encoding="utf-8")
        capsys.readouterr()
        assert NodeSettings.role() == ROLE_SINGLE
        assert NodeSettings.pinned_primary() is None
        assert "malformed" in capsys.readouterr().err

    # Check the nesting limit and Python recursion-error path.
    path.write_text('{"a": ' + ("[" * 32) + ("]" * 32) + "}", encoding="utf-8")
    capsys.readouterr()
    assert NodeSettings.role() == ROLE_SINGLE
    assert capsys.readouterr().err == ""

    for deep, value in ((32, "0"), (33, ""), (2000, "")):
        path.write_text('{"a": ' + ("[" * deep) + value + ("]" * deep) + "}", encoding="utf-8")
        capsys.readouterr()
        assert NodeSettings.role() == ROLE_SINGLE
        assert "malformed" in capsys.readouterr().err

    # Unreadable file (directory at the file path fails read_bytes with OSError even as root).
    if path.exists():
        path.unlink()
    path.mkdir(parents=True, exist_ok=True)
    capsys.readouterr()
    assert NodeSettings.role() == ROLE_SINGLE
    assert "could not read" in capsys.readouterr().err
    path.rmdir()


def test_node_settings_primary_name_clamps_timeout_and_rejects_hosts_and_addresses(monkeypatch):
    from dreamference.node import NodeBrowser

    pin = "7c1e0c7a-58a4-4b0c-9a7e-0d7a54f6b001"
    NodeSettings.set_pinned_primary(pin)
    seen_timeouts: list[int] = []
    monkeypatch.setattr(
        NodeBrowser,
        "browse",
        classmethod(lambda cls, timeout=6: seen_timeouts.append(timeout) or []),
    )
    assert NodeSettings.primary_name(timeout=10) == "node-7c1e0c7a"
    assert seen_timeouts == [2]
    assert NodeSettings.short_id("host.local") == "node-unknown"
    assert NodeSettings.short_id("short") == "node-unknown"
    assert NodeSettings.short_id("deadbeef.local") == "node-unknown"

    line = f'=;eth0;IPv4;legacy-instance;_ragon-node._tcp;local;legacy-instance.local;192.0.2.10;8000;"node={pin}"'
    monkeypatch.setattr(
        NodeBrowser,
        "browse",
        classmethod(lambda cls, timeout=6: NodeBrowser.parse(line)),
    )
    assert NodeSettings.primary_name() == "node-7c1e0c7a"
    line += ' "display-name=Test Primary"'
    assert NodeSettings.primary_name() == "Test Primary"


@pytest.mark.parametrize("name", ["legacy-instance.local", "192.0.2.10", "fe80::1", "two\nlines"])
def test_node_settings_primary_name_rejects_invalid_explicit_display_name(monkeypatch, name):
    from dreamference.node import NodeBrowser

    pin = "7c1e0c7a-58a4-4b0c-9a7e-0d7a54f6b001"
    NodeSettings.set_pinned_primary(pin)
    monkeypatch.setattr(
        NodeBrowser,
        "browse",
        classmethod(lambda cls, timeout=6: [{"node": pin, "display-name": name}]),
    )
    assert NodeSettings.primary_name() == "node-7c1e0c7a"


def test_explicit_node_display_name_survives_service_updates(machine, monkeypatch):
    monkeypatch.setattr(NodeAdvertiser, "is_gb10", classmethod(lambda cls: True))
    NodeSettings.path().parent.mkdir(parents=True, exist_ok=True)
    NodeSettings.path().write_text(
        '{"auth": "primary", "display_name": "Test Primary"}', encoding="utf-8"
    )
    NodeServiceFile.service_path.write_text("", encoding="utf-8")
    assert NodeAdvertiser.enable(no_web=True) is True
    records = NodeServiceFile.read() or {}
    assert records["auth"] == "primary"
    assert records["platform"] == "gb10"
    assert records["display-name"] == "Test Primary"

    rendered = NodeServiceFile.render(
        8000,
        NODE_ID,
        "1.0",
        auth_primary=True,
        platform="gb10",
        display_name="Test Primary",
        forge=("record", 3000),
    )
    NodeServiceFile.service_path.write_text(rendered, encoding="utf-8")
    txt_order = [
        line.strip()
        for line in rendered.splitlines()
        if any(key in line for key in ("auth=", "platform=", "display-name="))
    ]
    assert txt_order == [
        "<txt-record>auth=primary</txt-record>",
        "<txt-record>platform=gb10</txt-record>",
        "<txt-record>display-name=Test Primary</txt-record>",
    ]
    assert NodeServiceFile.update(state="ready") is True
    updated_text = NodeServiceFile.service_path.read_text(encoding="utf-8")
    updated = NodeServiceFile.parse(updated_text) or {}
    assert updated["state"] == "ready"
    assert updated["auth"] == "primary"
    assert updated["platform"] == "gb10"
    assert updated["display-name"] == "Test Primary"
    assert NodeServiceFile.parse_forge(updated_text) == ("record", 3000)


def test_web_start_gets_the_user_bus_without_a_login_session(monkeypatch, tmp_path):
    runtime = tmp_path / str(os.getuid())
    runtime.mkdir()
    monkeypatch.delenv("XDG_RUNTIME_DIR", raising=False)
    monkeypatch.setattr("dreamference.node.node_advertiser.RUNTIME_ROOT", str(tmp_path))
    monkeypatch.setattr("dreamference.node.node_advertiser.LINGER_DIR", str(tmp_path / "linger"))
    assert NodeAdvertiser._user_bus_environment()["XDG_RUNTIME_DIR"] == str(runtime)
    monkeypatch.setenv("XDG_RUNTIME_DIR", "/elsewhere")
    assert NodeAdvertiser._user_bus_environment()["XDG_RUNTIME_DIR"] == "/elsewhere"


def test_a_secondary_says_its_web_ui_is_the_primarys(machine):
    """Only the primary serves the web UI (ASK §4.6): a secondary's status and enable say so."""
    NodeSettings.save(advertise=True, web=True)
    assert NodeSettings.web_elsewhere_line() is None
    assert "sends browsers to the primary" not in NodeAdvertiser.status()
    NodeSettings.set_self_primary()
    assert NodeSettings.web_elsewhere_line() is None
    NodeSettings.set_pinned_primary("7c1e0c7a-58a4-4b0c-9a7e-0d7a54f6b001")
    line = NodeSettings.web_elsewhere_line()
    assert line is not None and "node-7c1e0c7a" in line and "\n" not in line
    text = NodeAdvertiser.status()
    assert "Web UI (ragon web, port 3100): sends browsers to the primary" in text
    assert "node-7c1e0c7a" in text
    # Not shared, then not advertised: the line still says where the page is (tracker #4040).
    for switches in ({"advertise": True, "web": False}, {"advertise": False}):
        NodeSettings.save(**switches)
        (web_ui,) = [row for row in NodeAdvertiser.status().splitlines() if row[:6] == "Web UI"]
        assert web_ui == (
            "Web UI (ragon web, port 3100): sends browsers to the primary (this machine only). "
            "This node is not the primary: Ragon's web UI is on the primary node, node-7c1e0c7a; "
            "this node only sends browsers there."
        )


@pytest.mark.parametrize("failure", ["add", "status", "out"])
def test_failed_result_save_keeps_the_job_files(job_node, monkeypatch, failure):
    from dreamference.node import NodeJob

    script = "echo result > result.txt"
    if failure == "add":
        script += "; git init -q nested"
    if failure == "status":
        git = NodeJob._git

        def fail_status(args):
            if "status" in args:
                return subprocess.CompletedProcess(args, 1, "", "status unavailable")
            return git(args)

        monkeypatch.setattr(NodeJob, "_git", staticmethod(fail_status))
    if failure == "out":

        def fail_out(*args):
            raise OSError("output storage unavailable")

        monkeypatch.setattr(NodeJob, "_keep_out", staticmethod(fail_out))
    job = NodeJob.submit(
        job_request(commit=job_node["commit"], command=["sh", "-c", script], out="artifacts"), "/x"
    )
    job_id = job["id"]
    code = NodeJob.execute(job_id)
    record = NodeJob.read(job_id)
    tree = NodeJob.job_dir(job_id) / "tree"
    assert code != 0 and record["status"] == "failed"
    assert str(tree) in record["note"]
    assert (tree / "result.txt").read_text().strip() == "result"
    assert not NodeJob.mark_fetched(job_id)
    assert not NodeJob.read(job_id).get("fetched")


@pytest.mark.parametrize("step", ["_run", "_commit"])
def test_an_interrupt_after_the_command_keeps_the_job_files(job_node, monkeypatch, step):
    from dreamference.node import NodeJob

    original = getattr(NodeJob, step)

    def interrupted(*args):
        if step == "_run":
            assert original(*args) == 0
        raise KeyboardInterrupt

    monkeypatch.setattr(NodeJob, step, staticmethod(interrupted))
    job_id = NodeJob.submit(
        job_request(commit=job_node["commit"], command=["sh", "-c", "echo result > result.txt"]),
        "/x",
    )["id"]
    with pytest.raises(KeyboardInterrupt):
        NodeJob.execute(job_id)
    record = NodeJob.read(job_id)
    tree = NodeJob.job_dir(job_id) / "tree"
    assert record["status"] == "failed" and record["finished"]
    assert record["note"].startswith("the job was interrupted; ") and str(tree) in record["note"]
    assert (tree / "result.txt").read_text().strip() == "result"
    assert not NodeJob.mark_fetched(job_id)


def test_a_job_whose_unit_was_ended_keeps_its_files(job_node, monkeypatch):
    from dreamference.node import NodeJob

    job_id = NodeJob.submit(job_request(commit=job_node["commit"]), "/x")["id"]
    record = NodeJob.read(job_id)
    record["status"] = "running"
    NodeJob.write(record)
    tree = NodeJob.job_dir(job_id) / "tree"
    tree.mkdir()
    (tree / "result.txt").write_text("result")
    monkeypatch.setattr(NodeJob, "USE_UNIT", True)
    monkeypatch.setattr(NodeJob, "unit_active", staticmethod(lambda _job_id: False))
    assert not NodeJob.mark_fetched(job_id)
    record = NodeJob.read(job_id)
    assert record["status"] == "failed" and record["result_unsaved"] and not record.get("fetched")
    assert "without a result" in record["note"] and str(tree) in record["note"]


def test_fetch_reports_that_a_finished_job_changed_no_files(tmp_path, monkeypatch, capsys):
    from dreamference.node import NodeJobSender, NodePairing

    job_id = "20151002-1200-abc"
    record = paired_record()
    NodeJobSender._remember(job_id, record, str(tmp_path), "repo")
    monkeypatch.setattr(NodePairing, "find", staticmethod(lambda *a, **kw: record))
    calls = []

    def answer(node, request):
        calls.append(request)
        row = {"id": job_id, "status": "done", "out_files": 0}
        return subprocess.CompletedProcess(
            [], 0, json.dumps(row) if request == "job-list" else "", ""
        )

    monkeypatch.setattr(NodePairing, "run", staticmethod(answer))

    assert NodeJobSender.fetch(job_id) == 0
    assert calls == ["job-list", f"job-fetched {job_id}"]
    message = capsys.readouterr().out.lower()
    assert "no file" in message or "no result branch" in message


@pytest.mark.parametrize("failure", ["branch", "short", "truncated", "none"])
def test_fetch_acknowledges_only_complete_results(tmp_path, monkeypatch, capsys, failure):
    import io
    import tarfile

    from dreamference.node import NodeJobSender, NodePairing

    job_id = "20151002-1200-abc"
    record = paired_record()
    NodeJobSender._remember(job_id, record, str(tmp_path), "repo")
    monkeypatch.setattr(NodePairing, "find", staticmethod(lambda *a, **kw: record))
    calls = []
    row = {"id": job_id, "status": "done", "branch": f"job/{job_id}", "out_files": 2}

    def answer(node, request):
        calls.append(request)
        return subprocess.CompletedProcess(
            [], 0, json.dumps(row) if request == "job-list" else "", ""
        )

    monkeypatch.setattr(NodePairing, "run", staticmethod(answer))
    monkeypatch.setattr(
        NodeJobSender, "_fetch_branch", staticmethod(lambda *a, **kw: failure != "branch")
    )
    stream = tmp_path / "out.tar"
    with tarfile.open(stream, "w") as archive:
        for i in range(1 if failure == "short" else 2):
            info = tarfile.TarInfo(f"file-{i}")
            info.size = 1
            archive.addfile(info, io.BytesIO(b"x"))
    if failure == "truncated":
        stream.write_bytes(stream.read_bytes()[:1536])
    monkeypatch.setattr(
        NodePairing,
        "ssh_command",
        staticmethod(
            lambda *args: [
                sys.executable,
                "-c",
                "import pathlib,sys;sys.stdout.buffer.write(pathlib.Path(sys.argv[1]).read_bytes())",
                str(stream),
            ]
        ),
    )
    code = NodeJobSender.fetch(job_id)
    assert calls.count(f"job-fetched {job_id}") == int(failure == "none")
    assert (code == 0) == (failure == "none")
    if failure != "none":
        assert f"node fetch {job_id}" in capsys.readouterr().out


@pytest.mark.parametrize("case", ["no-files", "utime-refused", "chmod-refused"])
def test_fetch_reports_or_acknowledges_results(tmp_path, monkeypatch, capsys, case):
    import io
    import tarfile

    from dreamference.node import NodeJobSender, NodePairing

    has_output = case != "no-files"
    job_id = "20151002-1200-abc"
    record = paired_record()
    NodeJobSender._remember(job_id, record, str(tmp_path), "repo")
    requests = []
    row = {"id": job_id, "status": "done", "out_files": int(has_output)}

    def answer(node, request):
        requests.append(request)
        return subprocess.CompletedProcess(
            [], 0, json.dumps(row) if request == "job-list" else "", ""
        )

    monkeypatch.setattr(NodePairing, "run", staticmethod(answer))
    received = NodeJobSender.received_dir(job_id) / "report.txt"
    refused = []
    if has_output:
        payload = b"complete report"
        stream = tmp_path / "out.tar"
        with tarfile.open(stream, "w") as archive:
            member = tarfile.TarInfo(received.name)
            member.size = len(payload)
            member.mode = 0o755
            archive.addfile(member, io.BytesIO(payload))
        monkeypatch.setattr(
            NodePairing,
            "ssh_command",
            staticmethod(
                lambda *args: [
                    sys.executable,
                    "-c",
                    "import pathlib,sys;sys.stdout.buffer.write(pathlib.Path(sys.argv[1]).read_bytes())",
                    str(stream),
                ]
            ),
        )
        attr = "utime" if case == "utime-refused" else "chmod"
        real_fn = getattr(os, attr)

        def refuse_received_attr(path, *args, **kwargs):
            if Path(path) == received:
                refused.append(path)
                raise PermissionError(f"test filesystem refuses the received file {attr}")
            return real_fn(path, *args, **kwargs)

        monkeypatch.setattr(os, attr, refuse_received_attr)

    status = NodeJobSender.fetch(job_id)
    shown = capsys.readouterr().out
    if has_output:
        assert received.read_bytes() == payload
        assert refused, "the receiver tried to set the file attribute"
    assert status == 0 and f"job-fetched {job_id}" in requests, shown
    if not has_output:
        assert re.search(
            r"\b(no|zero|0)\b.*\b(files?|changes?|result branch)\b|\bnothing\b",
            shown,
            re.IGNORECASE,
        ), "node fetch should report that the job changed no files"


@pytest.mark.parametrize("layout", ["normalized", "link-first"])
def test_received_file_count_uses_final_extracted_names(tmp_path, monkeypatch, layout):
    import io
    import tarfile

    from dreamference.node import NodeJobSender

    target = tmp_path / "received"
    stream = io.BytesIO()
    with tarfile.open(fileobj=stream, mode="w") as archive:
        if layout == "link-first":
            link = tarfile.TarInfo("latest")
            link.type = tarfile.SYMTYPE
            link.linkname = "model"
            archive.addfile(link)
        member = tarfile.TarInfo("/model" if layout == "normalized" else "model")
        member.size = 1
        archive.addfile(member, io.BytesIO(b"x"))
    stream.seek(0)
    is_file = Path.is_file

    def inside_fixture(path):
        assert path.is_relative_to(target), "file count must use the extraction destination"
        return is_file(path)

    with monkeypatch.context() as patch:
        patch.setattr(Path, "is_file", inside_fixture)
        assert NodeJobSender._read_out(stream, target) == (2 if layout == "link-first" else 1)
    assert (target / "model").read_bytes() == b"x"


def test_receive_removes_the_staging_folder_of_a_dead_process(tmp_path, monkeypatch):
    from dreamference.config.file_lock import FileLock

    hub = tmp_path / "hub"
    child = subprocess.Popen([sys.executable, "-c", ""])
    child.wait()
    dead, live = hub / f".ragon-sync-{child.pid}", hub / ".ragon-sync-999999998"
    for folder in (dead, live):
        folder.mkdir(parents=True)
        (folder / "part").write_bytes(b"left")
    if sys.platform == "win32":  # A folder without a lock file is kept there: no pid can be asked.
        (hub / f"{dead.name}.lock").touch()
    with (hub / f"{live.name}.lock").open("a") as held:
        FileLock.lock(held)  # what a running receive holds
        receive(monkeypatch, hub, [])
    assert not dead.exists()
    assert (live / "part").is_file()


def test_receive_keeps_the_folder_of_a_running_receive_of_the_old_layout(tmp_path, monkeypatch):
    # The previous release holds no lock file: only the pid in the folder's name says it runs.
    hub = tmp_path / "hub"
    old = subprocess.Popen([sys.executable, "-c", "input()"], stdin=subprocess.PIPE)
    try:
        staging = hub / f".ragon-sync-{old.pid}"
        staging.mkdir(parents=True)
        (staging / "part").write_bytes(b"arriving")
        receive(monkeypatch, hub, [])
        assert (staging / "part").is_file()
    finally:
        old.communicate(b"\n")
    receive(monkeypatch, hub, [])
    # Windows cannot ask whether that pid still runs, so it keeps the folder.
    assert staging.exists() is (sys.platform == "win32")


@pytest.mark.skipif(sys.platform == "win32", reason="Windows cannot unlink an open lock file")
def test_a_sweep_leaves_the_folder_a_receive_with_the_same_pid_just_made(tmp_path, monkeypatch):
    # A sweep that has opened a dead folder's lock file must not remove the folder of a receive
    # that reused the pid before the sweep got the lock.
    from dreamference.config.file_lock import FileLock
    from dreamference.node import NodeModelSync

    hub = tmp_path / "hub"
    staging = hub / ".ragon-sync-999999999"
    staging.mkdir(parents=True)
    lock_file = hub / f"{staging.name}.lock"
    lock_file.touch()
    real = FileLock.lock
    # A real receive under the dead folder's pid, stopped while its folder is in use.
    code = """
import os, shutil, sys, types
from dreamference.node import NodeModelSync

shutil.disk_usage = lambda path: types.SimpleNamespace(free=2 << 40)
os.getpid = lambda: 999999999

def unpack(cls, *args):
    print("made", flush=True)
    input()
    return "stopped by the test"

NodeModelSync._unpack = classmethod(unpack)
NodeModelSync.receive(sys.argv[1], 0)
"""
    other: list = []

    def reused_meanwhile(handle, wait=True):
        if not other and Path(handle.name) == lock_file:
            lock_file.unlink()  # the earlier holder of this pid has just ended
            child = subprocess.Popen(
                [sys.executable, "-c", code, SYNC_KEY],
                stdin=subprocess.PIPE,
                stdout=subprocess.PIPE,
                env={**os.environ, "HF_HUB_CACHE": str(hub)},
            )
            other.append(child)
            # The new receive has made its folder, or is waiting for the sweep to finish.
            select.select([child.stdout], [], [], 15)
        real(handle, wait=wait)

    monkeypatch.setattr(FileLock, "lock", reused_meanwhile)
    try:
        NodeModelSync._sweep_staging(hub)
        assert other[0].stdout.readline().strip() == b"made"
        assert staging.is_dir()
    finally:
        for child in other:
            child.communicate(b"\n", timeout=60)


def test_receive_on_windows_keeps_an_unmarked_folder_without_signalling(tmp_path, monkeypatch):
    # On Windows signal 0 is a console control event, not a passive question.
    from dreamference.node import NodeModelSync

    hub = tmp_path / "hub"
    staging = hub / ".ragon-sync-999999999"
    staging.mkdir(parents=True)
    signalled: list = []
    with monkeypatch.context() as patch:
        patch.setattr(sys, "platform", "win32")
        patch.setattr(os, "kill", lambda pid, number: signalled.append((pid, number)))
        NodeModelSync._sweep_staging(hub)
    assert signalled == []
    assert staging.is_dir()


def test_receive_goes_on_when_another_folders_lock_cannot_be_opened(tmp_path, monkeypatch):
    hub = tmp_path / "hub"
    foreign, dead = hub / ".ragon-sync-999999997", hub / ".ragon-sync-999999999"
    for folder in (foreign, dead):
        folder.mkdir(parents=True)
    if sys.platform == "win32":  # Without a lock file the dead folder is kept there.
        (hub / f"{dead.name}.lock").touch()
    real = Path.open

    def not_ours(path, *args, **kwargs):
        if path.name == f"{foreign.name}.lock":
            raise PermissionError(13, "Permission denied")
        return real(path, *args, **kwargs)

    monkeypatch.setattr(Path, "open", not_ours)
    receive(monkeypatch, hub, [])
    assert foreign.is_dir()
    assert not dead.exists()


def git_blob_name(data):
    """The name the hub cache gives a small file: its Git SHA-1."""
    import hashlib

    return hashlib.sha1(b"blob %d\0" % len(data) + data).hexdigest()


def test_a_received_git_blob_that_matches_its_name_is_kept(tmp_path, monkeypatch):
    from dreamference.node import NodeModelSync

    folder = "models--" + NodeModelSync.repos(SYNC_KEY)[0].replace("/", "--")
    name = f"{folder}/blobs/{git_blob_name(b'{}')}"
    assert receive(monkeypatch, tmp_path / "hub", [(name, b"{}")]) == 0
    assert (tmp_path / "hub" / name).read_bytes() == b"{}"


def test_model_sync_receive_rejects_corrupt_40_hex_git_blob(tmp_path, monkeypatch, capsys):
    from dreamference.node import NodeModelSync

    folder = "models--" + NodeModelSync.repos(SYNC_KEY)[0].replace("/", "--")
    name = f"{folder}/blobs/{git_blob_name(b'{}')}"
    assert receive(monkeypatch, tmp_path / "hub", [(name, b"{")]) == 1
    assert "does not match its checksum" in capsys.readouterr().err
    assert not (tmp_path / "hub" / name).exists()
