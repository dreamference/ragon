"""The plug and node tables of `node power-config`: every check, the save and the dispatch.

The settings file lives in the test's own home; no plug is contacted.
"""

import argparse
import json

from dreamference.node import NodePowerCycle
from dreamference.node.node_power_settings import NodePowerSettings


def args(**fields):
    base = {
        "plug": "p1",
        "host": "plug-a.example.invalid",
        "kind": "shelly",
        "channel": 0,
        "generation": 2,
        "name": "node-a",
        "via": None,
    }
    base.update(fields)
    return argparse.Namespace(**base)


def test_load_gives_empty_tables_when_the_file_is_missing_or_malformed(monkeypatch):
    assert NodePowerSettings.load() == {"plugs": {}, "nodes": {}}
    path = NodePowerSettings.path()
    path.parent.mkdir(parents=True)
    for broken in [
        json.dumps(["not", "a", "dict"]),
        "{",
        json.dumps({"plugs": {"a": 1}, "nodes": {"b": "c"}}),
    ]:
        path.write_text(broken)
        assert NodePowerSettings.load() == {"plugs": {}, "nodes": {}}
    path.write_text(json.dumps({"plugs": {"p": {"kind": "shelly"}}, "nodes": {"n": {"plug": "p"}}}))
    assert NodePowerSettings.load() == {
        "plugs": {"p": {"kind": "shelly"}},
        "nodes": {"n": {"plug": "p"}},
    }


def test_set_plug_refuses_each_bad_field_and_saves_a_good_one(monkeypatch):
    host = "plug-a.example.invalid"
    assert NodePowerSettings.set_plug("bad name!", host) is not None
    assert NodePowerSettings.set_plug("p" * 65, host) is not None
    assert NodePowerSettings.set_plug("-lead", host) is not None
    assert NodePowerSettings.set_plug("ok", host, kind="tapo") is not None
    assert NodePowerSettings.set_plug("ok", "http://plug-a.example.invalid:80/") is not None
    assert NodePowerSettings.set_plug("ok", host, channel=-1) is not None
    assert NodePowerSettings.set_plug("ok", host, generation=3) is not None
    assert NodePowerSettings.set_plug("ok", host) is None
    assert (
        NodePowerSettings.set_plug("ok-2", "plug-b.example.invalid", generation=1, channel=3)
        is None
    )
    saved = NodePowerSettings.load()
    assert saved["plugs"]["ok"] == {
        "kind": "shelly",
        "host": host,
        "channel": 0,
        "generation": 2,
    }
    assert saved["plugs"]["ok-2"] == {
        "kind": "shelly",
        "host": "plug-b.example.invalid",
        "channel": 3,
        "generation": 1,
    }
    leftovers = [
        p.name for p in NodePowerSettings.path().parent.iterdir() if p.name.startswith(".")
    ]
    assert leftovers == []  # the staging file is renamed, never left behind


def test_set_node_requires_a_local_plug_or_a_via(monkeypatch):
    assert NodePowerSettings.set_node("node-a", "unknown") is not None
    assert "power-config plug unknown" in NodePowerSettings.set_node("node-a", "unknown")
    assert NodePowerSettings.set_node("node-a", "nope!", via="via!") is not None
    assert NodePowerSettings.set_plug("ok", "plug-a.example.invalid") is None
    assert NodePowerSettings.set_node("node-a", "ok") is None
    assert NodePowerSettings.load()["nodes"]["node-a"] == {"plug": "ok"}
    assert NodePowerSettings.set_node("node-a", "ok", via="site-b") is None
    assert NodePowerSettings.load()["nodes"]["node-a"] == {"plug": "ok", "via": "site-b"}


def test_configure_and_dispatch_take_the_four_paths(monkeypatch, capsys):
    assert NodePowerSettings.configure(None, args()) == 2
    assert "usage:" in capsys.readouterr().out
    assert NodePowerSettings.configure("plug", args(host="bad host")) == 1
    assert capsys.readouterr().out.startswith("❌")
    assert NodePowerSettings.configure("plug", args()) == 0
    assert NodePowerSettings.configure("node", args()) == 0
    assert capsys.readouterr().out.count("✅ Saved.") == 2
    assert NodePowerSettings.configure("show", args()) == 0
    assert json.loads(capsys.readouterr().out) == NodePowerSettings.load()
    cycles = []

    def cycle(cls, name, **kwargs):
        cycles.append((name, kwargs))
        return 7

    monkeypatch.setattr(NodePowerCycle, "cycle", classmethod(cycle))
    assert (
        NodePowerSettings.dispatch(args(node_command="power-config", power_config_command="show"))
        == 0
    )
    cycled = NodePowerSettings.dispatch(
        args(node_command="power-cycle", off_seconds=9, force=True, wait_minutes=2)
    )
    assert cycled == 7 and cycles == [
        ("node-a", {"off_seconds": 9, "force": True, "wait_minutes": 2})
    ]
