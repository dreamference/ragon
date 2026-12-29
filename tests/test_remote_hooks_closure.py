"""`remote hooks` calls the name closed only when `remote.json` and `hooks.json` both say so.

A run that could not confirm it leaves enough behind for the next one: a retry that finds nothing to
do is not a confirmation. The stand-ins are those of `test_remote_hooks`.
"""

import json

import pytest

from dreamference.remote import RemoteAccess, RemoteBox, RemoteHooks, RemoteSettings, RemoteTunnel
from dreamference.remote.remote_public_certificate import RemotePublicCertificate
from tests.test_remote_hooks import BOX, HOOKS, OTHER_BOX, setup_world, world  # noqa: F401 - fixtures

OTHER = "bot.example.org"
SWITCH = "hooks.json"


def _switch(value):
    text = value if isinstance(value, str) else json.dumps(value)
    RemoteSettings.write_private(SWITCH, text)


def _on(name=HOOKS):
    return {"enabled": True, "name": name, "port": 3110}


def _held():
    return json.loads(RemoteSettings.path(SWITCH).read_text(encoding="utf-8"))


def _listed(world, name):  # noqa: F811
    world.add({"type": "A", "name": name, "content": "192.0.2.7", "proxied": False})


def _unlist(world, name):  # noqa: F811
    world.records = [r for r in world.records if r["name"] != name]


# What only one of the two files says; every one of them was reported as off.
ALONE = {
    "open": _on(),
    "no-name": {"enabled": True, "port": 3110},
    "odd-name": _on("../../x"),
    "box-name": _on(BOX),
    "cut": '{"enabled": tr',
    "no-object": "[]",
    "half-character": '{"enabled": true, "name": "\\ud800"}',
    "odd-answer": {"enabled": "yes", "name": HOOKS},
}


@pytest.mark.parametrize("case", ALONE)
def test_status_does_not_say_off_while_the_switch_does_not(world, capsys, case):  # noqa: F811
    _switch(ALONE[case])
    assert RemoteHooks.status() == 1
    out = capsys.readouterr().out
    assert "hooks: off" not in out and "remote hooks off" in out


@pytest.mark.parametrize("case", ALONE)
def test_off_closes_what_only_the_switch_says_and_confirms_it(world, capsys, case):  # noqa: F811
    _switch(ALONE[case])
    assert RemoteHooks.off() == 0
    assert world.events[:4] == ["restart-chat", "box:upload", "box:script", "tunnel:plain"]
    assert _held() == {"enabled": False}
    assert "is not on" not in capsys.readouterr().out
    assert RemoteHooks.status() == 0 and "hooks: off" in capsys.readouterr().out
    world.events.clear()
    assert RemoteHooks.off() == 0 and world.events == []


@pytest.mark.parametrize("step", ["box", "tunnel"])
@pytest.mark.parametrize("case", ALONE)
def test_a_retry_after_a_failed_off_still_asks_the_box(world, capsys, case, step):  # noqa: F811
    _switch(ALONE[case])
    world.fail.add(step)
    for _ in range(2):
        assert RemoteHooks.off() == 1
        assert _held()["enabled"] is None, "closed for the listener, not confirmed for us"
        assert RemoteHooks.status() == 1
        assert "hooks: off" not in capsys.readouterr().out
    world.fail.clear()
    world.events.clear()
    assert RemoteHooks.off() == 0
    assert "box:upload" in world.events and _held() == {"enabled": False}


def test_off_is_not_done_while_the_switchs_name_has_dns_records(world, capsys):  # noqa: F811
    _listed(world, HOOKS)
    _switch(_on())
    before = list(world.records)
    for _ in range(2):
        assert RemoteHooks.off() == 1
        assert HOOKS in capsys.readouterr().out
        assert RemoteHooks.status() == 1
        capsys.readouterr()
    assert world.records == before, "nothing proves that they are ours: none is deleted"
    _unlist(world, HOOKS)
    assert RemoteHooks.off() == 0 and _held() == {"enabled": False}


@pytest.mark.parametrize("failure", ["box", "tunnel", "cloudflare"])
def test_the_switchs_second_name_survives_a_failed_off(world, capsys, failure):  # noqa: F811
    assert RemoteHooks.on() == 0
    _listed(world, OTHER)
    _switch(_on(OTHER))
    assert RemoteHooks.status() == 1
    assert OTHER in capsys.readouterr().out
    if failure == "cloudflare":
        world.cloudflare_delete_fails = True
    else:
        world.fail.add(failure)
    assert RemoteHooks.off() == 1
    world.fail.clear()
    world.cloudflare_delete_fails = False
    capsys.readouterr()
    # The first name closes now; the second still has a record, so this is no success.
    assert RemoteHooks.off() == 1
    assert OTHER in capsys.readouterr().out and _held()["name"] == OTHER
    assert not [r for r in world.records if r["name"] == HOOKS]
    _unlist(world, OTHER)
    assert RemoteHooks.off() == 0
    assert _held() == {"enabled": False}
    assert not {"hooks_name", "hooks_cleanup"} & set(RemoteSettings.read())


@pytest.mark.parametrize("fails", [True, False])
@pytest.mark.parametrize("active", [True, False])
@pytest.mark.parametrize("switch", [_on(), {"enabled": False}, None])
def test_off_asks_the_box_when_only_the_cleanup_record_has_the_name(
    world,  # noqa: F811
    capsys,
    switch,
    active,
    fails,
):
    assert RemoteHooks.on() == 0
    record = RemoteSettings.read()
    del record["hooks_name"]
    record["hooks_cleanup"]["active"] = active
    RemoteSettings.write(record)
    RemoteSettings.path(SWITCH).unlink()
    if switch is not None:
        _switch(switch)
    says_open = active or switch == _on()
    assert RemoteHooks.status() == (1 if says_open else 0)
    assert ("hooks: off" in capsys.readouterr().out) is not says_open
    world.events.clear()
    if fails and says_open:
        world.fail.add("box")
        for _ in range(2):
            assert RemoteHooks.off() == 1 and RemoteHooks.status() == 1
        world.fail.clear()
        world.events.clear()
    assert RemoteHooks.off() == 0
    assert ("box:upload" in world.events) is says_open
    assert "hooks_cleanup" not in RemoteSettings.read() and RemoteHooks.status() == 0


def test_a_cleanup_record_that_says_open_without_a_name_is_not_off(world, capsys):  # noqa: F811
    RemoteSettings.write({**RemoteSettings.read(), "hooks_cleanup": {"active": True}})
    assert RemoteHooks.status() == 1 and "hooks: off" not in capsys.readouterr().out
    assert RemoteHooks.off() == 1 and RemoteHooks.off() == 1


def test_no_other_command_writes_over_the_switchs_name(world, capsys):  # noqa: F811
    assert RemoteHooks.on() == 0
    _switch(_on(OTHER))
    before = RemoteSettings.path(SWITCH).read_bytes()
    uploads = len(world.uploads)
    assert RemoteHooks.on() == 1 and "remote hooks off" in capsys.readouterr().out
    world.cert = world.cert.replace("leaf-1", "leaf-2")
    crt, _ = RemotePublicCertificate.files(HOOKS)
    crt.write_text(world.cert, encoding="utf-8")
    assert RemoteHooks.renew(RemoteSettings.read()) is False
    assert RemoteSettings.path(SWITCH).read_bytes() == before and len(world.uploads) == uploads
    RemoteHooks.rollback_reopen(RemoteSettings.read(), HOOKS)
    assert _held() == {"enabled": None, "name": OTHER}


def test_a_full_switch_keeps_its_name_until_it_is_confirmed(world):  # noqa: F811
    switch = RemoteSettings.path(SWITCH)
    head, tail = b'{"enabled":true,"future":"', b'","name":"' + HOOKS.encode() + b'"}'
    switch.write_bytes(head + b"x" * (4096 - len(head) - len(tail)) + tail)
    world.fail.add("box")
    assert RemoteHooks.off() == 1
    assert switch.stat().st_size <= 4096
    assert _held()["enabled"] is None and _held()["name"] == HOOKS
    world.fail.clear()
    assert RemoteHooks.off() == 0
    assert "name" not in _held() and _held().get("enabled") is not True


@pytest.mark.parametrize("record", [None, "{", "[]", '{"hooks_name": "hooks.example.org"}'])
@pytest.mark.parametrize("switch", [_on(), {"enabled": False}, "{", None])
def test_without_a_usable_record_only_a_machine_never_set_up_is_off(
    world,  # noqa: F811
    capsys,
    record,
    switch,
):
    path = RemoteSettings.path("remote.json")
    path.unlink()
    if record is not None:
        path.write_text(record, encoding="utf-8")
    if switch is not None:
        _switch(switch)
    off = record is None and switch in (None, {"enabled": False})
    for _ in range(2):
        assert RemoteHooks.status() == (0 if off else 1)
        assert ("hooks: off" in capsys.readouterr().out) is off
        assert RemoteHooks.off() == (0 if off else 1)
        capsys.readouterr()
    if switch not in (None, {"enabled": False}):
        assert _held()["enabled"] is None, "the listener is closed all the same"
    if record is not None:
        assert path.read_text(encoding="utf-8") == record
    assert world.uploads == []


@pytest.mark.parametrize(
    "field", [{"hooks_name": ["x"]}, {"hooks_cleanup": "x"}, {"hooks_cleanup": {"name": 1}}]
)
def test_a_malformed_hooks_field_is_not_off(world, capsys, field):  # noqa: F811
    record = {**RemoteSettings.read(), **field}
    RemoteSettings.write(record)
    _switch(_on())
    assert RemoteHooks.status() == 1 and "hooks: off" not in capsys.readouterr().out
    assert RemoteHooks.off() == 1
    assert _held()["enabled"] is None and RemoteSettings.read() == record


def test_off_that_cannot_write_the_switch_is_not_done(world, monkeypatch):  # noqa: F811
    _switch(_on())
    write = RemoteSettings.write_private.__func__

    def full(cls, name, text):
        if name == SWITCH:
            raise OSError("disk full")
        return write(cls, name, text)

    with monkeypatch.context() as patch:
        patch.setattr(RemoteSettings, "write_private", classmethod(full))
        assert RemoteHooks.off() == 1
    assert _held()["enabled"] is True and RemoteHooks.off() == 0


@pytest.mark.parametrize("closes", [True, False])
def test_remote_remove_reads_the_switch_too(world, monkeypatch, closes):  # noqa: F811
    monkeypatch.setattr(RemoteBox, "remove", classmethod(lambda cls, *a, **k: True))
    monkeypatch.setattr(RemoteTunnel, "remove", classmethod(lambda cls: None))
    _switch(_on())
    if not closes:
        world.fail.add("box")
    assert RemoteAccess.remove(yes=True) == (0 if closes else 1)
    assert _held()["enabled"] is (False if closes else None)


def test_setup_for_another_box_closes_what_only_the_switch_says(setup_world):  # noqa: F811
    _switch(_on())
    setup_world.dead_boxes.add("the-box")
    assert RemoteAccess.setup(OTHER_BOX, yes=True) == 1
    assert OTHER_BOX not in setup_world.boxes and RemoteSettings.read()["dns_name"] == BOX
    setup_world.dead_boxes.clear()
    assert RemoteAccess.setup(OTHER_BOX, yes=True) == 0
    assert _held() == {"enabled": False}


@pytest.mark.xfail(strict=True, reason="bug #5095: the setup plan omits switch-only hooks closure")
def test_setup_plan_names_switch_only_hooks(setup_world, monkeypatch, capsys):  # noqa: F811
    _switch(_on())
    assert "hooks_name" not in RemoteSettings.read()
    monkeypatch.setattr("builtins.input", lambda prompt: "no")

    assert RemoteAccess.setup(OTHER_BOX) == 1

    output = capsys.readouterr().out
    assert "Nothing changed." in output
    assert _held() == _on()
    assert any(HOOKS in line and "close" in line.lower() for line in output.splitlines()), output


# -- what released versions leave ---------------------------------------------------------------------


@pytest.mark.parametrize("switch", [None, {"enabled": False}, {"later": 1}])
def test_a_name_that_is_off_in_both_files_is_off(world, capsys, switch):  # noqa: F811
    if switch is not None:
        _switch(switch)
    assert RemoteHooks.status() == 0 and "hooks: off" in capsys.readouterr().out
    assert RemoteHooks.off() == 0 and world.events == []
    assert RemoteHooks.off_if_on(RemoteSettings.read()) == 0 and world.events == []


def test_an_open_name_closes_in_one_run_as_before(world):  # noqa: F811
    assert RemoteHooks.on() == 0
    assert _held() == _on(), "the two files as `hooks on` leaves them"
    world.events.clear()
    assert RemoteHooks.off() == 0
    assert world.events[:4] == ["box:upload", "box:script", "tunnel:plain", "restart-chat"]
    assert _held() == {"enabled": False}
