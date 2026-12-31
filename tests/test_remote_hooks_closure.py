"""`remote hooks` calls the name closed only when `remote.json` and `hooks.json` both say so.

A run that could not confirm it leaves enough behind for the next one: a retry that finds nothing to
do is not a confirmation. The stand-ins are those of `test_remote_hooks`.
"""

import json

import pytest

from dreamference.cli.dreamference_cli_controller import main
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
    assert RemoteHooks.off_if_on() == 0 and world.events == []


def test_an_open_name_closes_in_one_run_as_before(world):  # noqa: F811
    assert RemoteHooks.on() == 0
    assert _held() == _on(), "the two files as `hooks on` leaves them"
    world.events.clear()
    assert RemoteHooks.off() == 0
    assert world.events[:4] == ["box:upload", "box:script", "tunnel:plain", "restart-chat"]
    assert _held() == {"enabled": False}


# -- what the two commands say of a name they close, or cannot close (#5095) --------------------------


def _ragon_admin(*args):
    """The exit status of `ragon-admin remote …`, through the command line's own parser."""
    with pytest.raises(SystemExit) as ended:
        main(["remote", *args])
    return int(ended.value.code or 0)


def _planned(out):
    """The hooks names in the plan of `remote setup`, in its order."""
    mark = "close the hooks name "
    lines = [line for line in out.splitlines() if line.startswith(f"  On {BOX}: {mark}")]
    return [line.partition(mark)[2] for line in lines]


def _plan(monkeypatch, capsys, box=OTHER_BOX):
    """The names that `remote setup` lists to a person who then answers no."""
    capsys.readouterr()
    with monkeypatch.context() as patch:
        patch.setattr("builtins.input", lambda *_: "n")
        assert _ragon_admin("setup", box) == 1
    out = capsys.readouterr().out
    assert "Nothing changed." in out
    return _planned(out)


def _without_zone(patch):
    """Cloudflare answers, and holds no zone for any name."""
    answers = RemotePublicCertificate._cloudflare.__func__

    def cloudflare(cls, method, path, body=None):
        if path.startswith("/zones?name="):
            return 200, {"result": []}
        return answers(cls, method, path, body)

    patch.setattr(RemotePublicCertificate, "_cloudflare", classmethod(cloudflare))


@pytest.mark.xfail(strict=True, reason="bug #5095: what setup shows and closes, and what off says")
def test_the_setup_plan_lists_a_name_that_only_the_switch_has(
    setup_world,  # noqa: F811
    monkeypatch,
    capsys,
):
    _switch(_on(OTHER))
    assert _plan(monkeypatch, capsys) == [f"{OTHER!a}"], "the plan leaves out the switch's name"
    assert _held() == _on(OTHER) and setup_world.uploads == []
    assert _ragon_admin("setup", OTHER_BOX, "--yes") == 0
    assert f"The hooks name {OTHER!a} belongs to {BOX}" in capsys.readouterr().out
    assert _held() == {"enabled": False}


@pytest.mark.xfail(strict=True, reason="bug #5095: what setup shows and closes, and what off says")
def test_the_setup_plan_lists_both_names_when_the_files_differ(
    setup_world,  # noqa: F811
    monkeypatch,
    capsys,
):
    assert _ragon_admin("hooks", "on") == 0
    _switch(_on(OTHER))
    planned = _plan(monkeypatch, capsys)
    assert planned == [HOOKS, f"{OTHER!a}"], "the plan leaves out one of two names"
    # The closing goes by the same names: a DNS record of either one stops it.
    _listed(setup_world, OTHER)
    assert _ragon_admin("setup", OTHER_BOX, "--yes") == 1
    assert f"The hooks name {' and '.join(planned)} belongs to {BOX}" in capsys.readouterr().out
    _unlist(setup_world, OTHER)
    assert _ragon_admin("setup", OTHER_BOX, "--yes") == 0
    assert _held() == {"enabled": False}
    assert not [r for r in setup_world.records if r["name"] in (HOOKS, OTHER)]


@pytest.mark.xfail(strict=True, reason="bug #5095: what setup shows and closes, and what off says")
def test_the_setup_plan_lists_a_name_that_only_the_cleanup_record_has(
    setup_world,  # noqa: F811
    monkeypatch,
    capsys,
):
    assert _ragon_admin("hooks", "on") == 0
    RemoteSettings.write({k: v for k, v in RemoteSettings.read().items() if k != "hooks_name"})
    RemoteSettings.path(SWITCH).unlink()
    assert _plan(monkeypatch, capsys) == [HOOKS], "the plan leaves out the cleanup record's name"
    assert _ragon_admin("setup", OTHER_BOX, "--yes") == 0
    assert f"{HOOKS} is closed" in capsys.readouterr().out


@pytest.mark.xfail(strict=True, reason="bug #5095: what setup shows and closes, and what off says")
def test_the_setup_plan_lists_an_open_switch_without_a_name(
    setup_world,  # noqa: F811
    monkeypatch,
    capsys,
):
    _switch({"enabled": True, "port": 3110})
    planned = _plan(monkeypatch, capsys)
    assert planned == ["in hooks.json"], "the plan leaves out a switch without a name"
    assert _ragon_admin("setup", OTHER_BOX, "--yes") == 0
    assert _held() == {"enabled": False}


def test_the_setup_plan_lists_no_hooks_name_that_stays_as_it_is(
    setup_world,  # noqa: F811
    monkeypatch,
    capsys,
):
    _switch({"enabled": False, "name": OTHER})
    assert _plan(monkeypatch, capsys) == [], "both files say closed"
    _switch(_on())
    assert _plan(monkeypatch, capsys, BOX) == [], "the same box keeps its name"


@pytest.mark.xfail(strict=True, reason="bug #5095: what setup shows and closes, and what off says")
def test_off_names_the_field_of_a_cleanup_record_without_a_name(world, capsys):  # noqa: F811
    assert _ragon_admin("hooks", "on") == 0
    record = RemoteSettings.read()
    del record["hooks_cleanup"]["name"]
    RemoteSettings.write(record)
    capsys.readouterr()
    assert _ragon_admin("hooks", "off") == 1
    out = capsys.readouterr().out
    advice = (
        f"set `hooks_name` and `hooks_cleanup.name` to the hooks name (hooks_name says {HOOKS!a})"
    )
    assert advice in out, "off does not say which field to mend"
    assert "Restore remote.json" not in out and RemoteSettings.read() == record
    # Done as told, the refusal ends, and what `on` made is taken back.
    record["hooks_cleanup"]["name"] = HOOKS
    RemoteSettings.write(record)
    world.events.clear()
    assert _ragon_admin("hooks", "off") == 0
    assert "box:upload" in world.events and not [r for r in world.records if r["name"] == HOOKS]
    assert not {"hooks_name", "hooks_cleanup"} & set(RemoteSettings.read())


@pytest.mark.xfail(strict=True, reason="bug #5095: what setup shows and closes, and what off says")
def test_off_says_how_to_go_on_without_a_cleanup_record_that_lacks_more_than_the_name(
    world,  # noqa: F811
    capsys,
):
    record = {**RemoteSettings.read(), "hooks_cleanup": {"active": True}}
    RemoteSettings.write(record)
    _switch(_on())
    _listed(world, HOOKS)
    before = list(world.records)
    assert _ragon_admin("hooks", "off") == 1
    out = capsys.readouterr().out
    first = f"first set `hooks_name` to the hooks name (hooks.json says {HOOKS!a})"
    assert first in out, "off does not say how to go on without the cleanup record"
    assert out.index(first) < out.index("take `hooks_cleanup` out"), (
        "the name has to be there first"
    )
    # Nothing proves whose DNS records they are: a made-up marker would only hide them.
    assert "marker" not in out and RemoteSettings.read() == record
    record["hooks_name"] = HOOKS
    del record["hooks_cleanup"]
    RemoteSettings.write(record)
    assert _ragon_admin("hooks", "off") == 1
    assert "delete these DNS records in Cloudflare by hand" in capsys.readouterr().out
    assert world.records == before and RemoteSettings.read() == record
    _unlist(world, HOOKS)
    world.events.clear()
    assert _ragon_admin("hooks", "off") == 0
    assert "box:upload" in world.events and _held() == {"enabled": False}


@pytest.mark.xfail(strict=True, reason="bug #5095: what setup shows and closes, and what off says")
def test_off_offers_no_name_that_is_not_one_for_a_cleanup_record(world, capsys):  # noqa: F811
    RemoteSettings.write({**RemoteSettings.read(), "hooks_cleanup": {"active": True}})
    for switch in ({"enabled": False}, _on("../../x"), _on(BOX)):
        _switch(switch)
        assert _ragon_admin("hooks", "off") == 1
        out = capsys.readouterr().out
        assert "to the hooks name (the host in the skill URL)" in out, (
            "off does not say where it is"
        )
        assert "../../x" not in out and BOX not in out


@pytest.mark.xfail(strict=True, reason="bug #5095: what setup shows and closes, and what off says")
def test_off_says_that_the_zone_of_the_switchs_name_was_not_found(
    world,  # noqa: F811
    monkeypatch,
    capsys,
):
    _switch(_on())
    why = f"The DNS zone of {HOOKS} could not be found"
    with monkeypatch.context() as patch:
        _without_zone(patch)
        assert _ragon_admin("hooks", "off") == 1
        out = capsys.readouterr().out
        assert why in out, "off does not say why the switch's name is not closed"
        assert out.index(why) < out.index(f"Not closed: the DNS and CAA records of {HOOKS}")
        assert _held() == {"enabled": None, "name": HOOKS}, "still to be confirmed"
    assert _ragon_admin("hooks", "off") == 0
    assert why not in capsys.readouterr().out and _held() == {"enabled": False}


@pytest.mark.xfail(strict=True, reason="bug #5095: what setup shows and closes, and what off says")
def test_off_says_that_the_zone_of_the_recorded_name_was_not_found(
    world,  # noqa: F811
    monkeypatch,
    capsys,
):
    assert _ragon_admin("hooks", "on") == 0
    before = list(world.records)
    capsys.readouterr()
    why = f"The DNS zone of {HOOKS} could not be found"
    with monkeypatch.context() as patch:
        _without_zone(patch)
        assert _ragon_admin("hooks", "off") == 1
        out = capsys.readouterr().out
        assert why in out, "off does not say why the recorded name is not closed"
        assert "Not closed: the DNS and CAA records" in out
        assert world.records == before and RemoteSettings.read()["hooks_name"] == HOOKS
    assert _ragon_admin("hooks", "off") == 0
    assert not [r for r in world.records if r["name"] == HOOKS]


# -- only what was shown is closed, and only a confirmed name is called closed (#5095) ----------------

WRONG = "hook.example.org"  # a DNS name that `on` could have opened here, and did not
BY_HAND = "delete these DNS records in Cloudflare by hand"


def _setup_while(monkeypatch, change, box=OTHER_BOX):
    """`remote setup` answered with yes, after `change` was made while its question was open."""

    def answer(*_):
        change()
        return "y"

    with monkeypatch.context() as patch:
        patch.setattr("builtins.input", answer)
        return _ragon_admin("setup", box)


def _state():
    """Both files as they are on the disk; None for one that is not there."""
    paths = [RemoteSettings.path(name) for name in ("remote.json", SWITCH)]
    return [path.read_bytes() if path.exists() else None for path in paths]


def _recorded_as(name, journal=True):
    """After `on`: the record names another host than the one it opened, and nothing else tells."""
    record = RemoteSettings.read()
    record["hooks_name"] = name
    if journal:
        record["hooks_cleanup"]["name"] = name
    else:
        del record["hooks_cleanup"]
    RemoteSettings.write(record)
    RemoteSettings.path(SWITCH).unlink()


def _without_caa(patch):
    """Cloudflare lists the addresses of a name and fails on its CAA records."""
    answers = RemotePublicCertificate._cloudflare.__func__

    def cloudflare(cls, method, path, body=None):
        return (500, {}) if "type=CAA" in path else answers(cls, method, path, body)

    patch.setattr(RemotePublicCertificate, "_cloudflare", classmethod(cloudflare))


@pytest.mark.xfail(strict=True, reason="bug #5095: what setup shows and closes, and what off says")
def test_setup_closes_no_name_that_came_while_it_asked(
    setup_world,  # noqa: F811
    monkeypatch,
    capsys,
):
    assert _ragon_admin("hooks", "on") == 0
    after = []

    def change():
        _switch(_on(OTHER))
        after.extend([_state(), len(setup_world.uploads), list(setup_world.records)])

    capsys.readouterr()
    status = _setup_while(monkeypatch, change)
    out = capsys.readouterr().out
    assert _planned(out) == [HOOKS], "the person was shown the one name"
    assert [_state(), len(setup_world.uploads), setup_world.records] == after, (
        "setup closed a name it had not shown"
    )
    assert status == 1 and "nothing was changed" in out
    new = out.partition("nothing was changed")[2]
    assert f"{OTHER!a}" in new and "run `ragon-admin remote setup` again" in new
    # Shown the second time, both are closed.
    assert _plan(monkeypatch, capsys) == [HOOKS, f"{OTHER!a}"]
    assert _ragon_admin("setup", OTHER_BOX, "--yes") == 0
    assert _held() == {"enabled": False}


@pytest.mark.xfail(strict=True, reason="bug #5095: what setup shows and closes, and what off says")
def test_setup_closes_nothing_on_a_box_it_did_not_show(
    setup_world,  # noqa: F811
    monkeypatch,
    capsys,
):
    assert _ragon_admin("hooks", "on") == 0
    third = "third.example.org"
    after = []

    def change():
        RemoteSettings.write({**RemoteSettings.read(), "dns_name": third})
        after.extend([_state(), len(setup_world.uploads), list(setup_world.records)])

    capsys.readouterr()
    status = _setup_while(monkeypatch, change)
    out = capsys.readouterr().out
    assert [_state(), len(setup_world.uploads), setup_world.records] == after, (
        "setup went on with an old box it had not shown"
    )
    assert status == 1 and third in out.partition("nothing was changed")[2]


@pytest.mark.xfail(strict=True, reason="bug #5095: what setup shows and closes, and what off says")
def test_setup_stops_when_a_shown_name_went_while_it_asked(
    setup_world,  # noqa: F811
    monkeypatch,
    capsys,
):
    _switch(_on(OTHER))
    after = []

    def change():
        _switch({"enabled": False})
        after.extend([_state(), len(setup_world.uploads)])

    status = _setup_while(monkeypatch, change)
    out = capsys.readouterr().out
    assert [_state(), len(setup_world.uploads)] == after, (
        "setup went on with a plan that was no longer true"
    )
    assert status == 1 and "nothing was changed" in out


@pytest.mark.xfail(strict=True, reason="bug #5095: what setup shows and closes, and what off says")
def test_off_keeps_the_cleanup_record_of_a_name_that_nothing_confirms(
    world,  # noqa: F811
    capsys,
):
    assert _ragon_admin("hooks", "on") == 0
    _recorded_as(WRONG)
    before = list(world.records)
    marker = RemoteSettings.read()["hooks_cleanup"]["marker"]
    capsys.readouterr()
    for _ in range(2):  # a repeated `off` confirms nothing either
        status = _ragon_admin("hooks", "off")
        out = capsys.readouterr().out
        assert status == 1, "off calls a name closed that it only guessed"
        record = RemoteSettings.read()
        assert record["hooks_name"] == WRONG and record["hooks_cleanup"]["marker"] == marker
        assert f"confirms {WRONG}" in out and "trusted copy of remote.json" in out
        assert marker in out, "by it ragon's records are known in Cloudflare"
        assert BY_HAND not in out and world.records == before
    assert world.unit_hooks[-1] is False, "the box and the tunnel are closed all the same"
    # With the original name, `off` takes back what `on` made.
    record["hooks_name"] = record["hooks_cleanup"]["name"] = HOOKS
    RemoteSettings.write(record)
    assert _ragon_admin("hooks", "off") == 0
    assert not [r for r in world.records if r["name"] == HOOKS]
    assert not {"hooks_name", "hooks_cleanup"} & set(RemoteSettings.read())


@pytest.mark.xfail(strict=True, reason="bug #5095: what setup shows and closes, and what off says")
def test_the_step_that_off_names_clears_a_name_that_nothing_confirms(
    world,  # noqa: F811
    capsys,
):
    assert _ragon_admin("hooks", "on") == 0
    _recorded_as(WRONG)
    capsys.readouterr()
    world.fail.add("box")
    assert _ragon_admin("hooks", "off") == 1
    step = "take `hooks_name` and `hooks_cleanup` out of remote.json"
    assert step not in capsys.readouterr().out, "the box may still be open"
    world.fail.clear()
    assert _ragon_admin("hooks", "off") == 1, "a guessed name is closed once the box answers"
    assert step in capsys.readouterr().out, "off does not name the step that clears the state"
    record = RemoteSettings.read()
    RemoteSettings.write(
        {k: v for k, v in record.items() if k not in ("hooks_name", "hooks_cleanup")}
    )
    assert _ragon_admin("hooks", "off") == 0
    assert RemoteHooks.status() == 0


@pytest.mark.xfail(strict=True, reason="bug #5095: what setup shows and closes, and what off says")
def test_off_tells_nobody_to_delete_the_records_of_a_name_that_nothing_confirms(
    world,  # noqa: F811
    capsys,
):
    assert _ragon_admin("hooks", "on") == 0
    _recorded_as(WRONG, journal=False)
    _listed(world, WRONG)
    before = list(world.records)
    capsys.readouterr()
    assert _ragon_admin("hooks", "off") == 1
    out = capsys.readouterr().out
    assert BY_HAND not in out, "off tells a person to delete the records of a guessed name"
    assert f"confirms {WRONG}" in out and world.records == before
    # Without records it is no more certain that the name was the one.
    _unlist(world, WRONG)
    assert _ragon_admin("hooks", "off") == 1
    assert RemoteSettings.read()["hooks_name"] == WRONG


@pytest.mark.xfail(strict=True, reason="bug #5095: what setup shows and closes, and what off says")
def test_off_keeps_the_relays_certificate_when_its_name_was_recorded(world):  # noqa: F811
    assert _ragon_admin("hooks", "on") == 0
    RemoteSettings.write({**RemoteSettings.read(), "relay_name": OTHER})
    _recorded_as(OTHER, journal=False)
    leaf, _ = RemotePublicCertificate.files(OTHER)
    leaf.write_text("relay", encoding="utf-8")
    status = _ragon_admin("hooks", "off")
    assert leaf.exists(), "off deleted the certificate of the relay"
    assert status == 1 and RemoteSettings.read()["hooks_name"] == OTHER


def test_off_keeps_the_state_while_the_dns_cannot_be_read(
    world,  # noqa: F811
    monkeypatch,
    capsys,
):
    """The marker is the only proof here, and a list that failed does not say it is not there."""
    world.fail.add("lego")
    assert _ragon_admin("hooks", "on") == 1
    world.fail.clear()
    marked = [r for r in world.records if r["name"] == HOOKS]
    assert marked and "hooks_cleanup" in RemoteSettings.read()
    for record in marked:
        record["type"] = "CAA"  # the one list that fails is the one that has it
    capsys.readouterr()
    with monkeypatch.context() as patch:
        _without_caa(patch)
        assert _ragon_admin("hooks", "off") == 1
    out = capsys.readouterr().out
    assert "hooks_cleanup" in RemoteSettings.read()
    assert "out of remote.json" not in out, "an unread list is no reason to clear the state"
    assert _ragon_admin("hooks", "off") == 0
    assert not [r for r in world.records if r["name"] == HOOKS]


def test_a_name_that_only_the_marker_confirmed_stays_confirmed_after_a_failed_off(
    world,  # noqa: F811
):
    world.fail.add("lego")
    assert _ragon_admin("hooks", "on") == 1
    RemoteSettings.write({**RemoteSettings.read(), "hooks_name": HOOKS})
    world.fail.clear()
    world.fail.add("box")
    assert _ragon_admin("hooks", "off") == 1
    assert not [r for r in world.records if r["name"] == HOOKS], "the marked records are gone"
    world.fail.clear()
    assert _ragon_admin("hooks", "off") == 0, "the proof went with the first try"
    assert _held() == {"enabled": False}
    assert not {"hooks_name", "hooks_cleanup"} & set(RemoteSettings.read())


@pytest.mark.xfail(strict=True, reason="bug #5095: what setup shows and closes, and what off says")
def test_the_plan_and_the_closing_escape_a_recorded_name(
    setup_world,  # noqa: F811
    monkeypatch,
    capsys,
):
    odd = "hooks.example.org\x1b[2K\r"
    RemoteSettings.write({**RemoteSettings.read(), "hooks_name": odd})
    planned = _plan(monkeypatch, capsys)
    assert planned == [f"{odd!a}"], "the plan prints a recorded name as it is"
    assert _ragon_admin("setup", OTHER_BOX, "--yes") == 1
    out = capsys.readouterr().out
    assert "\x1b" not in out and "\r" not in out
    assert f"confirms {odd!a}" in out
