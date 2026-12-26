"""Every field of remote.json, its hooks journal and hooks.json, malformed in every way, against every command.

The table below is written down apart from the product's own schema and compared with it, so that a
field, a command or a kind of DNS record that is added without a rule here turns a test red (trackers
#3904, #3974, #4144). Nothing touches a network, a real box or the machine's units.
"""

import ast
import copy
import importlib
import ipaddress
import json
from pathlib import Path

import pytest

import dreamference
from dreamference.admin.runner import AdminRunner
from dreamference.remote import (
    RemoteAccess,
    RemoteBox,
    RemoteHooks,
    RemotePublicCertificate,
    RemoteSettings,
    RemoteTunnel,
)
from dreamference.remote.remote_box import VERIFIED
from dreamference.remote.remote_certificate_authority import RemoteCertificateAuthority
from dreamference.remote.remote_control_plane import RemoteControlPlane
from dreamference.remote.remote_enrolment import RemoteEnrolment
from dreamference.remote.remote_public_record import RemotePublicRecord
from dreamference.remote.remote_public_route_record import PublicRouteRecord
from dreamference.remote.remote_public_setup import RemotePublicSetup
from dreamference.remote.remote_record_error import RemoteRecordError
from dreamference.remote.remote_relay_certificate import RemoteRelayCertificate
from tests.test_remote_hooks import (  # noqa: F401 - fixtures
    BOX,
    HOOKS,
    OTHER_BOX,
    RELAY,
    removals,
    setup_world,
    world,
)

RECORD, SWITCH = "remote.json", "hooks.json"
PAGE = "www.example.org"
OVERLAY = "ragon-0123456789ab.netbird.selfhosted"
COMMON = {"name": HOOKS, "ttl": 300, "proxied": False, "comment": "old", "tags": ["a:b"]}
# What `hooks on` saves of each kind of DNS record before it deletes it.
SAVED = {
    "a": {**COMMON, "type": "A", "content": "192.0.2.99", "settings": {"ipv4_only": True}},
    "aaaa": {**COMMON, "type": "AAAA", "content": "2001:db8::99", "settings": {}},
    "caa": {
        **COMMON,
        "type": "CAA",
        "data": {"flags": 0, "tag": "issue", "value": "example.org"},
        "settings": {},
    },
}
SOUND = {
    RECORD: {
        "dns_name": BOX,
        "ssh": "the-box",
        "overlay_name": OVERLAY,
        "overlay_domain": "netbird.selfhosted",
        "ca_scope": "example.org",
        "netbird_version": "0.80.0",
        "set_up": "2026-12-26T06:00:00+0000",
        "node_peer": True,
        "peer_check_pending": False,
        "box_only": False,
        "public_certificate": False,
        "relay_name": RELAY,
        "relay_pushed": "leaf",  # what the stand-in for lego writes: it is current
        "hooks_name": HOOKS,
        "hooks_cleanup": {"name": HOOKS, "marker": "m", "active": True, "removed": SAVED},
    },
    SWITCH: {"enabled": True, "name": HOOKS, "port": 3110},
}

# -- the table ----------------------------------------------------------------------------------------

# One value of every JSON type, and the usual stand-ins for "nothing".
VALUES = {
    "null": None,
    "false": False,
    "true": True,
    "zero": 0,
    "a-number": 7,
    "below-zero": -1,
    "a-fraction": 1.5,
    "a-whole-fraction": 300.0,
    "empty-text": "",
    "blank-text": " ",
    "text": "odd text",
    "an-empty-list": [],
    "a-list": [HOOKS],
    "an-empty-object": {},
    "an-object": {"odd": 1},
}
NOT_NAMES = {
    "a-pattern": "*.example.org",
    "a-path": "../../x.example.org",
    "an-option": "-x.example.org",
    "an-address": "192.0.2.7",
    "a-line-break": f"{BOX}\n",
}
SHORT = {"one-label": "hooks"}
# Of each kind of value: which of VALUES are sound, and the right type with a wrong value.
KINDS = {
    "name": (set(), NOT_NAMES),
    "box": (set(), {**NOT_NAMES, **SHORT}),
    "own-name": (set(), {**NOT_NAMES, **SHORT, "two-labels": "example.org"}),
    "hooks": (
        set(),
        {**NOT_NAMES, **SHORT, "two-labels": "example.org", "the-box": BOX, "the-relay": RELAY},
    ),
    # An address too: `hooks on --staging` of earlier versions wrote its journal before it checked it.
    "journal": (
        set(),
        {k: v for k, v in NOT_NAMES.items() if k != "an-address"}
        | {**SHORT, "two-labels": "example.org", "the-box": BOX, "the-relay": RELAY},
    ),
    "saved-name": (set(), {"another-name": "other.example.org"}),
    "ssh": (set(), {"an-option": "-oProxyCommand=x", "an-address": "root@192.0.2.7"}),
    "text": ({"text"}, {}),
    "flag": ({"false", "true"}, {}),
    "type": (set(), {"never-displaced": "TXT", "lower-case": "a"}),
    "ipv4": (set(), {"another-family": "2001:db8::1", "too-short": "192.0.2"}),
    "ipv6": (set(), {"another-family": "192.0.2.7", "too-short": "2001:db8"}),
    "ttl": ({"a-number"}, {"too-long": 86401}),
    "flags": ({"zero", "a-number"}, {"too-high": 256}),
    "tag": (set(), {"a-dash": "is-sue"}),
    "caa-value": ({"text"}, {}),
    "note": ({"null", "empty-text", "blank-text", "text"}, {}),
    "tags": ({"null", "an-empty-list", "a-list"}, {"of-numbers": [1]}),
    "settings": ({"null", "an-empty-object", "an-object"}, {}),
    "object": (set(), {}),
    "removed": ({"an-empty-object"}, {"without-an-id": {"": SAVED["a"]}}),
    "port": (set(), {"privileged": 443, "too-high": 65536}),
}
COMMON_FIELDS = {
    "name": ("saved-name", True),
    "ttl": ("ttl", False),
    "proxied": ("flag", False),
    "comment": ("note", False),
    "tags": ("tags", False),
    "settings": ("settings", False),
}


def _saved(kind, **own):
    fields = {"type": ("type", True), **own, **COMMON_FIELDS}
    return {f"hooks_cleanup.removed.{kind}.{name}": rule for name, rule in fields.items()}


# Every field: its kind of value, and whether the record is malformed without it.
FIELDS = {
    RECORD: {
        "dns_name": ("box", True),
        "ssh": ("ssh", False),
        "overlay_name": ("name", False),
        "overlay_domain": ("name", False),
        "ca_scope": ("name", False),
        "netbird_version": ("text", False),
        "set_up": ("text", False),
        "node_peer": ("flag", False),
        "peer_check_pending": ("flag", False),
        "box_only": ("flag", False),
        "public_certificate": ("flag", False),
        "relay_name": ("own-name", False),
        "relay_pushed": ("text", False),
        "hooks_name": ("hooks", False),
        "hooks_cleanup": ("object", False),
        "hooks_cleanup.name": ("journal", True),
        "hooks_cleanup.marker": ("text", True),
        "hooks_cleanup.active": ("flag", False),
        "hooks_cleanup.removed": ("removed", True),
        "hooks_cleanup.removed.a": ("object", False),
        "hooks_cleanup.removed.aaaa": ("object", False),
        "hooks_cleanup.removed.caa": ("object", False),
        **_saved("a", content=("ipv4", True)),
        **_saved("aaaa", content=("ipv6", True)),
        **_saved("caa", data=("object", True)),
        "hooks_cleanup.removed.caa.data.flags": ("flags", True),
        "hooks_cleanup.removed.caa.data.tag": ("tag", True),
        "hooks_cleanup.removed.caa.data.value": ("caa-value", True),
    },
    SWITCH: {"enabled": ("flag", True), "name": ("own-name", True), "port": ("port", True)},
}
# No field of a saved record that `off` could not give back, and none of another kind's.
FOREIGN = {
    "hooks_cleanup.removed.a.data": SAVED["caa"]["data"],
    "hooks_cleanup.removed.aaaa.data": {},
    "hooks_cleanup.removed.caa.content": "0 issue example.org",
    "hooks_cleanup.removed.a.priority": 10,
    "hooks_cleanup.removed.caa.data.critical": True,
}
NONSTANDARD = {
    "nan": "NaN",
    "infinity": "Infinity",
    "minus-infinity": "-Infinity",
    "too-large": "1e999",
    "too-small": "-1e999",
}
MISSING = object()
HOLE = "@@hole@@"


def _put(file, path, value):
    """The sound file with one field set, or taken out when `MISSING`."""
    record = copy.deepcopy(SOUND[file])
    *way, last = path.split(".")
    at = record
    for step in way:
        at = at[step]
    if value is MISSING:
        del at[last]
    else:
        at[last] = value
    return record


def _malformations():
    """(file, field, text) by a readable id: absent, null, wrong type, wrong value, odd number."""
    found = {}
    for file, fields in FIELDS.items():
        for path, (kind, needed) in fields.items():
            sound, wrong = KINDS[kind]
            values = {k: v for k, v in VALUES.items() if k not in sound} | wrong
            if needed:
                values["absent"] = MISSING
            for label, value in values.items():
                found[f"{file}:{path}:{label}"] = (file, path, json.dumps(_put(file, path, value)))
            for label, token in NONSTANDARD.items():
                text = json.dumps(_put(file, path, HOLE)).replace(f'"{HOLE}"', token)
                found[f"{file}:{path}:{label}"] = (file, None, text)
        whole = json.dumps(SOUND[file])
        for label, token in NONSTANDARD.items():
            text = whole[:-1] + f', "of_a_later_version": [{token}]}}'
            found[f"{file}:unknown:{label}"] = (file, None, text)
        first = next(iter(SOUND[file]))
        text = whole[:-1] + f', "{first}": {json.dumps(SOUND[file][first])}}}'
        found[f"{file}:{first}:twice"] = (file, None, text)
    for path, value in FOREIGN.items():
        found[f"{RECORD}:{path}:foreign"] = (RECORD, path, json.dumps(_put(RECORD, path, value)))
    return found


MALFORMED = _malformations()
OF_HOOKS = [
    case
    for case, (file, path, _) in MALFORMED.items()
    if file == SWITCH or (path or "").startswith("hooks_")
]
SOUND_VALUES = {
    f"{file}:{path}:{label}": (file, path, value)
    for file, fields in FIELDS.items()
    for path, (kind, needed) in fields.items()
    for label, value in (
        {k: v for k, v in VALUES.items() if k in KINDS[kind][0]}
        | ({} if needed else {"absent": MISSING})
    ).items()
}

# -- every command ------------------------------------------------------------------------------------

SAID = {  # by the function that says a record it cannot use
    "RemoteHooks.on": RemoteHooks.on,
    "RemoteHooks.status": RemoteHooks.status,
    "RemoteAccess.setup": lambda: RemoteAccess.setup(BOX, yes=True),
    "RemoteAccess.status": RemoteAccess.status,
    "RemoteAccess.certificate_issue": RemoteAccess.certificate_issue,
    "RemoteAccess.certificate_renew": RemoteAccess.certificate_renew,
    "RemoteAccess.certificate_relay": RemoteAccess.certificate_relay,
    "RemoteAccess.certificate_relay_off": RemoteAccess.certificate_relay_off,
    "RemoteAccess.certificate_off": RemoteAccess.certificate_off,
    "RemoteAccess.peers": RemoteAccess.peers,
    "RemoteAccess.revoke": lambda: RemoteAccess.revoke("laptop"),
    "RemoteAccess.code": RemoteAccess.code,
    "RemoteAccess.bundle_file": lambda: RemoteAccess.bundle_file("~/bundle.json"),
    "RemoteAccess.remove": lambda: RemoteAccess.remove(yes=True),
    "RemotePublicSetup.setup": lambda: RemotePublicSetup.setup(PAGE, yes=True),
    "RemotePublicSetup.remove": lambda: RemotePublicSetup.remove(yes=True),
}
RECOVERY = {"RemoteHooks.off": RemoteHooks.off}
COMMANDS = {
    **SAID,
    "setup --box-only": lambda: RemoteAccess.setup(BOX, yes=True, box_only=True),
    "setup of another box": lambda: RemoteAccess.setup(OTHER_BOX, yes=True),
    "hooks on --staging": lambda: RemoteHooks.on(staging=True),
    "hooks on --name": lambda: RemoteHooks.on("kakao.example.org"),
    "certificate issue --staging": lambda: RemoteAccess.certificate_issue(staging=True),
    "certificate relay --staging": lambda: RemoteAccess.certificate_relay(staging=True),
}
# These do their own work first: a laptop can be revoked, and the other certificates are renewed.
GO_ON = {"RemoteAccess.certificate_renew", "RemoteAccess.revoke"}


@pytest.fixture
def node(setup_world, removals, monkeypatch, tmp_path):  # noqa: F811
    """A node on which every command would succeed, with what each changes written down."""
    done = []
    setup_world.cert, setup_world.served = "leaf", b"leaf"

    def patch(owner, name, answer=True):
        def stand_in(cls, *args, **kwargs):
            done.append(name)
            return answer

        monkeypatch.setattr(owner, name, classmethod(stand_in))

    leaf = (tmp_path / "leaf.crt", tmp_path / "leaf.key")
    for path in (
        *leaf,
        *(RemoteSettings.path("certs", f"control-plane.{e}") for e in ("crt", "key")),
        *RemotePublicCertificate.files(RELAY),
        *RemotePublicCertificate.files(BOX),
    ):
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text("leaf", encoding="utf-8")
    for owner, name in (
        (RemotePublicCertificate, "serve"),
        (RemotePublicCertificate, "install"),
        (RemoteBox, "update_relay"),
        (RemoteControlPlane, "delete_peer"),
        (RemoteRelayCertificate, "_point_management"),
    ):
        patch(owner, name)
    patch(RemoteEnrolment, "serve", "enrolled:laptop")
    patch(RemoteAccess, "bundle", {"setup_key": "k"})
    quiet = {
        (RemotePublicCertificate, "due"): False,
        (RemotePublicCertificate, "describe"): None,
        (RemotePublicCertificate, "timer_state"): "active",
        (RemoteCertificateAuthority, "issue"): leaf,
        (RemoteBox, "_handshake"): VERIFIED,
        (RemoteBox, "unit_states"): {"haproxy": "active", "relay": "active"},
        (RemoteBox, "check_public_port"): {"own": "verified", "other": "closed"},
        (RemoteTunnel, "state"): "active",
        (RemoteControlPlane, "running"): True,
        (RemoteControlPlane, "peers"): [{"id": "p1", "name": "laptop", "dns_label": "laptop.x"}],
    }
    for (owner, name), answer in quiet.items():
        monkeypatch.setattr(owner, name, classmethod(lambda cls, *a, _=answer, **k: _))
    config = Path("~/.config/dreamference/config.toml").expanduser()
    config.parent.mkdir(parents=True, exist_ok=True)
    config.write_text("[features]\npublic_web = true\n", encoding="utf-8")
    RemoteSettings.write_private("admin-token", "t\n")
    setup_world.done, setup_world.removals = done, removals
    return setup_world


def _place(texts):
    for file, sound in SOUND.items():
        RemoteSettings.write_private(file, texts.get(file, json.dumps(sound)))


def _bytes():
    return {file: RemoteSettings.path(file).read_bytes() for file in SOUND}


@pytest.mark.parametrize("case", MALFORMED)
def test_no_command_goes_on_over_a_malformed_field(node, capsys, case):
    """Each says which field, exits 1 and writes over nothing; only `hooks off` may repair it."""
    file, path, text = MALFORMED[case]
    _place({file: text})
    RemotePublicRecord.write(PublicRouteRecord(BOX, PAGE))
    before = _bytes()
    named = f"{path}" if path else f"{file} cannot be read"
    hooks = file == SWITCH or (path or "").startswith("hooks_")
    for name, run in COMMANDS.items():
        listed = copy.deepcopy([r for r in node.records if r["name"] == HOOKS])
        others = len(node.records)
        node.done.clear()
        node.events.clear()
        capsys.readouterr()
        assert run() == 1, name
        out = capsys.readouterr().out
        assert "❌" in out and named in out, name
        assert ("remote hooks off" in out) is hooks, name
        assert _bytes() == before, f"{name} wrote over it"
        assert node.boxes == {} and node.removals == [], name
        assert [r for r in node.records if r["name"] == HOOKS] == listed, name
        if not (hooks and name in GO_ON):
            assert len(node.records) == others, name
            assert "✅" not in out and node.done == [], name
            assert [e for e in node.events if not e.startswith("lego")] == [], name
    if hooks:
        assert node.done == [], "nothing after the last command"
    facts = RemoteAccess.summary()
    assert facts["set_up"] is True and named in facts["problem"]
    for report in (AdminRunner.remote_status_report, AdminRunner.remote_peers_report):
        answer = report({})
        assert answer["ok"] is False and named in answer["summary"]


@pytest.mark.parametrize("case", OF_HOOKS)
def test_hooks_off_is_the_recovery_and_says_what_it_drops(node, capsys, case):
    """It ends with nothing about a hooks name, or says what is left and keeps the record."""
    file, path, text = MALFORMED[case]
    _place({file: text})
    before = json.loads(text) if file == RECORD else SOUND[RECORD]
    code = RemoteHooks.off()
    out = capsys.readouterr().out
    assert (path or f"{file} cannot be read") in out
    whole = file == SWITCH or path in ("hooks_name", "hooks_cleanup.active")
    assert code == (0 if whole else 1), out
    after = json.loads(RemoteSettings.path(RECORD).read_text(encoding="utf-8"))
    if whole:
        assert "Dropped" in out and not {"hooks_name", "hooks_cleanup"} & set(after)
        assert RemoteHooks.confirmed_closed()
        node.done.clear()
        assert RemoteHooks.on() == 0, "and the name can be opened again"
    else:
        assert "❌" in out and "✅" not in out and "hooks_cleanup" in after
        assert not RemoteHooks.confirmed_closed()
    kept = {k: v for k, v in before.items() if not k.startswith("hooks_")}
    after = {k: v for k, v in after.items() if not k.startswith("hooks_")}
    assert after == kept, "the box's own fields are not this command's to change"


@pytest.mark.parametrize("case", [c for c in MALFORMED if c.startswith(RECORD)])
def test_hooks_off_closes_only_the_listener_over_a_file_it_cannot_use_and_a_purge_says_so(
    node, capsys, case
):
    _, path, text = MALFORMED[case]
    _place({RECORD: text})
    before = _bytes()
    if not (path or "").startswith("hooks_"):
        assert RemoteHooks.off() == 1 and node.events == ["restart-chat"] and node.boxes == {}
        after = _bytes()
        assert after[RECORD] == before[RECORD] and json.loads(after[SWITCH]) == {"enabled": False}
        assert (path or f"{RECORD} cannot be read") in capsys.readouterr().out
    assert RemoteAccess.remove(purge=True, yes=True) == 1
    out = capsys.readouterr().out
    assert (path or f"{RECORD} cannot be read") in out and "✅ Remote access removed" not in out
    assert not RemoteSettings.folder().exists()


def test_hooks_off_repairs_a_malformed_switch_without_a_hooks_name(node, capsys):
    """Else no command could: `on` refuses it, and `off` said that the name is not on."""
    RemoteSettings.write({"dns_name": BOX})
    RemoteSettings.write_private(SWITCH, '{"enabled": NaN}')
    assert RemoteHooks.on() == 1 and "remote hooks off" in capsys.readouterr().out
    assert RemoteHooks.off() == 0 and "Dropped" in capsys.readouterr().out
    assert RemoteHooks.confirmed_closed() and RemoteHooks.on() == 0


def test_a_renewal_carries_a_malformed_hooks_field_as_it_is(node):
    """The relay's new leaf is written down; what only `hooks off` may repair stays as it was."""
    record = _put(RECORD, "hooks_cleanup.active", None) | {"relay_pushed": "an-older-leaf"}
    _place({RECORD: json.dumps(record)})
    assert RemoteAccess.certificate_renew() == 1 and "update_relay" in node.done
    after = json.loads(RemoteSettings.path(RECORD).read_text(encoding="utf-8"))
    assert after.pop("relay_pushed") != record.pop("relay_pushed") and after == record


# -- the controls beside them -------------------------------------------------------------------------


def _provider_takes(body):
    """What Cloudflare's API asks of a new record, written down apart from the product's rules."""
    if body.get("type") == "CAA":
        data = body.get("data")
        assert set(data) == {"flags", "tag", "value"} and type(data["flags"]) is int
        assert 0 <= data["flags"] <= 255 and data["tag"].isalnum() and data["value"]
    else:
        family = {"A": ipaddress.IPv4Address, "AAAA": ipaddress.IPv6Address}[body["type"]]
        family(body["content"])
    assert body["name"] == HOOKS and type(body.get("ttl", 1)) is int
    assert isinstance(body.get("proxied", False), bool)


@pytest.mark.parametrize("case", ["as-written", *SOUND_VALUES])
def test_a_sound_field_is_never_called_malformed(node, monkeypatch, capsys, case):
    """The control: every sound value is taken, and the provider takes back every saved record."""
    if case != "as-written":
        file, path, value = SOUND_VALUES[case]
        _place({file: json.dumps(_put(file, path, value))})
        if case.endswith(":enabled:false"):
            RemoteSettings.write_private(SWITCH, '{"enabled": false}')
    else:
        _place({})
    RemoteSettings.read()
    for run in (RemoteHooks.status, RemoteAccess.peers, RemoteAccess.code):
        run()
        out = capsys.readouterr().out
        assert "malformed" not in out and "cannot be read" not in out
    if ":hooks_cleanup.removed." not in case:
        return
    answer, posted = RemotePublicCertificate._cloudflare, []

    def cloudflare(cls, method, path, body=None):
        if method == "POST":
            _provider_takes(body)
            posted.append(body)
        return answer(method, path, body)

    monkeypatch.setattr(RemotePublicCertificate, "_cloudflare", classmethod(cloudflare))
    saved = json.loads(RemoteSettings.path(RECORD).read_text())["hooks_cleanup"]["removed"]
    assert RemoteHooks.off() == 0
    assert sorted(posted, key=repr) == sorted(saved.values(), key=repr)


def test_the_files_of_an_earlier_version_are_sound(node):
    """What 0.9.11 left, its key order and its missing `ttl` included, taken from a run of it."""
    address = {"type": "A", "name": HOOKS, "content": "192.0.2.7", "proxied": True, "comment": None}
    data = {"flags": 0, "tag": "issue", "value": "example.org"}
    removed = {"r3": address, "r4": {"type": "CAA", "name": HOOKS, "data": data}}
    journal = {"marker": "208cf77ed160716e", "name": HOOKS, "removed": removed, "active": True}
    record = {"dns_name": BOX, "hooks_cleanup": journal, "node_peer": True, "ssh": "the-box"}
    RemoteSettings.write_private(RECORD, json.dumps({**record, "hooks_name": HOOKS}))
    RemoteSettings.write_private(SWITCH, json.dumps({"enabled": True, "name": HOOKS, "port": 3110}))
    assert RemoteAccess.setup(BOX, yes=True) == 0 and RemoteHooks.off() == 0
    given_back = [{k: v for k, v in r.items() if k != "id"} for r in node.records]
    assert address in given_back and removed["r4"] in given_back


def test_a_field_of_a_later_version_is_kept(node):
    """An unknown field is no fault, and a command that writes the record gives it back."""
    record = {**SOUND[RECORD], "of_a_later_version": {"x": [1]}}
    _place({RECORD: json.dumps(record)})
    assert RemoteAccess.certificate_off() == 0
    assert RemoteSettings.read()["of_a_later_version"] == {"x": [1]}


FROM_PROVIDER = [
    case
    for case, (_, path, _text) in MALFORMED.items()
    if (path or "").startswith("hooks_cleanup.removed.")
    and path.count(".") > 2  # a field of a saved record
    and path.rsplit(".", 1)[1] not in ("type", "name")
    and "foreign" not in case
]


@pytest.mark.parametrize("case", FROM_PROVIDER)
def test_on_never_deletes_what_its_own_record_would_call_malformed(node, case):
    """What `on` saves is judged by the rule by which every later command reads it."""
    _, path, text = MALFORMED[case]
    kind = path.split(".")[2]
    RemoteSettings.write({"dns_name": BOX})
    node.records.append({"id": "own", **json.loads(text)["hooks_cleanup"]["removed"][kind]})
    listed = copy.deepcopy(node.records[-1])
    assert RemoteHooks.on() == 1
    assert listed in node.records
    assert RemoteHooks.off() == 0 and listed in node.records


@pytest.mark.parametrize("token", NONSTANDARD.values())
def test_no_nonstandard_number_comes_in_from_the_provider_or_goes_out(token):
    class Response:
        @staticmethod
        def read(limit=None):
            return f'{{"result": [{{"ttl": {token}}}]}}'.encode()

    with pytest.raises(ValueError, match=r"."):
        RemotePublicCertificate._dns_response(Response())
    with pytest.raises(RemoteRecordError):
        RemoteSettings.write({"dns_name": BOX, "x": float(token)})
    assert not RemoteSettings.path(RECORD).exists()


@pytest.mark.parametrize("case", [c for c in MALFORMED if c.startswith(RECORD)])
def test_no_command_can_write_a_box_field_that_the_reader_refuses(world, case):  # noqa: F811
    _, path, text = MALFORMED[case]
    if path is None or path.startswith("hooks_"):
        return
    before = _bytes_of(RECORD)
    with pytest.raises(RemoteRecordError, match=path):
        RemoteSettings.write(json.loads(text))
    assert _bytes_of(RECORD) == before


def _bytes_of(file):
    return RemoteSettings.path(file).read_bytes()


def test_the_relay_cannot_take_the_hooks_name(node, capsys):
    """`hooks off` would delete the relay's DNS records and certificate with its own."""
    _place({})
    before = _bytes()
    assert RemoteAccess.certificate_relay(name=HOOKS) == 2
    assert "hooks name" in capsys.readouterr().out and _bytes() == before


# -- nothing without a rule ---------------------------------------------------------------------------


def _rules():
    """The product's own schema, as this table's fields; imported here so the rest runs without it."""
    schema = importlib.import_module("dreamference.remote.remote_record_schema").RemoteRecordSchema
    record = {name: rule.needed for name, rule in schema.BOX.items()}
    record |= {name: rule.needed for name, rule in schema.HOOKS.items()}
    record |= {f"hooks_cleanup.{name}": rule.needed for name, rule in schema.JOURNAL.items()}
    for kind, fields in schema.SAVED.items():
        at = f"hooks_cleanup.removed.{kind.lower()}"
        record |= {at: False} | {f"{at}.{name}": rule.needed for name, rule in fields.items()}
        if "data" in fields:
            record |= {f"{at}.data.{n}": rule.needed for n, rule in schema.CAA_DATA.items()}
    return {RECORD: record, SWITCH: {name: rule.needed for name, rule in schema.SWITCH.items()}}


def test_every_field_of_the_schema_is_in_the_table_and_the_other_way_round():
    table = {f: {path: needed for path, (_, needed) in at.items()} for f, at in FIELDS.items()}
    assert _rules() == table
    assert {kind.upper() for kind in SAVED} == {r["type"] for r in SAVED.values()}


def _modules():
    root = Path(dreamference.__file__).parent
    for path in sorted(root.rglob("*.py")):
        text = path.read_text(encoding="utf-8")
        if "RemoteSettings" in text or "RemoteRecordError" in text:
            yield path, ast.parse(text)


def test_every_command_that_reads_the_record_is_in_the_table():
    """A command says a record it cannot use through `RemoteRecordError.said`."""
    said = {
        f"{owner.name}.{function.name}"
        for _, tree in _modules()
        for owner in ast.walk(tree)
        if isinstance(owner, ast.ClassDef)
        for function in owner.body
        if isinstance(function, ast.FunctionDef)
        and any(ast.unparse(d) == "RemoteRecordError.said" for d in function.decorator_list)
    }
    assert said == set(SAID) | set(RECOVERY)


HOLDERS = {"record", "existing", "old", "remote", "updated", "usable", "settings", "restored"}


def test_every_field_that_a_module_names_has_a_rule():
    """The keys that code takes from, or puts into, a variable that holds remote.json."""
    known = {path.rsplit(".", 1)[-1] for fields in FIELDS.values() for path in fields}
    known |= {"id"}  # of the provider's listed record, the key under which it is saved
    named = {}
    for path, tree in _modules():
        if path.parent.name == "remote" and "RemoteSettings.write(" in path.read_text():
            module = importlib.import_module(f"dreamference.remote.{path.stem}")
            keys = (_text(key, module) for at in ast.walk(tree) for key in _keys(at))
            named |= {key: path.name for key in keys if key is not None}
    enough = 12
    assert len(named) > enough, "the scan finds the fields"
    assert {k: v for k, v in named.items() if k not in known} == {}


def _keys(at):
    """The keys that one expression or statement takes from, or gives, a record."""
    if isinstance(at, ast.Subscript) and _holder(at.value):
        return [at.slice]
    if isinstance(at, ast.Call) and isinstance(at.func, ast.Attribute) and _holder(at.func.value):
        if at.func.attr == "update":
            return [ast.Constant(word.arg) for word in at.keywords]
        return at.args[:1] if at.func.attr in ("get", "pop", "setdefault") else []
    if isinstance(at, ast.AnnAssign | ast.Assign) and isinstance(at.value, ast.Dict):
        targets = [at.target] if isinstance(at, ast.AnnAssign) else at.targets
        return at.value.keys if any(_holder(each) for each in targets) else []
    return []


def _holder(node_):
    return isinstance(node_, ast.Name) and node_.id in HOLDERS


def _text(key, module):
    if isinstance(key, ast.Constant):
        return key.value if isinstance(key.value, str) else None
    return getattr(module, key.id, None) if isinstance(key, ast.Name) else None


def test_what_every_command_writes_has_a_rule(node):
    """The same from the other side: the keys that reach the disk."""
    written = set()
    write = RemoteSettings.write.__func__

    def keys(value, at=""):
        for key, item in value.items():
            step = (
                {"A": "a", "AAAA": "aaaa", "CAA": "caa"}[item["type"]]
                if at.endswith("removed.")
                else key
            )
            written.add(f"{at}{step}")
            if isinstance(item, dict) and step != "settings":
                keys(item, f"{at}{step}.")

    def writing(cls, record):
        keys(record)
        write(cls, record)

    node.monkeypatch.setattr(RemoteSettings, "write", classmethod(writing))
    for kind, saved in SAVED.items():
        node.records.append({"id": kind, "zone_id": "z", **saved})
    assert RemoteAccess.setup(BOX, yes=True, box_only=True) == 0
    assert RemoteAccess.setup(BOX, ssh_to="the-box", yes=True) == 0
    assert RemoteAccess.certificate_issue() == 0 and RemoteAccess.certificate_relay() == 0
    assert RemoteHooks.on() == 0 and RemoteAccess.certificate_renew() == 0
    assert {"hooks_cleanup.removed.caa.data.tag", "relay_pushed", "set_up"} <= written
    assert written - set(FIELDS[RECORD]) == set()


def test_only_the_shared_reader_opens_the_two_files():
    """No second reader with a rule of its own beside the schema."""
    for path, tree in _modules():
        if path.name in ("remote_settings.py", "remote_record_schema.py"):
            continue
        text = ast.unparse(tree)
        assert "path('remote.json')" not in text and "path('hooks.json')" not in text, path
        assert "read_private('remote.json')" not in text, path
        assert "read_object(" not in text, path
