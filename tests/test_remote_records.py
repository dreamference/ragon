"""Remote access tells a record that is absent from one that is there and cannot be used (tracker #4929).

Every reader is given each way a file can be unusable. The stand-ins for Cloudflare, lego, the box and
`systemctl` are those of `test_remote_hooks`; nothing touches a network or the machine's units.
"""

import json
import os
import queue
import subprocess
import threading
from pathlib import Path

import pytest

from dreamference.config.file_lock import FileLock
from dreamference.node.node_settings import NodeSettings
from dreamference.remote import (
    RemoteAccess,
    RemoteBox,
    RemoteControlPlane,
    RemoteHooks,
    RemoteNodePeer,
    RemoteSettings,
    RemoteTunnel,
    remote_hooks,
)
from dreamference.remote.remote_box import VERIFIED
from dreamference.remote.remote_certificate_authority import RemoteCertificateAuthority
from dreamference.remote.remote_public_certificate import ACCOUNT_ID, RemotePublicCertificate
from dreamference.remote.remote_public_setup import RemotePublicSetup
from dreamference.remote.remote_record_error import RemoteRecordError
from dreamference.remote.remote_relay_certificate import RemoteRelayCertificate
from dreamference.remote.remote_settings import HOOKS_PORT
from tests.test_remote_access import seams  # noqa: F401 - fixture
from tests.test_remote_hooks import BOX, HOOKS, setup_world, world  # noqa: F401 - fixtures

# A change of the relay box first looks at it over ssh.
pytestmark = pytest.mark.usefixtures("box_may_change")

NODE_ID = "0123456789abcdef"
OVERLAY = f"ragon-{NODE_ID}.netbird.selfhosted"
RECORD = {
    "dns_name": BOX,
    "node_peer": True,
    "overlay_name": OVERLAY,
    "overlay_domain": "netbird.selfhosted",
}
# Each way `remote.json` can be there and not be usable, with a word of the reason that is said.
BROKEN = {
    "cut-off": (json.dumps(RECORD)[:40], "not JSON"),
    "empty": ("", "not JSON"),
    "wrong-type": ("[]", "not a JSON object"),
    "name-is-a-number": ('{"dns_name": 5}', "dns_name"),
    "no-name": ("{}", "dns_name"),
    "nan": (json.dumps({**RECORD, "later": float("nan")}), "NaN"),
    "infinity": (json.dumps({**RECORD, "later": float("inf")}), "Infinity"),
}
needs_a_user = pytest.mark.skipif(
    not hasattr(os, "geteuid") or os.geteuid() == 0,
    reason="root, and a Windows account, read a file whose mode denies it",
)
UNREADABLE = pytest.param("no-right", marks=needs_a_user)
CASES = [*BROKEN, UNREADABLE]


def _break(name: str, case: str, text: str | None = None) -> Path:
    """Puts an unusable file at `name`; `text` is what it held when only the right to read it goes."""
    path = RemoteSettings.path(name)
    if case == "no-right":
        path = RemoteSettings.write_private(name, text or json.dumps(RECORD))
        path.chmod(0)
        return path
    return RemoteSettings.write_private(name, BROKEN[case][0])


def _reason(case: str) -> str:
    return "Permission denied" if case == "no-right" else BROKEN[case][1]


def _held(path: Path) -> bytes:
    """A file's bytes, whatever its mode says."""
    path.chmod(0o600)
    return path.read_bytes()


def _files() -> dict[str, tuple[int, int]]:
    """Every file of remote access with its size and time of change; a lock file is no record."""
    folder = RemoteSettings.folder()
    found = {path.relative_to(folder).as_posix(): path.lstat() for path in folder.rglob("*")}
    locks = ("hooks.lock", "public-route.lock")
    return {n: (s.st_size, s.st_mtime_ns) for n, s in found.items() if n not in locks}


def _names_it(said: str, name: str, case: str) -> bool:
    return str(RemoteSettings.path(name)) in said and _reason(case) in said


# -- the readers that go on without the record, and say why (tracker #4197) ----------------------------


@pytest.fixture
def node_id(monkeypatch):
    from dreamference.node.node_identity import NodeIdentity

    monkeypatch.setattr(NodeIdentity, "read", lambda *_a, **_k: NODE_ID)
    return NODE_ID


def _advert():
    from dreamference.node.node_advertiser import NodeAdvertiser

    return NodeAdvertiser.remote_name()


def _matrix():
    from dreamference.chat.matrix_homeserver import MatrixHomeserver

    return MatrixHomeserver.overlay_name()


def _pairing():
    from dreamference.node.secondary_pairing import SecondaryPairing

    return SecondaryPairing._overlay_name(NODE_ID) or None


@pytest.mark.parametrize("case", CASES)
@pytest.mark.parametrize("reader", [_advert, _matrix, _pairing])
def test_a_reader_that_goes_on_without_the_record_logs_the_reason(node_id, caplog, reader, case):
    assert reader() is None and not caplog.records, "absent: nothing to say"
    RemoteSettings.write(RECORD)
    assert reader() == OVERLAY and not caplog.records
    _break("remote.json", case)
    assert reader() is None
    assert _names_it(caplog.text, "remote.json", case)


@pytest.mark.parametrize("case", CASES)
def test_the_gate_certificate_keeps_its_overlay_name_while_the_record_is_unusable(
    node_id, tmp_path, monkeypatch, caplog, case
):
    from cryptography import x509

    from dreamference.vllm_server.model_gate_tls import SERVER_CERT, ModelGateTls

    folder = tmp_path / "tls"
    monkeypatch.setattr(ModelGateTls, "directory", classmethod(lambda cls: folder))

    def covered():
        leaf = x509.load_pem_x509_certificate((folder / SERVER_CERT).read_bytes())
        names = leaf.extensions.get_extension_for_class(x509.SubjectAlternativeName).value
        return names.get_values_for_type(x509.DNSName)

    RemoteSettings.write(RECORD)
    ModelGateTls.ensure()
    leaf = (folder / SERVER_CERT).read_bytes()
    assert OVERLAY in covered()
    path = _break("remote.json", case)
    ModelGateTls.ensure()
    assert (folder / SERVER_CERT).read_bytes() == leaf, "not issued again without the name"
    assert _names_it(caplog.text, "remote.json", case)
    path.unlink()
    ModelGateTls.ensure()
    assert OVERLAY not in covered(), "absent: the name goes"


@pytest.mark.parametrize("case", CASES)
def test_the_egress_audit_logs_why_it_cannot_name_the_box(monkeypatch, caplog, case):
    from dreamference.audit.egress_audit import REMOTE_TUNNEL_UNIT, EgressAudit

    monkeypatch.setattr("shutil.which", lambda name, *_a, **_k: f"/usr/bin/{name}")
    monkeypatch.setattr(
        EgressAudit,
        "_unit_enabled",
        classmethod(lambda cls, unit, **_k: unit == REMOTE_TUNNEL_UNIT),
    )
    monkeypatch.setattr(EgressAudit, "_bridge_exceptions", classmethod(lambda cls: []))
    _break("remote.json", case)
    lines = EgressAudit.declared_exceptions()
    assert any(line.startswith("Remote access enabled") for line in lines)
    assert _names_it(caplog.text, "remote.json", case)


@pytest.mark.parametrize("case", CASES)
@pytest.mark.parametrize("report", ["remote_status_report", "remote_peers_report"])
def test_the_admin_reports_do_not_call_an_unusable_record_not_set_up(report, case):
    from dreamference.admin.runner import AdminRunner

    absent = getattr(AdminRunner, report)({})
    assert absent["summary"] == "Remote access is not set up."
    _break("remote.json", case)
    answer = getattr(AdminRunner, report)({})
    assert answer["ok"] is False and _names_it(answer["summary"], "remote.json", case)


@pytest.mark.parametrize("case", CASES)
def test_the_status_row_names_the_unusable_record(case):
    from dreamference.cli.dreamference_cli_controller import DreamferenceCLIController

    assert DreamferenceCLIController._remote_access_status() == ""
    _break("remote.json", case)
    assert _names_it(DreamferenceCLIController._remote_access_status(), "remote.json", case)


# -- the commands: said and refused, nothing changed (tracker #3974, #3904) ----------------------------

COMMANDS = {
    "setup": lambda: RemoteAccess.setup(BOX, yes=True),
    "setup --box-only": lambda: RemoteAccess.setup(BOX, yes=True, box_only=True),
    "status": RemoteAccess.status,
    "certificate issue": RemoteAccess.certificate_issue,
    "certificate renew": RemoteAccess.certificate_renew,
    "certificate relay": RemoteAccess.certificate_relay,
    "certificate relay-off": RemoteAccess.certificate_relay_off,
    "certificate off": RemoteAccess.certificate_off,
    "peers": RemoteAccess.peers,
    "revoke": lambda: RemoteAccess.revoke("laptop"),
    "code": RemoteAccess.code,
    "bundle": lambda: RemoteAccess.bundle_file(str(Path.home() / "client.tgz")),
    "hooks on": RemoteHooks.on,
    "hooks off": RemoteHooks.off,
    "hooks status": RemoteHooks.status,
    "web public setup": lambda: RemotePublicSetup.setup("page.example.org", yes=True),
}


@pytest.mark.parametrize("case", CASES)
@pytest.mark.parametrize("command", COMMANDS)
def test_a_command_names_the_unusable_record_and_changes_nothing(
    setup_world,  # noqa: F811
    monkeypatch,
    capsys,
    command,
    case,
):
    monkeypatch.setattr(NodeSettings, "public_web", classmethod(lambda cls: True))
    _break("remote.json", case)
    before = _files()
    assert COMMANDS[command]() == 1
    said = capsys.readouterr().out
    assert _names_it(said, "remote.json", case) and "not set up" not in said
    assert setup_world.events == [] and _files() == before


@pytest.mark.parametrize("case", CASES)
def test_hooks_off_closes_the_listener_over_an_unusable_record(world, capsys, case):  # noqa: F811
    assert RemoteHooks.on() == 0
    text = RemoteSettings.path("remote.json").read_text(encoding="utf-8")
    _break("remote.json", case, text)
    before = _files()["remote.json"]
    assert RemoteHooks.off() == 1
    assert _names_it(capsys.readouterr().out, "remote.json", case)
    switch = json.loads(RemoteSettings.path("hooks.json").read_text(encoding="utf-8"))
    assert switch["enabled"] is None and _files()["remote.json"] == before


@pytest.mark.parametrize("case", CASES)
def test_a_renewal_that_loses_the_record_on_the_way_fails(world, monkeypatch, capsys, case):  # noqa: F811
    """The record breaks between the first read and the hooks part: no closed name is made of that."""
    assert RemoteHooks.on() == 0
    renew = RemoteHooks.renew

    def breaking(record):
        _break("remote.json", case)
        return renew(record)

    monkeypatch.setattr(RemoteHooks, "renew", breaking)
    capsys.readouterr()
    assert RemoteAccess.certificate_renew() == 1
    assert _names_it(capsys.readouterr().out, "remote.json", case)


@pytest.mark.parametrize("case", CASES)
def test_a_failed_reopening_closes_the_name_over_an_unusable_record(world, capsys, case):  # noqa: F811
    assert RemoteHooks.on() == 0
    box = dict(RemoteSettings.read())
    _break("remote.json", case)
    before = _files()["remote.json"]
    RemoteHooks.rollback_reopen(box, HOOKS)
    said = capsys.readouterr().out
    assert _names_it(said, "remote.json", case) and "remote hooks off" in said
    assert world.unit_hooks[-1] is False
    assert RemoteHooks.stays_closed({}), "the listener's switch says off"
    assert _files()["remote.json"] == before


def test_the_certificate_inventory_calls_an_unusable_record_unavailable(node_id):
    from dreamference.remote.remote_certificate_inventory import RemoteCertificateInventory

    def states():
        rows = RemoteCertificateInventory.read()
        return {row["state"] for row in rows if row.get("reason", "").startswith("remote_")}

    assert states() == {"not_configured"}
    _break("remote.json", "cut-off")
    assert states() == {"unavailable"}


def test_a_record_keeps_the_spelling_of_its_numbers():
    """What an earlier version keeps (tracker #4261) stays usable."""
    text = json.dumps(RECORD)[:-1] + ', "later": [1e400, 1.2300e+02, -0]}'
    RemoteSettings.write_private("remote.json", text)
    record = RemoteSettings.read()
    RemoteSettings.write(record)
    assert "[1e400,1.2300e+02,-0]" in _held(RemoteSettings.path("remote.json")).decode().replace(
        " ", ""
    ).replace("\n", "")


# -- remote remove (tracker #3718, #2877) ---------------------------------------------------------------


@pytest.fixture
def removable(world, monkeypatch):  # noqa: F811
    """`world` whose container, timer, overlay peer and advert answer; `calls` says what was asked."""
    calls: list[str] = []

    def patch(owner, name, answer=None):
        monkeypatch.setattr(
            owner, name, classmethod(lambda cls, *_a, **_k: calls.append(name) or answer)
        )

    patch(RemoteControlPlane, "stop", True)
    patch(RemoteControlPlane, "remove_proxy")
    patch(RemoteNodePeer, "leave", True)
    patch(RemoteAccess, "_advertise")
    patch(RemoteAccess, "_refresh_gate_leaf", True)
    monkeypatch.setattr(
        RemoteBox, "remove", classmethod(lambda cls, *_a, **_k: calls.append("box") or True)
    )
    world.calls = calls
    return world


def test_a_purge_reports_the_files_it_could_not_delete(removable, monkeypatch, capsys):
    """The control plane's container writes as root: its data may refuse to go."""
    stuck = RemoteSettings.write_private("server/data/store.db", "enrolments")
    unlink = os.unlink

    def refusing(path, *args, **kwargs):
        if os.fspath(path).endswith("store.db"):
            raise PermissionError(13, "Permission denied", os.fspath(path))
        unlink(path, *args, **kwargs)

    monkeypatch.setattr(os, "unlink", refusing)
    assert RemoteAccess.remove(purge=True, yes=True) == 1
    said = capsys.readouterr().out
    assert stuck.is_file() and "✅" not in said
    assert "Not removed" in said and str(RemoteSettings.path("server")) in said
    monkeypatch.setattr(os, "unlink", unlink)
    assert RemoteAccess.remove(purge=True, yes=True) == 0
    assert "✅" in capsys.readouterr().out and _files() == {}


def test_a_hooks_name_opened_while_remove_asked_is_closed(removable, monkeypatch):
    def answer(cls, question):
        assert RemoteHooks.on() == 0
        return True

    monkeypatch.setattr(RemoteAccess, "_confirm", classmethod(answer))
    assert RemoteAccess.remove() == 0
    assert [r for r in removable.records if r["name"] == HOOKS] == [], "its DNS records are gone"
    assert removable.unit_hooks[-1] is False and "hooks_name" not in RemoteSettings.read()


def test_remove_holds_the_lock_while_it_takes_the_box_down(removable, monkeypatch):
    held = []

    def remove(cls, *_args, **_kwargs):
        with RemoteSettings.path("hooks.lock").open("r+b") as handle:
            try:
                FileLock.lock(handle, wait=False)
            except BlockingIOError:
                held.append(True)
        return True

    monkeypatch.setattr(RemoteBox, "remove", classmethod(remove))
    assert RemoteAccess.remove(yes=True) == 0
    assert held == [True], "no hooks command or setup runs beside it"


def test_a_purge_leaves_its_lock_to_the_command_that_waits_for_it(removable, monkeypatch):
    """A third command must not get a lock of its own while the one that waited holds the old file."""
    seen: queue.Queue[str] = queue.Queue()
    release = threading.Event()

    def say(text):
        if "waiting" in text:
            seen.put("waits")

    def command():
        with RemoteHooks.lock():
            seen.put("holds")
            release.wait(60)

    def start():
        threading.Thread(target=command, daemon=True).start()
        return seen.get(timeout=30)

    during = []
    monkeypatch.setattr(remote_hooks, "_say", say)
    # The last step of a purge with the lock held, after the files are deleted.
    monkeypatch.setattr(
        RemoteAccess, "_advertise", classmethod(lambda cls, _name: during.append(start()))
    )
    try:
        assert RemoteAccess.remove(purge=True, yes=True) == 0
        assert during == ["waits"] and seen.get(timeout=30) == "holds"
        assert start() == "waits", "one lock for both"
    finally:
        release.set()
    assert seen.get(timeout=30) == "holds" and _files() == {}


def test_what_a_purge_left_outside_the_folder_is_tried_again(removable, monkeypatch, capsys):
    """Keep the record for a running tunnel and retry the container even after the record is gone."""
    unit = RemoteTunnel.unit_path()
    unit.write_text("[Service]", encoding="utf-8")
    run = RemoteTunnel._run
    busy = classmethod(lambda cls, argv: subprocess.CompletedProcess(argv, 1, "active", "busy"))
    monkeypatch.setattr(RemoteTunnel, "_run", busy)
    assert RemoteAccess.remove(purge=True, yes=True) == 1 and unit.is_file()
    assert set(_files()) == {"remote.json"}
    assert RemoteAccess.remove(yes=True) == 1, "the tunnel is still there"
    monkeypatch.setattr(RemoteTunnel, "_run", run)
    assert RemoteAccess.remove(yes=True) == 0 and not unit.exists()
    removable.calls.clear()
    assert RemoteAccess.remove(purge=True, yes=True) == 0 and "stop" in removable.calls
    assert _files() == {}
    capsys.readouterr()
    removable.calls.clear()
    assert RemoteAccess.remove() == 0, "nothing is asked"
    assert "not set up" in capsys.readouterr().out and removable.calls == []


def test_a_tunnel_that_does_not_stop_is_not_reported_removed(removable, monkeypatch, capsys):
    unit = RemoteTunnel.unit_path()
    unit.write_text("[Service]", encoding="utf-8")

    def failing(cls, argv):
        return subprocess.CompletedProcess(argv, 1 if "disable" in argv else 0, "active", "busy")

    monkeypatch.setattr(RemoteTunnel, "_run", classmethod(failing))
    assert RemoteAccess.remove(yes=True) == 1
    said = capsys.readouterr().out
    assert "tunnel" in said and "✅" not in said and unit.is_file()


@pytest.mark.parametrize("purge", [False, True])
@pytest.mark.parametrize("case", CASES)
def test_remote_access_can_be_switched_off_over_an_unusable_record(removable, capsys, case, purge):
    """This machine's side closes; the box is not known, so that is said, and the record stays."""
    assert RemoteHooks.on() == 0
    unit = RemoteTunnel.unit_path()
    unit.write_text("[Service]", encoding="utf-8")
    RemoteSettings.write_private("store-key", "k")
    _break("remote.json", case)
    before = _files()["remote.json"]
    capsys.readouterr()
    assert RemoteAccess.remove(purge=purge, yes=True) == 1
    said = capsys.readouterr().out
    assert _names_it(said, "remote.json", case) and "✅" not in said and "Not removed" in said
    assert not unit.exists(), "the tunnel is gone"
    assert _files()["remote.json"] == before and "box" not in removable.calls
    if purge:
        assert {"stop", "leave"} <= set(removable.calls)
        assert set(_files()) == {"remote.json"}
        # Restored, the same command finishes what was left on the box.
        RemoteSettings.write({"dns_name": BOX, "ssh": "the-box"})
        assert RemoteAccess.remove(purge=True, yes=True) == 0
        assert "box" in removable.calls and _files() == {}
    else:
        switch = json.loads(RemoteSettings.path("hooks.json").read_text(encoding="utf-8"))
        assert switch["enabled"] is None and RemoteSettings.path("store-key").is_file()


# -- the secrets: only an absent one is made (tracker #4201) -------------------------------------------

SECRETS = ("store-key", "relay-secret", "admin-token")


def _spoil(path: Path, case: str) -> None:
    """Makes a file that is there unusable as a secret."""
    if case == "no-right":
        path.chmod(0)
    elif case == "broken-link":
        path.unlink()
        path.symlink_to(path.with_name("nowhere"))
    else:
        path.write_bytes({"empty": b"", "blank": b" \n", "not-text": b"\xff\xfe\x00"}[case])


@pytest.mark.parametrize("case", ["empty", "blank", "not-text", "broken-link", UNREADABLE])
@pytest.mark.parametrize("name", SECRETS)
def test_setup_never_makes_a_secret_anew_that_is_there(seams, monkeypatch, capsys, name, case):  # noqa: F811
    assert RemoteAccess.setup(BOX, yes=True) == 0
    monkeypatch.setattr(RemoteControlPlane, "wait_ready", classmethod(lambda cls, *_a, **_k: False))
    monkeypatch.setattr(
        RemoteControlPlane, "renew_token", classmethod(lambda cls, _d, token: token)
    )
    assert RemoteAccess.setup(BOX, yes=True) == 0, "a rerun over usable secrets works"
    path = RemoteSettings.path(name)
    _spoil(path, case)
    before = _files()
    seams.clear()
    capsys.readouterr()
    assert RemoteAccess.setup(BOX, yes=True) == 1
    assert str(path) in capsys.readouterr().out
    assert seams == [] and _files() == before, "nothing changed before it was said"


@pytest.mark.parametrize("name", ["store-key", "relay-secret"])
def test_the_control_planes_configuration_is_not_written_without_a_usable_secret(name):
    for secret in ("store-key", "relay-secret"):
        RemoteSettings.write_private(secret, "kept\n")
    assert RemoteControlPlane.rewrite_config(BOX)
    before = _files()["server/config.yaml"]
    _spoil(RemoteSettings.path(name), "empty")
    with pytest.raises(RemoteRecordError, match=name):
        RemoteControlPlane.rewrite_config(BOX)
    assert _files()["server/config.yaml"] == before


# -- the ACME accounts (tracker #4194) -----------------------------------------------------------------


def test_one_unusable_account_does_not_stop_the_other_renewals(world, monkeypatch, caplog):  # noqa: F811
    assert RemoteHooks.on() == 0
    assert RemotePublicCertificate.obtain(BOX), "the control plane's account is registered"
    RemoteSettings.write({**RemoteSettings.read(), "public_certificate": True})
    hosts = RemotePublicCertificate.folder(False) / "accounts"
    account = next(hosts.glob(f"*/{ACCOUNT_ID}/account.json"))
    account.write_text('{"registration": ', encoding="utf-8")
    before = [dict(record) for record in world.records if record["name"] == BOX]
    world.events.clear()
    assert RemoteAccess.certificate_renew() == 1
    assert str(account) in caplog.text
    assert [r for r in world.records if r["name"] == BOX] == before, "its CAA set stays"
    assert "lego:run:ragon-hooks" in world.events, "the hooks certificate is renewed all the same"
    assert account.read_text(encoding="utf-8") == '{"registration": '


# -- the hooks fields of remote.json and the listener's switch (tracker #4144) --------------------------

CLEANUP = {"name": HOOKS, "marker": "m", "removed": {}, "active": True}
MALFORMED = {
    "empty-list": {"hooks_cleanup": []},
    "empty-object": {"hooks_cleanup": {}},
    "text": {"hooks_cleanup": "x"},
    "null": {"hooks_cleanup": None},
    "no-marker": {"hooks_cleanup": {k: v for k, v in CLEANUP.items() if k != "marker"}},
    "blank-name": {"hooks_cleanup": {**CLEANUP, "name": " "}},
    "removed-is-a-list": {"hooks_cleanup": {**CLEANUP, "removed": []}},
    "removed-entry": {"hooks_cleanup": {**CLEANUP, "removed": {"r1": {"type": "MX"}}}},
    "active-is-text": {"hooks_cleanup": {**CLEANUP, "active": "false"}},
    "open-name": {"hooks_name": HOOKS, "hooks_cleanup": {**CLEANUP, "removed": None}},
    "name-is-a-list": {"hooks_name": [HOOKS], "hooks_cleanup": CLEANUP},
}


@pytest.mark.parametrize("case", MALFORMED)
@pytest.mark.parametrize(
    "command", ["setup", "setup elsewhere", "hooks on", "hooks off", "hooks status"]
)
def test_a_malformed_cleanup_record_is_said_and_kept(setup_world, capsys, command, case):  # noqa: F811
    commands = {
        **COMMANDS,
        "setup elsewhere": lambda: RemoteAccess.setup("b.example.org", yes=True),
    }
    RemoteSettings.write({**RemoteSettings.read(), **MALFORMED[case]})
    before = _files()
    assert commands[command]() == 1
    said = capsys.readouterr().out
    field = "hooks_name" if case == "name-is-a-list" else "hooks_cleanup"
    assert field in said and "remote.json" in said and "malformed" in said
    assert _files() == before and setup_world.uploads == []


@pytest.mark.parametrize("case", MALFORMED)
def test_a_renewal_and_a_rollback_do_not_go_by_a_malformed_cleanup_record(world, capsys, case):  # noqa: F811
    assert RemoteHooks.on() == 0
    record = {**RemoteSettings.read(), "hooks_name": HOOKS, **MALFORMED[case]}
    RemoteSettings.write(record)
    world.events.clear()
    assert RemoteAccess.certificate_renew() == 1
    assert "malformed" in capsys.readouterr().out and world.events == []
    RemoteHooks.rollback_reopen({"dns_name": BOX, "ssh": "the-box"}, HOOKS)
    said = capsys.readouterr().out
    assert "malformed" in said and "remote hooks off" in said
    assert world.unit_hooks[-1] is False and RemoteSettings.read() == record


# The same without a hooks name that would lead the renewal to them, and a record that says open.
NAMELESS = {
    **{case: {k: v for k, v in f.items() if k != "hooks_name"} for case, f in MALFORMED.items()},
    "name-is-a-list": {"hooks_name": []},
    "open-without-a-name": {"hooks_cleanup": CLEANUP},
}


@pytest.mark.parametrize("certificate", [None, "public_certificate", "relay_name"])
@pytest.mark.parametrize("case", [*NAMELESS, "closed", "none"])
def test_a_renewal_without_a_hooks_name_judges_the_cleanup_record(
    world,  # noqa: F811
    monkeypatch,
    capsys,
    case,
    certificate,
):
    sound = {"closed": {"hooks_cleanup": {**CLEANUP, "active": False}}, "none": {}}
    record = {"dns_name": BOX, "ssh": "the-box", **{**NAMELESS, **sound}[case]}
    if certificate:
        record[certificate] = "relay.example.org" if certificate == "relay_name" else True
    renewed = []
    monkeypatch.setattr(
        RemoteAccess,
        "_renew_control_plane",
        classmethod(lambda cls, _name: renewed.append("public_certificate") or True),
    )
    monkeypatch.setattr(
        RemoteRelayCertificate,
        "renew",
        classmethod(lambda cls, _record: renewed.append("relay_name") or True),
    )
    RemoteSettings.write(record)
    before = _files()
    assert RemoteAccess.certificate_renew() == (0 if case in sound else 1)
    said = capsys.readouterr().out
    field = "hooks_name" if case == "name-is-a-list" else "hooks_cleanup"
    assert ("❌" in said and field in said and "remote.json" in said) == (case not in sound)
    assert renewed == ([certificate] if certificate else []), "the other certificates are renewed"
    assert _files() == before and world.events == []


@pytest.mark.parametrize("case", MALFORMED)
def test_a_purge_goes_through_over_a_malformed_cleanup_record(removable, capsys, case):
    RemoteSettings.write({**RemoteSettings.read(), **MALFORMED[case]})
    assert RemoteAccess.remove(purge=True, yes=True) == 1
    said = capsys.readouterr().out
    assert "malformed" in said and "✅" not in said, "the name's DNS records may be left"
    assert "box" in removable.calls
    record = RemoteSettings.read()
    assert record is not None
    assert {field: record[field] for field in MALFORMED[case]} == MALFORMED[case]


@pytest.mark.parametrize("text", ["", '{"enabled": tr', "[]", '{"enabled": true, "later": NaN}'])
def test_an_unusable_switch_is_not_taken_for_an_open_one(setup_world, capsys, text):  # noqa: F811
    assert RemoteHooks.on() == 0
    path = RemoteSettings.write_private("hooks.json", text)
    before, uploads = _files(), len(setup_world.uploads)
    assert RemoteHooks.stays_closed(RemoteSettings.read())
    capsys.readouterr()
    assert RemoteHooks.status() == 1
    said = capsys.readouterr().out
    assert str(path) in said and "hooks: on" not in said and "remote hooks off" in said
    assert RemoteAccess.setup(BOX, yes=True) == 1
    said = capsys.readouterr().out
    assert str(path) in said and "remote hooks off" in said
    assert _files() == before and len(setup_world.uploads) == uploads
    assert RemoteHooks.off() == 0, "the way out"
    assert RemoteHooks.status() == 0


@pytest.mark.parametrize("text", ["", '{"enabled": tr', "[]", '{"enabled": true, "later": NaN}'])
def test_hooks_on_and_a_renewal_stop_over_an_unusable_switch(world, capsys, text):  # noqa: F811
    assert RemoteHooks.on() == 0
    path = RemoteSettings.write_private("hooks.json", text)
    before = _files()
    for command in (RemoteHooks.on, RemoteAccess.certificate_renew):
        world.events.clear()
        capsys.readouterr()
        assert command() == 1
        said = capsys.readouterr().out
        assert str(path) in said and "remote hooks off" in said
        assert _files() == before and world.events == []
    assert RemoteHooks.off() == 0 and RemoteHooks.on() == 0, "the way out, and back"


# A JSON object whose field is not what the listener reads there.
WRONG_FIELDS = [
    *(("enabled", value) for value in ("true", "false", 1, 0, [])),
    *(("name", value) for value in (5, None, [HOOKS])),
    *(("port", value) for value in ("3110", True, None, 3110.0, [3110], 80, 65536)),
]


@pytest.mark.parametrize(("field", "value"), WRONG_FIELDS)
def test_a_switch_with_a_field_of_the_wrong_type_is_unusable(setup_world, capsys, field, value):  # noqa: F811
    assert RemoteHooks.on() == 0
    fields = {"enabled": True, "name": HOOKS, "port": HOOKS_PORT, field: value}
    path = RemoteSettings.write_private("hooks.json", json.dumps(fields))
    before, uploads = _files(), len(setup_world.uploads)
    assert RemoteHooks.stays_closed(RemoteSettings.read())
    commands = (
        RemoteHooks.on,
        RemoteAccess.certificate_renew,
        RemoteHooks.status,
        lambda: RemoteAccess.setup(BOX, yes=True),
    )
    for command in commands:
        capsys.readouterr()
        assert command() == 1
        said = capsys.readouterr().out
        assert str(path) in said and field in said and "remote hooks off" in said
        assert _files() == before and len(setup_world.uploads) == uploads
    assert RemoteHooks.off() == 0 and RemoteHooks.on() == 0, "the way out, and back"


@pytest.mark.parametrize(("field", "value"), WRONG_FIELDS)
def test_hooks_off_recovers_a_wrong_field_when_no_name_is_recorded(world, capsys, field, value):  # noqa: F811
    """`on` refuses it, so `off` must not answer that there is nothing to close."""
    path = RemoteSettings.write_private("hooks.json", json.dumps({"enabled": False, field: value}))
    before = _files()
    assert RemoteHooks.on() == 1 and _files() == before and world.events == []
    assert str(path) in capsys.readouterr().out
    assert RemoteHooks.off() == 0 and RemoteHooks.on() == 0


@pytest.mark.parametrize("case", ["empty", "cut-off", "not-text", "no-right"])
def test_a_path_secret_that_cannot_be_used_is_never_made_anew(setup_world, capsys, case):  # noqa: F811
    assert RemoteHooks.on() == 0
    path = RemoteSettings.path("hooks_secret")
    whole = path.read_bytes()
    if case == "no-right":
        path.chmod(0o000)
        if os.access(path, os.R_OK):
            pytest.skip("this account reads every file (root)")
    else:
        path.write_bytes({"empty": b"", "cut-off": whole[:20], "not-text": b"\xff" * 43}[case])
    uploads = len(setup_world.uploads)
    commands = {
        "on": RemoteHooks.on,
        "renew": RemoteAccess.certificate_renew,
        "setup": lambda: RemoteAccess.setup(BOX, yes=True),
        "status": RemoteHooks.status,
    }
    held = path.stat()
    for name, command in commands.items():
        capsys.readouterr()
        assert command() == 1, name
        said = capsys.readouterr().out
        assert str(path) in said and "remote hooks off" in said, name
        now = path.stat()
        assert (now.st_ino, now.st_mtime_ns) == (held.st_ino, held.st_mtime_ns), name
    assert len(setup_world.uploads) == uploads
    assert RemoteHooks.off() == 0 and RemoteHooks.on() == 0, "the way out, and back"
    assert path.read_bytes() not in (b"", whole)


# -- the relay's commands and the control plane's secrets (tracker #4929) ------------------------------


@pytest.mark.parametrize("command", ["relay", "relay-off"])
@pytest.mark.parametrize("name", ["store-key", "relay-secret"])
def test_a_relay_command_judges_the_secrets_before_it_changes_the_box(
    world,  # noqa: F811
    monkeypatch,
    tmp_path,
    capsys,
    name,
    command,
):
    certificate = tmp_path / "relay.crt"
    certificate.write_text("certificate\n")
    deployed = []

    def answer(owner, method, value):
        monkeypatch.setattr(owner, method, classmethod(lambda cls, *_a, **_k: value))

    answer(RemoteRelayCertificate, "ensure_addresses", True)
    answer(RemoteRelayCertificate, "obtain", True)
    answer(RemotePublicCertificate, "files", (certificate, certificate))
    answer(RemotePublicCertificate, "describe", None)
    answer(RemotePublicCertificate, "fingerprint", "leaf")
    answer(RemoteCertificateAuthority, "issue", (certificate, certificate))
    answer(RemoteBox, "_handshake", VERIFIED)
    monkeypatch.setattr(
        RemoteBox, "update_relay", classmethod(lambda cls, *_a: deployed.append(_a[0]) or True)
    )
    record = {"dns_name": BOX, "ssh": "the-box"}
    if command == "relay-off":
        record["relay_name"] = "relay.example.org"
    RemoteSettings.write(record)
    for secret in ("store-key", "relay-secret"):
        RemoteSettings.write_private(secret, "kept\n")
    path = RemoteSettings.path(name)
    _spoil(path, "empty")
    before = _files()
    capsys.readouterr()
    if command == "relay":
        status = RemoteAccess.certificate_relay(name="relay.example.org")
    else:
        status = RemoteAccess.certificate_relay_off()
    assert status == 1
    assert str(path) in capsys.readouterr().out
    assert deployed == [] and _files() == before, "nothing changed before it was said"
