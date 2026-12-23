"""`ragon-admin node join` on a second machine that is a primary itself (tracker #1115).

The two machines and the stand-ins are those of `test_e2e_node_request.py`. Only the primary has
`node_pairing_v2` on: joining is its user's own request.
"""

import json
from contextlib import closing

import pytest

from dreamference.accounts.accounts_store import AccountsStore
from dreamference.node.cluster_name import ClusterName
from dreamference.vllm_server.model_gate import ModelGate
from tests.test_e2e_node_request import (  # noqa: F401 - `tools` and `world` are fixtures
    MEMBER,
    PASSWORD,
    Command,
    _assert_one_member,
    tools,
    world,
)

pytestmark = pytest.mark.loopback_ssh


class Join(Command):
    """`ragon-admin node join` on a terminal of the second machine."""

    verb = "join"


@pytest.fixture
def other(world):  # noqa: F811
    """The second machine as a primary with one person and one folder."""
    (world.home / ".config/dreamference/config.toml").unlink()
    data = world.home / ".local/share/dreamference"
    store = AccountsStore(data / "accounts/accounts.db", primary_name="other")
    with closing(store.db):
        user = store.create_user("ada", PASSWORD)
    folder = data / "users" / user["user_id"]
    folder.mkdir(parents=True)
    (folder / "notes.txt").write_text("kept as it is")
    settings = world.home / ".config/dreamference/node-advertise.json"
    settings.write_text(json.dumps({"auth": "primary"}))
    return world, data, settings


def _asked(world):  # noqa: F811
    command = Join(world)
    command.answer("Go on? [y/N]", "y")
    command.answer("Enter to cancel", "1")
    return command


def test_a_primary_joins_another_cluster_and_its_accounts_are_archived(other):
    world, data, settings = other  # noqa: F811
    database = (data / "accounts/accounts.db").read_bytes()
    command = _asked(world)
    command.code()
    assert json.loads(settings.read_text())["auth"] == "primary", "nothing before the approval"
    assert (data / "accounts/accounts.db").exists()
    world.approve()
    code, text = command.end()
    assert code == 0 and MEMBER in text and "archived in" in text, text
    _assert_one_member(world)
    assert "auth" not in json.loads(settings.read_text())
    assert json.loads(settings.read_text())["primary_cluster"] == "main"
    (kept,) = [path for path in (data / "cluster-archives").iterdir() if path.is_dir()]
    assert (kept / "accounts/accounts.db").read_bytes() == database
    assert [path.read_text() for path in kept.glob("users/*/notes.txt")] == ["kept as it is"]
    assert not (data / "accounts").exists() and not (data / "users").exists()


def test_a_join_the_primary_cannot_finish_leaves_this_primary_working(other):
    world, data, settings = other  # noqa: F811
    world.unreachable.touch()
    command = _asked(world)
    command.code()
    world.approve()
    code, text = command.end()
    assert code == 1 and "run `ragon-admin node join` again" in text, text
    assert json.loads(settings.read_text())["auth"] == "primary" and world.members() == []
    assert (data / "accounts/accounts.db").exists() and len(list(data.glob("users/*"))) == 1
    world.unreachable.unlink()
    code, text = Join(world).end()  # no question again: it was answered
    assert code == 0 and MEMBER in text, text
    _assert_one_member(world)
    assert not (data / "accounts").exists()


def test_a_primary_that_no_browse_shows_still_tells_the_name_of_its_cluster(other):
    """Joined by its address, or over an overlay: only the verified connection names the cluster."""
    world, _, settings = other  # noqa: F811
    ClusterName.set("lab")
    gate = world.bin.parent / "gate" / "node.json"
    told = {"cluster": ModelGate.node_info()["cluster"]}
    gate.write_text(json.dumps(json.loads(gate.read_text()) | told))
    command = _asked(world)
    command.code()
    (world.home / "bin/avahi-browse").write_text("#!/bin/sh\n")
    world.approve()
    code, text = command.end()
    assert code == 0 and MEMBER in text, text
    assert json.loads(settings.read_text())["primary_cluster"] == "lab"
