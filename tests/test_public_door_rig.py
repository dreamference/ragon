"""The public door's rig proves itself (specs/DREAMFERENCE_RAGON_PUBLIC_DOOR.md, step S-2)."""

import os
import re
import secrets
import subprocess
import sys
from datetime import UTC, datetime, timedelta
from pathlib import Path
from types import SimpleNamespace

import pytest
from public_door_rig import (
    FAMILIES,
    LABEL,
    OPEN_FIREWALL,
    PREFIX,
    PUBLIC_DOOR,
    RELAY_PORTS,
    SWITCH,
    Keeper,
    PublicDoorRig,
    RigError,
    docker,
    leaf_of,
    leftovers,
    public_door,  # noqa: F401 - the fixture
    wait_for,
)

pytestmark = PUBLIC_DOOR
TITLE = "<title>Sign in"
CHILD_S = 180
both_families = pytest.mark.parametrize("family", FAMILIES)


@both_families
def test_client_gets_the_page_through_443(public_door: PublicDoorRig, family: str) -> None:  # noqa: F811
    page = public_door.page(public_door.client, family=family)
    assert page.status == 200
    assert page.url == f"https://{public_door.public_name}/auth/signin"
    assert TITLE in page.body
    assert page.leaf == public_door.primary_leaf()


@both_families
@pytest.mark.parametrize("port", RELAY_PORTS)
def test_firewall_refuses_the_relay(public_door: PublicDoorRig, port: str, family: str) -> None:  # noqa: F811
    """A machine without the firewall reaches the port, so the refusal is the firewall's."""
    box = public_door.box.at(family)
    assert public_door.authority.probe(box, port) == "open"
    assert public_door.client.probe(box, port) == "refused"


@both_families
def test_client_looks_up_names(public_door: PublicDoorRig, family: str) -> None:  # noqa: F811
    for transport in ("+notcp", "+tcp"):
        ask = ("dig", "+short", "+tries=1", transport, f"@{public_door.authority.at(family)}")
        for kind, address in (("A", "ipv4"), ("AAAA", "ipv6")):
            said = public_door.client.run(*ask, public_door.public_name, kind).stdout.decode()
            assert said == f"{public_door.box.at(address)}\n"


@both_families
def test_nothing_but_443_reaches_the_box(public_door: PublicDoorRig, family: str) -> None:  # noqa: F811
    """The client tries every port of the box; the box itself records what arrives."""
    with public_door.box_traffic() as recording:
        assert public_door.page(public_door.client, family=family).status == 200
        sweep = ("python3", "/rig/relay.py", "sweep", public_door.box.at(family))
        assert public_door.client.run(*sweep, timeout=120).stdout == b"swept\n"
    client = f"src host {public_door.client.at(family)}"
    assert public_door.packets(recording, f"{client} and tcp dst port 443")
    assert not public_door.packets(recording, f"{client} and (udp or tcp) and not tcp dst port 443")


@both_families
def test_model_answers_on_the_primary_only(public_door: PublicDoorRig, family: str) -> None:  # noqa: F811
    """Another machine reaches a listener on the primary's address, and not the model's port."""
    primary = public_door.primary
    assert b"mock-model" in primary.run("curl", "-sS", f"{public_door.model_url}/v1/models").stdout
    model = public_door.model_url.rsplit(":", 1)[1]
    other = primary.start("other", "python3", "/rig/relay.py", "serve", "8099/tcp")
    try:
        wait_for(lambda: "listening" in primary.log(other), "the other listener")
        assert public_door.authority.probe(primary.at(family), "8099/tcp") == "open"
        assert public_door.authority.probe(primary.at(family), f"{model}/tcp") == "refused"
    finally:
        primary.stop(other)


def test_recording_holds_the_name_and_not_the_page(public_door: PublicDoorRig) -> None:  # noqa: F811
    marker = f"rig-{secrets.token_hex(8)}"
    with public_door.box_traffic() as recording:
        page = public_door.page(public_door.client, f"/auth/signin?{marker}", "ipv4")
        assert TITLE in page.body
    client = f"host {public_door.client.address}"
    assert public_door.public_name.encode() in public_door.packets(
        recording, f"{client} and tcp port 443"
    )
    assert marker.encode() not in recording.data
    assert TITLE.encode() not in recording.data
    # The same reader finds the same marker where it does travel in the clear: on port 80.
    with public_door.box_traffic() as control:
        url = f"http://{public_door.box.address}/auth/signin?{marker}"
        public_door.authority.run("curl", "-sS", "--max-time", "5", url, check=False)
    assert marker.encode() in control.data


@both_families
def test_second_certificate_lets_the_box_read(public_door: PublicDoorRig, family: str) -> None:  # noqa: F811
    path = f"/auth/signin?rig-{secrets.token_hex(8)}"
    with public_door.box_opens_traffic():
        with public_door.box_log(path) as read:
            page = public_door.page(public_door.client, path, family)
        assert page.status == 200
        assert TITLE in page.body
        assert "Rig second authority" in page.issuer
        assert f"GET https://{public_door.public_name}{path}" in read[0]
    assert public_door.page(public_door.client, family=family).leaf == public_door.primary_leaf()


def test_primary_clock_moves_and_comes_back(public_door: PublicDoorRig) -> None:  # noqa: F811
    day = timedelta(days=1)
    try:
        public_door.move_primary_clock(40 * day)
        ahead = public_door.page(public_door.client).date - datetime.now(UTC)
        assert abs(ahead - 40 * day) < timedelta(minutes=1)
    finally:
        public_door.move_primary_clock(timedelta(0))
    now = public_door.page(public_door.client).date - datetime.now(UTC)
    assert abs(now) < timedelta(minutes=1)


def _caa(account: str, method: str = "http-01") -> tuple[str, str]:
    """The domain's two records: this account by one challenge, and no wildcard (PD-10)."""
    only = f"letsencrypt.org; validationmethods={method}; accounturi={account}"
    return f'@ CAA 0 issue "{only}"', '@ CAA 0 issuewild ";"'


def test_caa_record_stops_the_box(public_door: PublicDoorRig) -> None:  # noqa: F811
    """Without the records the box gets a certificate for the name; with them only the node does."""
    granted = public_door.box_orders_certificate()
    with public_door.box_opens_traffic(granted):
        page = public_door.page(public_door.client)
        assert page.status == 200
        # The client sees nothing wrong: the certificate is from the authority it trusts.
        assert page.leaf == leaf_of(granted) != public_door.primary_leaf()
    node, before = public_door.node_account(), public_door.primary_leaf()
    try:
        public_door.set_records(*_caa(node))
        public_door.order_certificate()
        public_door.restart_web()
        assert public_door.page(public_door.client).leaf == public_door.primary_leaf() != before
        box = public_door.box_account()
        assert f"to {box}: " not in public_door.authority_log()
        with pytest.raises(RigError, match="ended the exchange as invalid"):
            public_door.box_orders_certificate()
        refusal = f"CAA refuses {public_door.public_name} to {box}: no record of "
        assert refusal in public_door.authority_log()
        # The record decides, not who asks: the node is refused when it has the box's account in it,
        # or another challenge.
        for records in (_caa(box), _caa(node, "dns-01")):
            public_door.set_records(*records)
            with pytest.raises(RigError, match="ended the exchange as invalid"):
                public_door.order_certificate()
        public_door.set_records(*_caa(box))
        assert public_door.box_orders_certificate()
    finally:
        public_door.set_records()


def test_name_server_goes_silent_and_comes_back(public_door: PublicDoorRig) -> None:  # noqa: F811
    ask = ("dig", "+short", "+time=1", "+tries=1", public_door.public_name, "CAA")
    try:
        public_door.set_records('home CAA 0 issue ";"')
        assert public_door.primary.run(*ask).stdout == b'0 issue ";"\n'
        with public_door.names_are_silent():
            assert (
                b"no servers could be reached" in public_door.primary.run(*ask, check=False).stdout
            )
        assert public_door.primary.run(*ask).stdout == b'0 issue ";"\n'
    finally:
        public_door.set_records()
    assert public_door.primary.run(*ask).stdout == b""


@both_families
@pytest.mark.parametrize("place", ["loopback", "primary", "home"])
def test_box_lies_in_what_it_forwards(public_door: PublicDoorRig, place: str, family: str) -> None:  # noqa: F811
    """The primary is told an inside address, and the traffic stays closed to the box."""
    address = {
        "loopback": {"ipv4": "127.0.0.1", "ipv6": "::1"}[family],
        "primary": public_door.primary.at(family),
        "home": {"ipv4": "192.168.1.20", "ipv6": "fd12:3456:789a:1::20"}[family],
    }[place]
    # One page is two requests: the redirect and the sign-in.
    with public_door.public_log(2) as honest:
        public_door.page(public_door.client, family=family)
    assert {event["address"] for event in honest} == {public_door.client.at(family)}
    with public_door.box_lies(address), public_door.public_log(2) as lied:
        page = public_door.page(public_door.client, family=family)
        assert page.leaf == public_door.primary_leaf()
        # Nothing of the box ends the encryption here, so it has no second key.
        assert public_door.box.run("test", "-e", "/rig/second.pem", check=False).returncode == 1
    assert {event["address"] for event in lied} == {address}


def test_box_lies_in_headers(public_door: PublicDoorRig) -> None:  # noqa: F811
    """What the box writes is what the primary receives."""
    address = "192.168.1.20"
    said = {"X-Forwarded-For": address, "Forwarded": f"for={address}", "X-Ragon-Lan-Web": "1"}
    with public_door.primary_hears() as honest:
        assert public_door.page(public_door.client).status == 200
    assert f"host: {public_door.public_name}" in [line.lower() for line in honest]
    assert not {name.lower() for name in said} & {line.split(":")[0].lower() for line in honest}
    with public_door.box_lies(None, headers=said), public_door.primary_hears() as lied:
        assert public_door.page(public_door.client).status == 200
    assert {f"{name}: {value}".lower() for name, value in said.items()} <= {
        line.lower() for line in lied
    }


def test_box_lies_in_the_name(public_door: PublicDoorRig) -> None:  # noqa: F811
    """The real web service gets the box's header too: it refuses a name that is not its own."""
    with public_door.box_lies(None, headers={"Host": "other.test"}):
        assert public_door.page(public_door.client).status == 403


def _child(*tests: str, **settings: str) -> tuple[list[str], dict[str, str]]:
    """The command and the environment of tests of this file (all without a name) in an own pytest."""
    which = [f"{__file__}::{test}" for test in tests] or [__file__]
    command = [sys.executable, "-m", "pytest", "-p", "no:cacheprovider", "-rs", *which]
    env = {key: value for key, value in os.environ.items() if key != SWITCH} | settings
    return command, env


def _run(*tests: str, **settings: str) -> str:
    """What an own pytest printed."""
    command, env = _child(*tests, **settings)
    done = subprocess.run(
        command, env=env, capture_output=True, text=True, timeout=CHILD_S, check=False
    )
    return done.stdout


def _still_whole(rig: PublicDoorRig) -> bool:
    """Four machines and a network, and the page comes."""
    return len(leftovers(rig.id)) == 5 and rig.page(rig.client).status == 200


def test_open_firewall_fails_and_leaves_nothing(public_door: PublicDoorRig) -> None:  # noqa: F811
    """Red on purpose: with the firewall open the check fails, and its rig is removed all the same."""
    said = _run("test_firewall_refuses_the_relay", **{SWITCH: "1", OPEN_FIREWALL: "1"})
    cases = len(RELAY_PORTS) * len(FAMILIES)
    assert said.count("\nE       AssertionError: assert 'open' == 'refused'") == cases, said[-3000:]
    assert f"{cases} failed in" in said
    rig = re.search(r"public door rig ([0-9a-f]{12})\n", said)
    assert rig is not None
    assert leftovers(rig[1]) == []
    # The same look finds the rig of this file, which still runs.
    assert _still_whole(public_door)


@pytest.mark.parametrize("moment", ["creating", "ready"])
def test_killed_run_leaves_nothing(
    public_door: PublicDoorRig,  # noqa: F811
    tmp_path: Path,
    moment: str,
) -> None:
    """The network and the containers go although nothing of the killed run's own code runs."""
    command, env = _child("test_client_looks_up_names", **{SWITCH: "1", "TMPDIR": str(tmp_path)})
    env["PYTHONUNBUFFERED"] = "1"
    with subprocess.Popen(
        [*command, "-s"], env=env, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, text=True
    ) as run:
        try:
            assert run.stdout is not None
            lines = iter(run.stdout.readline, "")
            rig = next(line.split()[-1] for line in lines if "public door rig " in line)
            if moment == "ready":
                next(line for line in lines if "public door rig ready" in line)
            wait_for(lambda: bool(leftovers(rig)), "the first thing of the run")
            [record] = tmp_path.glob("ragon-pubdoor-*")
        finally:
            run.kill()
    # The record goes last, when Docker has confirmed that everything in it is gone.
    wait_for(lambda: not record.exists(), "the clean-up of the killed run")
    assert leftovers(rig) == []
    assert _still_whole(public_door)


def test_failed_start_removes_its_own_only(
    public_door: PublicDoorRig,  # noqa: F811
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """A name is taken: what was created before goes, what had the name stays, whatever the label."""
    second = PublicDoorRig()
    second.id, second.box.name = public_door.id, public_door.box.name
    before = set(leftovers(public_door.id))

    def no_logs() -> None:
        assert set(leftovers(public_door.id)) > before
        raise OSError("the logs cannot be read")

    monkeypatch.setattr(second, "_show_logs", no_logs)
    with pytest.raises(OSError, match="logs cannot be read") as raised:
        second.start()
    assert "is already in use by container" in str(raised.value.__context__)
    assert set(leftovers(public_door.id)) == before
    assert _still_whole(public_door)


def test_record_removes_what_a_killed_keeper_left() -> None:
    rig = secrets.token_hex(6)
    keeper = Keeper(rig)
    [network] = keeper.create(("network", ["--internal", f"--label={LABEL}={rig}", PREFIX + rig]))
    keeper.process.kill()
    keeper.process.wait()
    assert [network.startswith(one) for one in leftovers(rig)] == [True]
    keeper.remove()
    assert leftovers(rig) == []
    assert not Path(keeper.record).exists()


def test_authority_alone_holds_pebble_and_its_keys(public_door: PublicDoorRig) -> None:  # noqa: F811
    look = ("sh", "-c", "find / -xdev -path /proc -prune -o -iname '*pebble*' -print 2>/dev/null")
    found = {
        part.name: part.run(*look, user="root", check=False).stdout for part in public_door.parts
    }
    assert b"/opt/pebble" in found.pop(public_door.authority.name)
    assert set(found.values()) == {b""}


def test_skips_with_one_sentence_unless_asked() -> None:
    """Every test of the file, by its mark: none of them starts a pytest or looks at Docker."""
    said = _run(PATH="/nonexistent")
    found = re.search(r"collected (\d+) items", said)
    assert found is not None
    assert re.search(rf"^=+ {found[1]} skipped in ", said, re.MULTILINE), said[-3000:]
    reason = f"The public door's rig needs Docker on Linux; set {SWITCH}=1 to run it."
    skips = re.findall(r"^SKIPPED \[(\d+)\] \S+ (.*)$", said, re.MULTILINE)
    assert sum(int(count) for count, _ in skips) == int(found[1])
    assert {why for _, why in skips} == {reason}


def test_file_without_the_mark_skips_at_the_fixture(tmp_path: Path) -> None:
    """Unless asked: with no Docker to find, a look at it first would be a failure."""
    consumer = tmp_path / "test_consumer.py"
    consumer.write_text(
        "from public_door_rig import public_door\n\n\ndef test_page(public_door):\n    pass\n"
    )
    # The fixture imports this folder's conftest, which needs the repository's root.
    tests = Path(__file__).parent
    command, env = _child(PATH="/nonexistent", PYTHONPATH=f"{tests}:{tests.parent}")
    done = subprocess.run(
        [*command[:-1], str(consumer)],
        cwd=tmp_path,
        env=env,
        capture_output=True,
        text=True,
        timeout=CHILD_S,
        check=False,
    )
    assert re.search(r"^=+ 1 skipped\b", done.stdout, re.MULTILINE), done.stdout[-3000:]
    assert f"set {SWITCH}=1 to run it." in done.stdout


def test_missing_part_fails_when_asked() -> None:
    said = _run("test_client_looks_up_names", **{SWITCH: "1", "PATH": "/nonexistent"})
    assert "2 errors in" in said
    assert "needs a Linux machine with Docker" in said


def test_docker_guard_allows_the_modules_containers_only(
    request: pytest.FixtureRequest,
    public_door: PublicDoorRig,  # noqa: F811
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    import conftest

    def allowed(*words: str, node: object = request.node) -> bool:
        return conftest._throwaway_public_door(SimpleNamespace(node=node), ["docker", *words])

    local, mine = "--host=unix:///var/run/docker.sock", public_door.box.container
    form = (local, "exec", "-i", "--user=root")
    assert allowed(*form, "--env=A=b", mine, "true")
    # Another module's rig, which runs at the same time: each may use its own alone.
    module = pytest.Module.from_parent(request.session, path=Path(__file__).with_name("other.py"))
    other = SimpleNamespace(
        getparent=lambda _kind: module, get_closest_marker=request.node.get_closest_marker
    )
    theirs = "0123456789abcdef" * 4
    with conftest.register_public_door_containers(SimpleNamespace(node=other), [theirs]):
        assert allowed(*form, theirs, "true", node=other)
        assert not allowed(*form, theirs, "true")
        assert not allowed(*form, mine, "true", node=other)
    assert not allowed(*form, theirs, "true", node=other)
    # A name, a short id, another Docker, another option, another command.
    assert not allowed(*form, public_door.box.name, "true")
    assert not allowed(*form, f"{PREFIX}0-box", "true")
    assert not allowed(*form, mine[:12], "true")
    assert not allowed("exec", "-i", "--user=root", mine, "true")
    assert not allowed("--host=tcp://192.0.2.1:2375", *form[1:], mine, "true")
    assert not allowed(*form, "--privileged", mine, "true")
    assert not allowed(*form, "--env", mine, theirs, "true")
    assert not allowed(local, "rm", "--force", mine)
    with pytest.raises(AssertionError, match="real docker command"):
        docker("rm", "--force", theirs)
    monkeypatch.delenv(SWITCH)
    assert not allowed(*form, mine, "true")
