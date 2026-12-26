"""HooksCertificate: what it marks, what it journals before deleting, what it refuses to read."""

import pytest

from dreamference.remote import hooks_certificate as hc
from dreamference.remote.hooks_certificate import HooksCertificate
from dreamference.remote.remote_public_certificate import RemotePublicCertificate
from dreamference.remote.remote_settings import RemoteSettings

NAME = "hooks.example.test"
MARKER = "ragon-hooks-marker"


@pytest.fixture
def world(monkeypatch):
    state = SimpleState()
    monkeypatch.setattr(RemoteSettings, "read", classmethod(lambda cls: state.settings))
    monkeypatch.setattr(
        RemoteSettings, "write", classmethod(lambda cls, record: state.writes.append(record))
    )

    def cloudflare(cls, method, path, body=None):
        state.calls.append((method, path, body))
        return state.reply

    monkeypatch.setattr(RemotePublicCertificate, "_cloudflare", classmethod(cloudflare))
    monkeypatch.setattr(
        RemotePublicCertificate,
        "_delete_record",
        classmethod(lambda cls, zone, record: state.deletes.append(record["id"]) or 200),
    )
    return state


class SimpleState:
    def __init__(self):
        self.settings = {hc.JOURNAL: {"name": NAME, "marker": MARKER, "removed": {}}}
        self.writes, self.calls, self.deletes = [], [], []
        self.reply = (200, {})


def test_a_create_without_a_journal_or_for_another_name_is_refused_unsent(world):
    body = {"type": "A", "name": NAME}
    world.settings = {}
    assert HooksCertificate._cloudflare("POST", "/zones/z/dns_records", body) == (0, {})
    world.settings = {hc.JOURNAL: {"name": "other.example.test", "marker": MARKER}}
    assert HooksCertificate._cloudflare("POST", "/zones/z/dns_records", body) == (0, {})
    assert HooksCertificate._cloudflare("POST", "/zones/z/dns_records", None) == (0, {})
    assert world.calls == []


def test_a_create_for_the_journalled_name_carries_the_marker_as_its_comment(world):
    body = {"type": "A", "name": NAME, "comment": "mine"}
    assert HooksCertificate._cloudflare("POST", "/zones/z/dns_records", body)[0] == 200
    assert world.calls[0][2] == {**body, "comment": MARKER}
    assert body["comment"] == "mine"


@pytest.mark.parametrize(
    "response",
    [
        {"result": "nope"},
        {"result": [{"id": "a"}], "result_info": {"total_count": 2}},
        {"result": [{"id": "a"}], "result_info": "bad"},
        {"result": [{"name": "no-id"}]},
        {"result": ["not-a-dict"]},
        {"result": [{"id": str(i)} for i in range(hc.MAX_RECORDS + 1)]},
    ],
)
def test_an_incomplete_or_oversized_record_list_is_not_trusted(world, response):
    world.reply = (200, response)
    assert HooksCertificate._cloudflare("GET", "/zones/z/dns_records?type=A") == (0, {})


def test_a_complete_record_list_and_other_reads_pass_through(world):
    good = {"result": [{"id": "a"}], "result_info": {"total_count": 1}}
    world.reply = (200, good)
    assert HooksCertificate._cloudflare("GET", "/zones/z/dns_records?type=A") == (200, good)
    world.reply = (200, {"result": "anything"})
    assert HooksCertificate._cloudflare("GET", "/zones?name=x")[0] == 200


def test_the_payload_keeps_only_provider_fields_and_data_replaces_content():
    record = {"id": "r", "zone_id": "z", "type": "CAA", "name": NAME, "content": "c", "ttl": 1}
    assert HooksCertificate._payload(record) == {
        "type": "CAA", "name": NAME, "content": "c", "ttl": 1,
    }  # fmt: skip
    record["data"] = {"tag": "issue"}
    assert "content" not in HooksCertificate._payload(record)
    assert HooksCertificate._payload(record)["data"] == {"tag": "issue"}


def test_a_foreign_record_is_never_deleted(world):
    assert HooksCertificate._delete_record("z", {"id": "r", "name": "other.test"}) == 0
    world.settings = {}
    assert HooksCertificate._delete_record("z", {"id": "r", "name": NAME}) == 0
    assert world.deletes == []


def test_a_displaced_record_is_journalled_before_it_is_deleted(world):
    record = {"id": "r1", "type": "A", "name": NAME, "content": "1.2.3.4", "comment": "before"}
    assert HooksCertificate._delete_record("z", record) == 200
    assert world.writes[0][hc.JOURNAL]["removed"] == {
        "r1": {"type": "A", "name": NAME, "content": "1.2.3.4", "comment": "before"}
    }
    assert world.deletes == ["r1"]


def test_our_own_marked_record_is_deleted_without_a_journal_entry(world):
    record = {"id": "r2", "type": "A", "name": NAME, "comment": MARKER}
    assert HooksCertificate._delete_record("z", record) == 200
    assert world.writes == [] and world.deletes == ["r2"]


def test_a_full_journal_blocks_a_new_deletion_but_not_a_journalled_one(world):
    saved = {"type": "A", "name": NAME, "content": "192.0.2.9"}
    removed = {str(i): saved for i in range(hc.MAX_RECORDS)}
    world.settings[hc.JOURNAL]["removed"] = removed
    assert HooksCertificate._delete_record("z", {"id": "new", **saved}) == 0
    assert world.deletes == []
    assert HooksCertificate._delete_record("z", {"id": "5", "name": NAME}) == 200
    assert world.deletes == ["5"]


@pytest.mark.parametrize("journal", [[], "odd", {"name": NAME}, {"name": NAME, "marker": MARKER}])
def test_a_malformed_journal_changes_nothing_at_the_provider(world, journal):
    """#4144: it ended in a traceback, or in a record without its marker."""
    world.settings = {hc.JOURNAL: journal}
    body = {"type": "A", "name": NAME, "content": "192.0.2.9"}
    assert HooksCertificate._cloudflare("POST", "/zones/z/dns_records", body) == (0, {})
    assert HooksCertificate._delete_record("z", {"id": "r", **body}) == 0
    assert world.calls == world.deletes == world.writes == []


def test_restore_refuses_a_journal_for_another_name_or_an_unknown_zone(world, monkeypatch):
    monkeypatch.setattr(HooksCertificate, "zone_id", classmethod(lambda cls, name: None))
    assert HooksCertificate.restore(NAME, world.settings[hc.JOURNAL]) is False
    monkeypatch.setattr(HooksCertificate, "zone_id", classmethod(lambda cls, name: "z"))
    assert HooksCertificate.restore("other.test", world.settings[hc.JOURNAL]) is False
