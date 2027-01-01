"""A box that `remote setup` began to change stays known until it is clean or on record (tracker #6173).

The real `setup` and `remove` with the stand-ins of `test_remote_access`; no box and no network.
"""

import pytest

from dreamference.remote import RemoteAccess, RemoteBox, RemoteControlPlane, RemoteSettings
from dreamference.remote.remote_access import ABSENT
from dreamference.remote.remote_node_peer import RemoteNodePeer
from dreamference.remote.remote_public_certificate import RemotePublicCertificate
from dreamference.remote.remote_tunnel import RemoteTunnel
from tests.test_remote_access import seams  # noqa: F401 - fixture

# A change of the relay box first looks at it over ssh.
pytestmark = pytest.mark.usefixtures("box_may_change")

FIRST, SECOND = "first.example.org", "second.example.org"
NOTE = "box-unfinished.json"


class Boxes:
    """The relay boxes: which answer, which let setup finish, and which were asked to go."""

    def __init__(self) -> None:
        self.unreachable: set[str] = set()
        self.breaking: set[str] = set()
        self.removals: list[str] = []

    def removed(self) -> list[str]:
        asked, self.removals = self.removals, []
        return asked


@pytest.fixture
def boxes(monkeypatch, seams):  # noqa: F811
    boxes = Boxes()

    def deploy(cls, name, *_args, ssh_to=None, **_kwargs):
        return (ssh_to or name) not in boxes.breaking

    def remove(cls, name, ssh_to=None):
        boxes.removals.append(ssh_to or name)
        return (ssh_to or name) not in boxes.unreachable

    monkeypatch.setattr(RemoteBox, "deploy", classmethod(deploy))
    monkeypatch.setattr(RemoteBox, "remove", classmethod(remove))
    for owner, name, answer in (
        (RemoteTunnel, "remove", None),
        (RemoteTunnel, "state", ABSENT),
        (RemoteControlPlane, "stop", True),
        (RemoteControlPlane, "remove_proxy", None),
        (RemotePublicCertificate, "remove_timer", None),
        (RemoteNodePeer, "leave", True),
        (RemoteAccess, "_refresh_gate_leaf", True),
    ):
        monkeypatch.setattr(owner, name, classmethod(lambda cls, *_a, _said=answer, **_k: _said))
    return boxes


def _set_up(name: str, *, box_only: bool, ssh_to: str | None = None) -> int:
    return RemoteAccess.setup(
        name, ssh_to=ssh_to, ca_scope="example.org", box_only=box_only, yes=True
    )


@pytest.mark.parametrize("box_only", [False, True])
@pytest.mark.parametrize("purge", [False, True])
def test_a_box_whose_first_setup_failed_is_cleaned_by_remove(boxes, box_only, purge):
    boxes.breaking = {"the-box"}
    assert _set_up(FIRST, box_only=box_only, ssh_to="the-box") == 1
    assert RemoteSettings.read() is None, "no record names the box"
    assert RemoteAccess.remove(purge=purge, yes=True) == 0
    assert boxes.removed() == ["the-box"]
    assert not RemoteSettings.path(NOTE).exists()


@pytest.mark.parametrize("on_record", [False, True])
def test_a_purge_that_does_not_reach_the_box_can_be_run_again(boxes, capsys, on_record):
    boxes.breaking = set() if on_record else {FIRST}
    assert _set_up(FIRST, box_only=True) == (0 if on_record else 1)
    boxes.unreachable = {FIRST}
    for _ in range(2):
        capsys.readouterr()
        assert RemoteAccess.remove(purge=True, yes=True) == 1
        said = capsys.readouterr().out
        assert boxes.removed() == [FIRST] and "✅" not in said
        assert str(RemoteSettings.path(NOTE)) in said, "how to give up a box that is gone for good"
    boxes.unreachable = set()
    assert RemoteAccess.remove(purge=True, yes=True) == 0
    assert boxes.removed() == [FIRST] and not RemoteSettings.path(NOTE).exists()


def test_a_later_setup_of_another_box_keeps_the_unfinished_one(boxes):
    boxes.breaking = {FIRST}
    assert _set_up(FIRST, box_only=True) == 1
    assert _set_up(SECOND, box_only=True) == 0
    assert RemoteAccess.remove(yes=True) == 0
    assert sorted(boxes.removed()) == [FIRST, SECOND]


@pytest.mark.parametrize("box_only", [False, True])
def test_a_setup_that_ends_well_forgets_that_boxs_note(boxes, box_only):
    boxes.breaking = {FIRST}
    assert _set_up(FIRST, box_only=True) == 1
    boxes.breaking = set()
    assert _set_up(FIRST, box_only=box_only) == 0
    assert not RemoteSettings.path(NOTE).exists(), "the record names it now"


def test_a_note_that_cannot_be_used_is_said_and_kept(boxes, capsys):
    RemoteSettings.write_private(NOTE, "{")
    assert RemoteAccess.remove(purge=True, yes=True) == 1
    assert str(RemoteSettings.path(NOTE)) in capsys.readouterr().out
    assert RemoteSettings.path(NOTE).read_text(encoding="utf-8") == "{"
    assert _set_up(FIRST, box_only=True) == 1, "a setup writes nothing over it"
    assert RemoteSettings.path(NOTE).read_text(encoding="utf-8") == "{"


def test_a_purge_keeps_the_record_of_an_unreached_box_that_the_note_cannot_take(boxes):
    assert _set_up(FIRST, box_only=True) == 0
    RemoteSettings.write_private(NOTE, "{")
    boxes.unreachable = {FIRST}
    assert RemoteAccess.remove(purge=True, yes=True) == 1
    assert RemoteSettings.read()["dns_name"] == FIRST, "nothing else names the box"
