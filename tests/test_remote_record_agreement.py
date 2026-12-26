# ruff: noqa: F401, F811 - the fixtures of two other test files
"""remote.json and hooks.json judged together, the names earlier versions wrote, and the provider's listing.

The real commands run against the stand-ins of test_remote_hooks.py and test_remote_record_table.py
(trackers #3904, #3974, #4144, #4253, #4256).
"""

import copy
import json

import pytest

from dreamference.remote import (
    RemoteAccess,
    RemoteHooks,
    RemotePublicCertificate,
    RemoteSettings,
)
from dreamference.remote.remote_public_record import RemotePublicRecord
from dreamference.remote.remote_public_route_record import PublicRouteRecord
from tests.test_remote_hooks import (
    BOX,
    HOOKS,
    RELAY,
    removals,
    setup_world,
    world,
)
from tests.test_remote_record_table import (
    COMMANDS,
    GO_ON,
    PAGE,
    RECORD,
    SOUND,
    SWITCH,
    node,
)

OTHER = "other.example.org"
JOURNAL = {"name": HOOKS, "marker": "m", "active": True, "removed": {}}
PLAIN = {k: v for k, v in SOUND[RECORD].items() if not k.startswith("hooks_")}
NAMED = {**PLAIN, "hooks_name": HOOKS, "hooks_cleanup": JOURNAL}
OFF = {"enabled": False}
ON = {"enabled": True, "name": HOOKS, "port": 3110}


def _files(record, switch):
    for file, value in ((RECORD, record), (SWITCH, switch)):
        RemoteSettings.path(file).unlink(missing_ok=True)
        if value is not None:
            text = value if isinstance(value, str) else json.dumps(value)
            RemoteSettings.write_private(file, text)


def _bytes():
    paths = {file: RemoteSettings.path(file) for file in (RECORD, SWITCH)}
    return {file: p.read_bytes() if p.exists() else None for file, p in paths.items()}


def _now():
    return json.loads(RemoteSettings.path(RECORD).read_text(encoding="utf-8"))


def _switch():
    return json.loads(RemoteSettings.path(SWITCH).read_text(encoding="utf-8"))


@pytest.fixture
def calls(monkeypatch):
    """Every request that would change something at the DNS provider."""
    seen, answer = [], RemotePublicCertificate._cloudflare.__func__

    def cloudflare(cls, method, path, body=None):
        if method != "GET":
            seen.append(f"{method} {path}")
        return answer(cls, method, path, body)

    monkeypatch.setattr(RemotePublicCertificate, "_cloudflare", classmethod(cloudflare))
    return seen


# -- the two files together ---------------------------------------------------------------------------

DISAGREE = {
    "switch-alone": (PLAIN, ON),
    "no-record": (None, ON),
    "no-record-off": (None, OFF),
    "two-names": (NAMED, {**ON, "name": OTHER}),
    "not-yet-active": ({**NAMED, "hooks_cleanup": {**JOURNAL, "active": False}}, ON),
    "staging-journal": ({**PLAIN, "hooks_cleanup": {**JOURNAL, "active": False}}, ON),
    "record-alone": (NAMED, None),
    "name-alone": ({**PLAIN, "hooks_name": HOOKS}, None),
}


@pytest.mark.parametrize("case", DISAGREE)
@pytest.mark.parametrize("command", COMMANDS)
def test_no_command_goes_on_when_the_two_files_disagree(node, calls, capsys, case, command):
    _files(*DISAGREE[case])
    RemotePublicRecord.write(PublicRouteRecord(BOX, PAGE))
    before = _bytes()
    assert COMMANDS[command]() == 1
    out = capsys.readouterr().out
    assert "❌" in out and "remote hooks off" in out and "hooks: off" not in out
    assert _bytes() == before and node.boxes == {} and node.removals == []
    if command not in GO_ON:
        assert "✅" not in out and node.done == [] and calls == []
        assert [e for e in node.events if not e.startswith("lego")] == []


@pytest.mark.parametrize("case", DISAGREE)
def test_the_summary_names_the_disagreement(node, case):
    _files(*DISAGREE[case])
    facts = RemoteAccess.summary()
    assert facts["set_up"] is True and "remote hooks off" in facts["problem"]


AGREE = {
    "neither-file": (None, None),
    "never-on": (PLAIN, None),
    "both-off": (PLAIN, OFF),
    "staging": (
        {**PLAIN, "hooks_cleanup": {k: v for k, v in JOURNAL.items() if k != "active"}},
        None,
    ),
}


@pytest.mark.parametrize("case", AGREE)
def test_status_says_off_for_files_that_agree_on_it(node, capsys, case):
    _files(*AGREE[case])
    before = _bytes()
    assert RemoteHooks.status() == 0 and "hooks: off" in capsys.readouterr().out
    assert _bytes() == before
    assert RemoteHooks.off() == 0
    if case != "staging":
        assert _bytes() == before and node.events == [], "nothing to close, nothing written"


def test_a_name_that_was_closed_in_part_is_still_called_closed(node, capsys):
    _files({**NAMED, "hooks_cleanup": {**JOURNAL, "active": False}}, OFF)
    assert RemoteHooks.status() == 1 and "hooks: closed" in capsys.readouterr().out


# -- hooks off ----------------------------------------------------------------------------------------


@pytest.mark.parametrize("case", [c for c in DISAGREE if DISAGREE[c][0] is not None])
def test_off_brings_the_two_files_back_to_one_answer(node, capsys, case):
    _files(*DISAGREE[case])
    assert RemoteHooks.off() == 0, capsys.readouterr().out
    assert not {"hooks_name", "hooks_cleanup"} & set(_now()) and _switch() == OFF
    assert RemoteHooks.confirmed_closed() and RemoteHooks.status() == 0
    if case != "staging-journal":
        assert b"use_backend hooks" not in node.boxes["the-box"]["haproxy.cfg"]
        assert node.unit_hooks[-1] is False


def test_off_closes_this_machine_before_it_asks_the_box(node):
    for case in ("switch-alone", "two-names", "not-yet-active"):
        _files(*DISAGREE[case])
        node.events.clear()
        assert RemoteHooks.off() == 0
        assert node.events.index("restart-chat") < node.events.index("box:upload"), case


@pytest.mark.parametrize("record", [None, "{", '{"dns_name": ["x"]}'], ids=["absent", "cut", "odd"])
@pytest.mark.parametrize("switch", [ON, OFF, "{"], ids=["on", "off", "cut"])
def test_off_without_a_usable_record_closes_what_is_here_and_says_the_rest(
    node,
    calls,
    capsys,
    record,
    switch,
):
    _files(record, switch)
    before = _bytes()[RECORD]
    for _ in range(2):  # repeated, it is no more confirmed than before
        assert RemoteHooks.off() == 1
        out = capsys.readouterr().out
        assert RECORD in out and "the box" in out and "✅" not in out
        assert _switch()["enabled"] is False and _bytes()[RECORD] == before
        assert node.boxes == {} and calls == []
    assert RemoteHooks.status() == 1 and "hooks: off" not in capsys.readouterr().out


def test_off_names_the_name_that_only_the_switch_had(node, capsys):
    _files(None, ON)
    assert RemoteHooks.off() == 1 and HOOKS in capsys.readouterr().out


@pytest.mark.parametrize("case", ["switch-alone", "two-names"])
def test_off_is_not_done_while_the_switchs_name_has_dns_records(node, calls, capsys, case):
    """Only read: nothing proves that they are ragon's. Repeated, it does not forget them."""
    _files(*DISAGREE[case])
    name = DISAGREE[case][1]["name"]
    node.add({"type": "A", "name": name, "content": "192.0.2.50"})
    for _ in range(2):
        assert RemoteHooks.off() == 1
        out = capsys.readouterr().out
        assert name in out and "192.0.2.50" in out
        assert _switch()["enabled"] is False and calls == []
        assert RemoteHooks.status() == 1 and "hooks: off" not in capsys.readouterr().out
    node.records = [r for r in node.records if r["name"] != name]
    assert RemoteHooks.off() == 0 and RemoteHooks.confirmed_closed()


@pytest.mark.parametrize(
    "switch", [ON, '{"enabled": true, "name": NaN}'], ids=["named", "nameless"]
)
def test_off_is_repeated_until_the_box_confirms(node, capsys, switch):
    _files(PLAIN, switch)
    node.fail.add("box")
    for _ in range(2):
        assert RemoteHooks.off() == 1
        assert _switch()["enabled"] is not True and RemoteHooks.status() == 1
        assert "hooks: off" not in capsys.readouterr().out
    node.fail.clear()
    assert RemoteHooks.off() == 0 and _switch() == OFF and RemoteHooks.status() == 0


@pytest.mark.parametrize("case", ["switch-alone", "two-names", "no-record"])
def test_off_says_when_the_listener_could_not_be_switched_off(node, monkeypatch, capsys, case):
    _files(*DISAGREE[case])
    write = RemoteSettings.write_private.__func__

    def full(cls, name, text):
        if name == SWITCH:
            raise OSError(28, "No space left on device")
        return write(cls, name, text)

    monkeypatch.setattr(RemoteSettings, "write_private", classmethod(full))
    assert RemoteHooks.off() == 1
    out = capsys.readouterr().out
    assert "listener" in out and "✅" not in out
    if case != "no-record":
        assert b"use_backend hooks" not in node.boxes["the-box"]["haproxy.cfg"]


@pytest.mark.parametrize("name", [BOX, RELAY])
def test_off_deletes_nothing_by_a_name_that_is_the_boxs_or_the_relays(node, calls, name):
    _files(PLAIN, {**ON, "name": name})
    files = [p for p in RemotePublicCertificate.files(name) if p.exists()]
    listed = copy.deepcopy(node.records)
    assert files and RemoteHooks.off() == 0
    assert calls == [] and node.records == listed and all(p.exists() for p in files)
    assert "hooks_name" not in _now() and _switch() == OFF


# -- what earlier versions wrote ----------------------------------------------------------------------

LABEL = "ragon-0123456789ab"
# Each is a form that the setup, `hooks on` or `certificate relay` of 0.9.11 and 0.9.11.1 could write.
RELEASED = {
    "default": {},
    "older-prefix": {"overlay_name": "mightling-0123456789ab.netbird.selfhosted"},
    "all-number-label": {"overlay_name": f"{LABEL}.overlay.123", "overlay_domain": "overlay.123"},
    "one-number": {"overlay_name": f"{LABEL}.7", "overlay_domain": "7"},
    "one-label-domain": {"overlay_name": f"{LABEL}.lan", "overlay_domain": "lan"},
    "pending": {
        "overlay_name": f"{LABEL}.overlay.123",
        "overlay_domain": "overlay.123",
        "node_peer": False,
        "peer_check_pending": True,
    },
    "scope-is-the-box": {"ca_scope": BOX},
    "one-label-scope": {"ca_scope": "org"},
    "ssh-with-a-user": {"ssh": "admin@the-box"},
    "staging-journal": {"hooks_cleanup": {"name": HOOKS, "marker": "m", "removed": {}}},
    "staging-journal-number": {
        "hooks_cleanup": {"name": "hooks.example.123", "marker": "m", "removed": {}}
    },
    "staging-journal-all-numbers": {
        "hooks_cleanup": {"name": "1.2.3", "marker": "m", "removed": {}}
    },
    "staging-journal-address": {
        "hooks_cleanup": {"name": "192.0.2.7", "marker": "m", "removed": {}}
    },
}
MANAGE = {
    "status": RemoteAccess.status,
    "peers": RemoteAccess.peers,
    "revoke": lambda: RemoteAccess.revoke("laptop"),
    "hooks status": RemoteHooks.status,
    "hooks off": RemoteHooks.off,
    "remove": lambda: RemoteAccess.remove(yes=True),
}


@pytest.mark.parametrize("form", RELEASED)
@pytest.mark.parametrize("command", MANAGE)
def test_an_update_locks_nobody_out(node, calls, capsys, form, command):
    record = {**PLAIN, **RELEASED[form]}
    if command == "status":  # the relay's own certificate is not what this is about
        record = {k: v for k, v in record.items() if not k.startswith("relay_")}
    _files(record, None)
    code = MANAGE[command]()
    out = capsys.readouterr().out
    assert code == 0, out
    assert "malformed" not in out and "cannot be read" not in out and calls == []
    kept = {k: v for k, v in record.items() if not k.startswith("hooks_")}
    assert {k: v for k, v in _now().items() if not k.startswith("hooks_")} == kept
    if command in ("hooks off", "remove"):
        assert "hooks_cleanup" not in _now()


@pytest.mark.parametrize("command", MANAGE)
def test_an_update_locks_nobody_out_of_an_open_name(node, capsys, command):
    """The two files exactly as the `hooks on` of 0.9.11 and 0.9.11.1 left them."""
    journal = {"name": HOOKS, "marker": "0" * 32, "removed": {}, "active": True}
    record = {**PLAIN, "hooks_name": HOOKS, "hooks_cleanup": journal}
    if command == "status":  # the relay's own certificate is not what this is about
        record = {k: v for k, v in record.items() if not k.startswith("relay_")}
    _files(record, {"enabled": True, "name": HOOKS, "port": 3110})
    code = MANAGE[command]()
    out = capsys.readouterr().out
    assert "malformed" not in out and "may be open" not in out
    if command == "hooks status":  # exit 1: these stand-ins serve no certificate for the name
        assert f"hooks: on, {HOOKS}" in out
    else:
        assert code == 0, out
    if command in ("hooks off", "remove"):
        assert _switch() == OFF and "hooks_name" not in _now()
    else:
        assert _now() == record


def test_a_setup_rerun_keeps_a_released_overlay_name(node, monkeypatch):
    form = RELEASED["all-number-label"]
    monkeypatch.setattr(
        RemoteAccess,
        "_poll_peer_inventory",
        classmethod(lambda cls, *a: (form["overlay_name"], False)),
    )
    _files({**PLAIN, **form}, None)
    assert RemoteAccess.setup(BOX, yes=True) == 0
    assert {key: _now()[key] for key in form} == form


def test_a_public_name_still_never_ends_in_a_number(node, calls):
    _files(PLAIN, None)
    before = _bytes()
    assert RemoteAccess.setup("remote.example.123", yes=True) == 2
    assert RemoteHooks.on("hooks.example.123") == 1
    assert RemoteAccess.certificate_relay(name="relay.example.123") == 2
    assert _bytes() == before and calls == [] and node.events == []


def test_a_relay_that_took_the_hooks_name_can_be_undone(node, calls, capsys):
    """0.9.11 let `certificate relay --name` take it: the relay goes back first, then the name."""
    record = {**NAMED, "relay_name": HOOKS}
    _files(record, ON)
    for path in RemotePublicCertificate.files(HOOKS):
        path.write_text("leaf", encoding="utf-8")
    node.add({"type": "A", "name": HOOKS, "content": "192.0.2.7", "comment": "m"})
    assert RemoteHooks.off() == 1
    assert "certificate relay-off" in capsys.readouterr().out
    assert calls == [] and all(p.exists() for p in RemotePublicCertificate.files(HOOKS))
    assert _switch()["enabled"] is False
    assert b"use_backend hooks" not in node.boxes["the-box"]["haproxy.cfg"]
    assert RemoteAccess.remove(yes=True) == 1 and node.removals == []
    assert "certificate relay-off" in capsys.readouterr().out
    assert RemoteAccess.revoke("laptop") == 1 and "delete_peer" in node.done
    assert RemoteAccess.certificate_relay_off() == 0 and "relay_name" not in _now()
    assert RemoteHooks.off() == 0 and [r for r in node.records if r["name"] == HOOKS] == []


# -- the provider's listing ---------------------------------------------------------------------------

UNREADABLE = {
    "no-data": {"data": None},
    "text": {"data": "0 issue x"},
    "empty": {"data": {}},
    "no-flags": {"data": {"tag": "issue", "value": "x"}},
    "odd-flags": {"data": {"flags": 1.5, "tag": "issue", "value": "x"}},
    "no-tag": {"data": {"flags": 0, "value": "x"}},
    "no-value": {"data": {"flags": 0, "tag": "issue"}},
    "no-id": {"id": None},
    "another-type": {"type": "TXT"},
    "another-name": {"name": OTHER},
}
SOUND_CAA = {"type": "CAA", "data": {"flags": 0, "tag": "issue", "value": "ca.example.net"}}
ISSUE = {
    "issue": (RemoteAccess.certificate_issue, BOX),
    "issue --staging": (lambda: RemoteAccess.certificate_issue(staging=True), BOX),
    "relay": (RemoteAccess.certificate_relay, RELAY),
    "hooks on": (RemoteHooks.on, HOOKS),
}


def _list(monkeypatch, name, kind, records, total=None):
    """The provider's answer for one name and type; every other request goes to the stand-in."""
    answer = RemotePublicCertificate._cloudflare.__func__

    def cloudflare(cls, method, path, body=None):
        if method == "GET" and f"type={kind}&name={name}" in path:
            info = {} if total is None else {"result_info": {"total_count": total}}
            return 200, {"result": records, **info}
        return answer(cls, method, path, body)

    monkeypatch.setattr(RemotePublicCertificate, "_cloudflare", classmethod(cloudflare))


def _stops_with_nothing_changed(node, calls, run):
    record = _bytes()[RECORD]
    code = run()
    assert code == 1 and calls == []
    assert [e for e in node.events if e.startswith("lego:run")] == [] and node.boxes == {}
    kept = {k: v for k, v in _now().items() if k != "hooks_cleanup"}
    assert kept == json.loads(record)


@pytest.mark.parametrize("shape", UNREADABLE)
@pytest.mark.parametrize("command", ISSUE)
def test_a_listed_caa_record_that_cannot_be_read_ends_it_before_any_change(
    node,
    calls,
    monkeypatch,
    command,
    shape,
):
    run, name = ISSUE[command]
    _files(PLAIN, None)
    odd = {"id": "x1", "name": name, **SOUND_CAA, **UNREADABLE[shape]}
    _list(monkeypatch, name, "CAA", [{"id": "x0", "name": name, **SOUND_CAA}, odd])
    _stops_with_nothing_changed(node, calls, run)


@pytest.mark.parametrize("command", ISSUE)
@pytest.mark.parametrize("listed", [["x"], [None]], ids=["text", "null"])
def test_a_listed_entry_that_is_no_record_ends_it(node, calls, monkeypatch, command, listed):
    run, name = ISSUE[command]
    _files(PLAIN, None)
    _list(monkeypatch, name, "CAA", listed)
    _stops_with_nothing_changed(node, calls, run)


@pytest.mark.parametrize("command", ISSUE)
def test_a_listing_that_is_not_whole_ends_it(node, calls, monkeypatch, command):
    run, name = ISSUE[command]
    _files(PLAIN, None)
    _list(monkeypatch, name, "CAA", [{"id": "x0", "name": name, **SOUND_CAA}], total=2)
    _stops_with_nothing_changed(node, calls, run)


@pytest.mark.parametrize("command", ["relay", "hooks on"])
@pytest.mark.parametrize("kind", ["A", "AAAA"])
@pytest.mark.parametrize(
    "content", [None, 7, "", "example.net"], ids=["null", "7", "empty", "name"]
)
def test_a_listed_address_that_cannot_be_read_ends_it(
    node,
    calls,
    monkeypatch,
    command,
    kind,
    content,
):
    """The second kind is read before the first one is changed."""
    run, name = ISSUE[command]
    _files(PLAIN, None)
    _list(monkeypatch, name, kind, [{"id": "x", "type": kind, "name": name, "content": content}])
    _stops_with_nothing_changed(node, calls, run)


@pytest.mark.parametrize("command", ["issue", "relay"])
def test_a_foreign_record_that_can_be_read_is_still_replaced(node, calls, command):
    run, name = ISSUE[command]
    _files(PLAIN, None)
    node.add({"name": name, **SOUND_CAA})
    assert run() == 0
    values = [r["data"]["value"] for r in node.records if r["name"] == name and r["type"] == "CAA"]
    assert len(values) == 2 and "ca.example.net" not in values
    assert any(call.startswith("DELETE") for call in calls)
