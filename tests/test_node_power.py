"""Smart-plug power cycling: Shelly's local API, the plug tables, the neighbour's forced command.

No test opens a socket or runs ssh: the plug's HTTP goes through `NodeShellyPlug._get` and the
pairing through `NodePairing.run`/`find`, both replaced.
"""

import json
import os
import signal
import subprocess
import sys
from types import SimpleNamespace

import pytest

from dreamference.cli.dreamference_cli_controller import DreamferenceCLIController
from dreamference.node import (
    NodePairing,
    NodePowerCycle,
    NodePowerSettings,
    NodeServe,
    NodeShellyPlug,
    node_power_cycle,
)


class FakePlug:
    """A Shelly plug of either generation, answering the URLs the module builds."""

    def __init__(self, generation=2, on=True, stuck=False):
        self.generation, self.on, self.stuck, self.urls = generation, on, stuck, []

    def __call__(self, url):
        self.urls.append(url)
        if "Switch.Set" in url or "turn=" in url:
            wanted = "on=true" in url or "turn=on" in url
            if not self.stuck:
                self.on = wanted
            return {"was_on": True} if self.generation == 2 else {"ison": self.on}
        if self.generation == 2:
            return {"output": self.on, "apower": 41.5 if self.on else 0.0}
        return {"ison": self.on, "power": 3}


@pytest.fixture(autouse=True)
def _no_sleep(monkeypatch):
    monkeypatch.setattr(node_power_cycle.time, "sleep", lambda seconds: None)


def test_a_gen2_plug_is_switched_and_read_back_by_rpc(monkeypatch):
    plug = FakePlug(2)
    monkeypatch.setattr(NodeShellyPlug, "_get", classmethod(lambda cls, url: plug(url)))
    assert NodeShellyPlug.switch("shellyplug-aa.local", False) == {"on": False, "power_w": 0.0}
    assert plug.urls[0] == "http://shellyplug-aa.local/rpc/Switch.Set?id=0&on=false"
    assert plug.urls[1] == "http://shellyplug-aa.local/rpc/Switch.GetStatus?id=0"
    assert NodeShellyPlug.state("shellyplug-aa.local")["on"] is False


def test_a_gen1_plug_uses_the_relay_endpoint(monkeypatch):
    plug = FakePlug(1)
    monkeypatch.setattr(NodeShellyPlug, "_get", classmethod(lambda cls, url: plug(url)))
    NodeShellyPlug.switch("plug.local", False, channel=0, generation=1)
    assert plug.urls[0] == "http://plug.local/relay/0?turn=off"
    assert NodeShellyPlug.state("plug.local", 0, 1) == {"on": False, "power_w": 3.0}


def test_a_plug_that_accepts_the_command_but_does_not_change_is_an_error(monkeypatch):
    plug = FakePlug(2, stuck=True)
    monkeypatch.setattr(NodeShellyPlug, "_get", classmethod(lambda cls, url: plug(url)))
    with pytest.raises(OSError, match="reports itself on"):
        NodeShellyPlug.switch("p.local", False)


@pytest.mark.parametrize("host", ["", "http://x", "x/../y", "x:80", "a b", "x@y", "-x", "x?y=1"])
def test_a_host_that_could_reshape_the_url_is_refused(host):
    with pytest.raises(ValueError):
        NodeShellyPlug.state(host)


def test_settings_keep_plugs_and_nodes_and_refuse_bad_input():
    assert NodePowerSettings.load() == {"plugs": {}, "nodes": {}}
    assert NodePowerSettings.set_plug("house-1-plug", "shellyplug-aa.local") is None
    assert NodePowerSettings.set_plug("x", "http://evil/") is not None
    assert NodePowerSettings.set_plug("x", "p.local", kind="tapo") is not None
    assert NodePowerSettings.set_node("house-1", "missing") is not None  # not in this table
    assert NodePowerSettings.set_node("house-1", "house-1-plug", via="house-2") is None
    data = NodePowerSettings.load()
    assert data["plugs"]["house-1-plug"]["host"] == "shellyplug-aa.local"
    assert data["nodes"]["house-1"] == {"plug": "house-1-plug", "via": "house-2"}


def test_the_neighbour_serves_only_plugs_it_already_knows(monkeypatch, capsys):
    plug = FakePlug(2)
    monkeypatch.setattr(NodeShellyPlug, "_get", classmethod(lambda cls, url: plug(url)))
    NodePowerSettings.set_plug("p1", "p1.local")
    assert NodeServe.serve("power-plug p1 off") == 0
    assert json.loads(capsys.readouterr().out)["on"] is False
    assert NodeServe.serve("power-plug nope off") == 2  # unknown name: nothing is contacted
    assert NodeServe.serve("power-plug p1 reboot") == 2
    assert NodeServe.serve("power-plug p1.local off") == 2  # a host is not a plug name
    assert NodeServe.serve("power-plug p1") == 2
    assert all("nope" not in url for url in plug.urls)


def test_node_power_cycle_serve_reports_a_failed_plug_but_keeps_trying(monkeypatch, capsys):
    plug = FakePlug(2)
    monkeypatch.setattr(NodeShellyPlug, "_get", classmethod(lambda cls, url: plug(url)))
    NodePowerSettings.set_plug("p1", "p1.local")
    assert NodePowerCycle.serve(["p1", "status"]) == 0
    assert json.loads(capsys.readouterr().out)["on"] is True

    def broken(cls, url):
        raise OSError("no route to host")

    monkeypatch.setattr(NodeShellyPlug, "_get", classmethod(broken))
    assert NodePowerCycle.serve(["p1", "off"]) == 1
    assert "the plug failed: no route to host" in capsys.readouterr().err


def _paired(monkeypatch, answers):
    """Nodes `house-1` (the target) and `house-2` (the neighbour); `answers` decides `info`."""
    records = {
        "house-1": {"node": "n1", "name": "house-1", "user": "u", "address": "a"},
        "house-2": {"node": "n2", "name": "house-2", "user": "u", "address": "b"},
    }
    sent = []

    def run(cls, record, request, **kwargs):
        sent.append((record["name"], request))
        if request == "info":
            return subprocess.CompletedProcess([], 0 if answers(record["name"]) else 255, "{}", "")
        return subprocess.CompletedProcess([], *plug_reply(request))

    plug = FakePlug(2)

    def plug_reply(request):
        _, _name, action = request.split()
        if action == "status":
            state = {"on": plug.on, "power_w": 40.0 if plug.on else 0.0}
        else:
            plug.on = action == "on"
            state = {"on": plug.on, "power_w": None}
        return 0, json.dumps(state) + "\n", ""

    monkeypatch.setattr(
        NodePairing, "find", classmethod(lambda cls, name, browse=True: records.get(name))
    )
    monkeypatch.setattr(NodePairing, "run", classmethod(run))
    return sent, plug


def test_a_hung_node_is_cycled_through_the_neighbour_and_waited_for(monkeypatch, capsys):
    alive = {"house-1": False, "house-2": True}
    sent, plug = _paired(monkeypatch, lambda name: alive[name])
    NodePowerSettings.set_plug("unused", "u.local")
    NodePowerSettings.set_node("house-1", "p1", via="house-2")
    calls = []
    monkeypatch.setattr(
        node_power_cycle.time,
        "sleep",
        lambda s: (calls.append(s), alive.update({"house-1": plug.on and len(calls) > 1})),
    )
    assert NodePowerCycle.cycle("house-1", off_seconds=1, wait_minutes=1) == 0
    actions = [request.split()[2] for who, request in sent if request.startswith("power-plug")]
    assert actions == ["status", "off", "on"]
    assert all(who == "house-2" for who, request in sent if request.startswith("power-plug"))
    assert 5 in calls  # the off time is never under 5 s
    out = capsys.readouterr().out
    assert "answers again" in out


def test_a_node_that_still_answers_is_not_cut_without_force(monkeypatch, capsys):
    sent, _plug = _paired(monkeypatch, lambda name: True)
    NodePowerSettings.set_node("house-1", "p1", via="house-2")
    assert NodePowerCycle.cycle("house-1") == 1
    assert not any(request.startswith("power-plug") for _, request in sent)
    assert "not hung" in capsys.readouterr().out


def test_a_node_with_no_plug_set_says_how_to_set_one(capsys):
    assert NodePowerCycle.cycle("house-1") == 3
    assert "power-config node house-1" in capsys.readouterr().out


def test_a_direct_plug_is_used_from_here_and_the_plug_is_never_left_off(monkeypatch, capsys):
    plug = FakePlug(2)
    monkeypatch.setattr(NodeShellyPlug, "_get", classmethod(lambda cls, url: plug(url)))
    NodePowerSettings.set_plug("p1", "p1.local")
    NodePowerSettings.set_node("house-1", "p1")
    _paired(monkeypatch, lambda name: False)
    state = {"tries": 0}
    real = NodeShellyPlug.switch.__func__

    def flaky(cls, host, on, channel=0, generation=2):
        if on:
            state["tries"] += 1
            if state["tries"] < 3:
                raise OSError("timed out")
        return real(cls, host, on, channel, generation)

    monkeypatch.setattr(NodeShellyPlug, "switch", classmethod(flaky))
    monkeypatch.setattr(
        node_power_cycle.NodePowerCycle,
        "_answers",
        classmethod(lambda cls, node: plug.on and state["tries"] >= 3),
    )
    assert NodePowerCycle.cycle("house-1", off_seconds=5, wait_minutes=1) == 0
    assert state["tries"] == 3 and plug.on


def test_a_plug_that_ignores_off_is_reported_and_the_node_is_not_waited_for(monkeypatch, capsys):
    plug = FakePlug(2, stuck=True)
    monkeypatch.setattr(NodeShellyPlug, "_get", classmethod(lambda cls, url: plug(url)))
    NodePowerSettings.set_plug("p1", "p1.local")
    NodePowerSettings.set_node("house-1", "p1")
    _paired(monkeypatch, lambda name: False)
    asked = []
    monkeypatch.setattr(
        node_power_cycle.NodePowerCycle,
        "_answers",
        classmethod(lambda cls, node: asked.append(node) or False),
    )
    assert NodePowerCycle.cycle("house-1", off_seconds=5, wait_minutes=1) == 1
    out = capsys.readouterr().out
    assert "still reports itself on" in out and "Power is back" not in out
    assert asked == ["house-1"]


def test_a_reply_cut_off_mid_body_is_an_oserror_like_any_other_failed_reply(monkeypatch):
    import http.client
    import io

    from dreamference.node import node_shelly_plug

    class Cut(io.BytesIO):
        def read(self, *args):
            raise http.client.IncompleteRead(b'{"output"')

    monkeypatch.setattr(node_shelly_plug.urllib.request, "urlopen", lambda url, timeout: Cut())
    with pytest.raises(OSError):
        NodeShellyPlug._get("http://p.local/rpc/Switch.GetStatus?id=0")


def test_node_power_cycle_plug_direct_refusal_becomes_oserror(monkeypatch):
    # No plug is registered: the direct path's KeyError is re-raised as an OSError.
    monkeypatch.setattr(NodeShellyPlug, "_get", classmethod(lambda cls, url: {}))
    with pytest.raises(OSError, match="p1"):
        NodePowerCycle._plug("house-1", "p1", None, "status")


def test_node_power_cycle_plug_neighbour_reply_unreadable_is_oserror(monkeypatch):
    # The neighbour answered but with something that is not a JSON object.
    records = {"house-2": {"node": "n2", "name": "house-2", "user": "u", "address": "b"}}

    def run(cls, record, request, **kwargs):
        return subprocess.CompletedProcess([], 0, "nope", "")

    monkeypatch.setattr(
        NodePairing, "find", classmethod(lambda cls, name, browse=True: records.get(name))
    )
    monkeypatch.setattr(NodePairing, "run", classmethod(run))
    with pytest.raises(OSError, match="unreadable"):
        NodePowerCycle._plug("house-1", "p1", "house-2", "status")


@pytest.mark.parametrize("answers_after", [30, None])
def test_the_command_line_flags_set_the_cut_the_wait_and_the_force(
    monkeypatch, capsys, tmp_path, answers_after
):
    """The flags of `node power-cycle` reach the cut; only plug, pairing and clock are replaced."""
    clock = SimpleNamespace(now=0.0, slept=[])

    def sleep(seconds):
        clock.slept.append(seconds)
        clock.now += seconds

    monkeypatch.setattr(
        node_power_cycle, "time", SimpleNamespace(sleep=sleep, monotonic=lambda: clock.now)
    )
    plug, cut_at = FakePlug(2), []

    def get(cls, url):
        if "on=false" in url:
            cut_at.append(clock.now)
        return plug(url)

    def answers(name):
        """The node answers until its power is cut, then again `answers_after` seconds later."""
        if not cut_at:
            return True
        return answers_after is not None and clock.now >= cut_at[0] + 7 + answers_after

    _paired(monkeypatch, answers)
    monkeypatch.setattr(NodeShellyPlug, "_get", classmethod(get))
    NodePowerSettings.set_plug("p1", "p1.local")
    NodePowerSettings.set_node("house-1", "p1")

    def cycle(*flags):
        arguments = ["--config", str(tmp_path / "d.toml"), "node", "power-cycle", "house-1", *flags]
        with pytest.raises(SystemExit) as ended:
            DreamferenceCLIController.run_cli(arguments)
        return ended.value.code

    assert cycle("--off-seconds", "7", "--wait-minutes", "1") == 1
    assert "use --force" in capsys.readouterr().out
    assert plug.urls == [] and clock.slept == []  # it answers: nothing is cut without --force

    code = cycle("--off-seconds", "7", "--wait-minutes", "1", "--force")
    out = capsys.readouterr().out
    assert plug.on and len(cut_at) == 1
    assert "Cutting the power for 7 s" in out
    if answers_after is None:
        assert code == 1
        assert clock.slept == [7] + [10] * 6
        assert "did not answer in 1 min" in out
    else:
        assert code == 0
        assert clock.slept == [7] + [10] * 3
        assert "house-1 answers again" in out


def test_an_interrupted_wait_still_switches_the_plug_on(monkeypatch):
    _, plug = _paired(monkeypatch, lambda name: False)

    def interrupted(seconds):
        raise KeyboardInterrupt

    monkeypatch.setattr(node_power_cycle.time, "sleep", interrupted)
    with pytest.raises(KeyboardInterrupt):
        NodePowerCycle._cut_and_restore("house-1", "p1", "house-2", 60)
    assert plug.on


@pytest.mark.skipif(not hasattr(signal, "SIGHUP"), reason="POSIX signals")
@pytest.mark.parametrize("name", ["SIGHUP", "SIGTERM"])
def test_a_dropped_session_during_the_wait_still_switches_the_plug_on(tmp_path, name):
    # In a child: without the fix the signal ends the process.
    code = """
import os, signal, sys, time
from pathlib import Path
from dreamference.node import NodePowerCycle, node_power_cycle

log = Path(sys.argv[1])

def plug(cls, node, plug, via, action):
    with log.open("a") as handle:
        handle.write(action + "\\n")
    return {"on": action != "off"}

NodePowerCycle._plug = classmethod(plug)
node_power_cycle.time.sleep = lambda seconds: os.kill(os.getpid(), getattr(signal, sys.argv[2]))
NodePowerCycle._cut_and_restore("house-1", "p1", None, 60)
"""
    log = tmp_path / "plug.log"
    subprocess.run([sys.executable, "-c", code, str(log), name], check=False, timeout=60)
    assert log.read_text().split() == ["status", "off", "on"]


def test_a_node_cannot_be_the_way_to_its_own_plug():
    refused = NodePowerSettings.set_node("house-1", "p1", "house-1")
    assert refused and "house-1" not in NodePowerSettings.load()["nodes"]


def test_a_saved_way_through_the_node_itself_cuts_nothing(monkeypatch, capsys):
    # An earlier version saved `--via <the node>`: off would go through, on never could.
    sent, plug = _paired(monkeypatch, lambda name: False)
    NodePowerSettings._save({"plugs": {}, "nodes": {"house-1": {"plug": "p1", "via": "house-1"}}})
    assert NodePowerCycle.cycle("house-1", force=True, wait_minutes=0) == 1
    assert plug.on and sent == []
    assert "cannot switch its own plug" in capsys.readouterr().out


@pytest.mark.skipif(os.name != "posix", reason="POSIX signals")
def test_a_second_ctrl_c_does_not_stop_the_restore(tmp_path):
    # In a child, so that a signal the code does not hold cannot end the test run.
    code = """
import os, signal, sys
from pathlib import Path
from dreamference.node import NodePowerCycle, node_power_cycle

log = Path(sys.argv[1])
signal.signal(signal.SIGINT, signal.default_int_handler)

def plug(cls, node, plug, via, action):
    if action == "on":
        os.kill(os.getpid(), signal.SIGINT)
    with log.open("a") as handle:
        handle.write(action + "\\n")
    return {"on": action != "off"}

def interrupted(seconds):
    os.kill(os.getpid(), signal.SIGINT)

NodePowerCycle._plug = classmethod(plug)
node_power_cycle.time.sleep = interrupted
try:
    NodePowerCycle._cut_and_restore("house-1", "p1", None, 60)
except KeyboardInterrupt:
    pass
if signal.getsignal(signal.SIGINT) is signal.default_int_handler:
    with log.open("a") as handle:
        handle.write("handler-back\\n")
"""
    log = tmp_path / "plug.log"
    subprocess.run([sys.executable, "-c", code, str(log)], check=False, timeout=60)
    assert log.read_text().split() == ["status", "off", "on", "handler-back"]


def test_a_second_power_cycle_of_the_same_plug_is_refused_while_one_runs(monkeypatch, capsys):
    sent, plug = _paired(monkeypatch, lambda name: False)
    second = []

    def meanwhile(seconds):
        if not second:
            second.append(None)
            second[0] = NodePowerCycle._cut_and_restore("house-1", "p1", "house-2", 60)

    monkeypatch.setattr(node_power_cycle.time, "sleep", meanwhile)
    assert NodePowerCycle._cut_and_restore("house-1", "p1", "house-2", 60) is True
    assert second == [False] and plug.on
    assert [request for _, request in sent].count("power-plug p1 off") == 1
    assert "already being power-cycled" in capsys.readouterr().out


def _with_aliases(monkeypatch):
    """`_paired`, where each node also answers to its id."""
    sent, plug = _paired(monkeypatch, lambda name: False)
    real = NodePairing.find
    monkeypatch.setattr(
        NodePairing,
        "find",
        classmethod(
            lambda cls, name, browse=True: real(
                {"n1": "house-1", "n2": "house-2"}.get(name, name), browse=browse
            )
        ),
    )
    return sent, plug


def test_the_node_under_another_name_cannot_be_the_way_to_its_own_plug(monkeypatch, capsys):
    sent, plug = _with_aliases(monkeypatch)
    assert "its own plug" in (NodePowerSettings.set_node("house-1", "p1", via="n1") or "")
    NodePowerSettings._save({"plugs": {}, "nodes": {"house-1": {"plug": "p1", "via": "n1"}}})
    assert NodePowerCycle.cycle("house-1", force=True, wait_minutes=0) == 1
    assert plug.on and sent == []
    assert "cannot switch its own plug" in capsys.readouterr().out


@pytest.mark.parametrize(
    ("first", "second"),
    [
        (("p1", "house-2"), ("p1", "n2")),
        (("p1", None), ("p2", None)),
        (("p1", None), ("no-channel", None)),
        (("p1", None), ("house-plug", "house-2")),
        (("house-plug", "house-2"), ("same-plug", "house-2")),
    ],
    ids=["neighbour-by-id", "local-alias", "channel-left-out", "direct-and-via", "neighbour-alias"],
)
def test_one_relay_under_two_spellings_is_cycled_once(monkeypatch, first, second):
    _with_aliases(monkeypatch)
    relay = {"kind": "shelly", "host": "plug.lan", "channel": 0, "generation": 2}
    older = {key: value for key, value in relay.items() if key != "channel"}
    plugs = {"p1": relay, "p2": relay, "no-channel": older}
    NodePowerSettings._save({"plugs": plugs, "nodes": {}})
    state = {"on": True}
    offs: list = []
    nested: list = []

    def switch(cls, node, plug, via, action):
        if action != "status":
            state["on"] = action == "on"
        if action == "off":
            offs.append(plug)
        return dict(state)

    def meanwhile(seconds):
        if not nested:
            nested.append(None)
            nested[0] = NodePowerCycle._cut_and_restore("house-1", *second, 60)

    monkeypatch.setattr(NodePowerCycle, "_plug", classmethod(switch))
    monkeypatch.setattr(node_power_cycle.time, "sleep", meanwhile)
    assert NodePowerCycle._cut_and_restore("house-1", *first, 60) is True
    assert nested == [False] and len(offs) == 1 and state["on"]
