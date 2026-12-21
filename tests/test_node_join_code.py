"""Node join by one-time code, with a mocked second node (spec row A11)."""

import json
import os
import threading
from typing import Any

import pytest

from dreamference.node.join_code import MAX_FAILURES, TEXT, JoinCode

PRIMARY = {"node_id": "n-1", "name": "alpha"}
KEY = "ssh-ed25519 AAAA box"


class FakeNode:
    """The new box and the primary's answers, no network."""

    def __init__(self, fail: str | None = None, bare: bool = False, node_id: str = "n-1") -> None:
        self.fail = fail
        self.bare = bare
        self.node_id = node_id
        self.calls: list[str] = []

    def redeem(self, code: str) -> dict[str, Any] | None:
        self.calls.append("redeem")
        if self.bare:
            return {"model": "m"}
        grant = JoinCode.redeem(code, "box-1", "ssh-ed25519 AAAA box", identity=PRIMARY)
        return None if grant is None else {**grant, "node_id": self.node_id}

    def pair(self, grant: dict[str, Any]) -> bool:
        self.calls.append("pair")
        return self.fail != "pair"

    def set_primary(self, node_id: str) -> None:
        self.calls.append(f"primary:{node_id}")

    def sync_model(self, model: str | None) -> bool:
        self.calls.append(f"model:{model}")
        if self.fail == "model":
            raise OSError("link down")
        return True

    def check(self) -> bool:
        self.calls.append("check")
        return self.fail != "check"


@pytest.fixture(autouse=True)
def _home(tmp_path, monkeypatch):
    monkeypatch.setenv("XDG_CONFIG_HOME", str(tmp_path))


def test_join_runs_every_step_in_order() -> None:
    minted = JoinCode.mint(model="m1")
    node = FakeNode()
    line = JoinCode.join(minted["code"], node)
    assert node.calls == ["redeem", "pair", "primary:n-1", "model:m1", "check"]
    assert "alpha" in line


def test_code_is_single_use() -> None:
    code = JoinCode.mint()["code"]
    assert JoinCode.redeem(code, "b", KEY, PRIMARY) is not None
    assert JoinCode.redeem(code, "b", KEY, PRIMARY) is None
    with pytest.raises(ValueError):
        JoinCode.join(code, FakeNode())


def test_code_survives_a_failed_later_step_only_as_used() -> None:
    code = JoinCode.mint()["code"]
    with pytest.raises(ValueError) as raised:
        JoinCode.join(code, FakeNode(fail="pair"))
    assert raised.value.args[0] == "pair"
    assert JoinCode.redeem(code, "b", KEY, PRIMARY) is None


def test_code_expires() -> None:
    clock = [1000.0]
    code = JoinCode.mint(ttl_s=60, now=lambda: clock[0])["code"]
    clock[0] += 61
    assert JoinCode.redeem(code, "b", KEY, PRIMARY, now=lambda: clock[0]) is None


def test_wrong_code_refused_and_message_is_uniform() -> None:
    JoinCode.mint()
    with pytest.raises(ValueError) as raised:
        JoinCode.join("AAAA-BBBB-CCCC-DDDD", FakeNode())
    assert raised.value.args[1] == TEXT["join.refused"]


def test_too_many_wrong_codes_withdraw_every_code() -> None:
    code = JoinCode.mint()["code"]
    for _ in range(MAX_FAILURES):
        assert JoinCode.redeem("WRONG-WRONG-WRONG-WRONG", "b", KEY, PRIMARY) is None
    assert JoinCode.redeem(code, "b", KEY, PRIMARY) is None


def test_typed_code_is_normalised() -> None:
    code = JoinCode.mint()["code"]
    assert (
        JoinCode.redeem(" " + code.lower().replace("-", " ") + " ", "b", KEY, PRIMARY) is not None
    )


def test_ttl_is_capped_at_one_hour() -> None:
    with pytest.raises(ValueError):
        JoinCode.mint(ttl_s=3601)
    with pytest.raises(ValueError):
        JoinCode.mint(ttl_s=0)


def test_only_a_hash_is_stored() -> None:
    code = JoinCode.mint()["code"]
    text = JoinCode.path().read_text(encoding="utf-8")
    assert code not in text and code.replace("-", "") not in text
    expected = "0o666" if os.name == "nt" else "0o600"
    assert oct(JoinCode.path().stat().st_mode & 0o777) == expected


def test_transport_exception_is_a_failed_step() -> None:
    code = JoinCode.mint()["code"]
    with pytest.raises(ValueError) as raised:
        JoinCode.join(code, FakeNode(fail="model"))
    assert raised.value.args[0] == "model"
    assert "link down" not in raised.value.args[1]


def test_check_failure_reported() -> None:
    code = JoinCode.mint()["code"]
    with pytest.raises(ValueError) as raised:
        JoinCode.join(code, FakeNode(fail="check"))
    assert raised.value.args[0] == "check"


def test_qr_payload_round_trip() -> None:
    text = JoinCode.payload("ABCD-EFGH", "primary.local")
    assert JoinCode.parse_payload(text) == ("primary.local", "ABCD-EFGH", "")
    with_id = JoinCode.payload("ABCD-EFGH", "primary.local", "n-1")
    assert JoinCode.parse_payload(with_id) == ("primary.local", "ABCD-EFGH", "n-1")
    assert JoinCode.parse_payload("https://x") is None


def _race(work, count: int = 8) -> list[Any]:
    barrier = threading.Barrier(count)
    results: list[Any] = [None] * count

    def run(index: int) -> None:
        barrier.wait()
        results[index] = work()

    threads = [threading.Thread(target=run, args=(i,)) for i in range(count)]
    for thread in threads:
        thread.start()
    for thread in threads:
        thread.join()
    return results


def test_concurrent_redeem_has_exactly_one_winner() -> None:
    for _ in range(10):
        code = JoinCode.mint()["code"]
        results = _race(lambda code=code: JoinCode.redeem(code, "b", KEY, PRIMARY))
        assert sum(r is not None for r in results) == 1


def test_concurrent_wrong_tries_are_all_counted() -> None:
    JoinCode.mint()
    _race(lambda: JoinCode.redeem("WRONG-WRONG-WRONG-WRONG", "b", KEY, PRIMARY), count=4)
    assert json.loads(JoinCode.path().read_text(encoding="utf-8"))["failures"] == 4
    _race(lambda: JoinCode.redeem("WRONG-WRONG-WRONG-WRONG", "b", KEY, PRIMARY), count=8)
    data = json.loads(JoinCode.path().read_text(encoding="utf-8"))
    assert data["failures"] >= MAX_FAILURES and data["codes"] == []


def test_redeem_returns_the_primary_identity_and_records_the_pairing_grant() -> None:
    code = JoinCode.mint()["code"]
    grant = JoinCode.redeem(code, "box-9", KEY, PRIMARY)
    assert grant is not None and grant["node_id"] == "n-1" and grant["name"] == "alpha"
    assert JoinCode.pairing_granted("box-9", KEY)
    assert not JoinCode.pairing_granted("box-9", "ssh-ed25519 OTHER")
    assert not JoinCode.pairing_granted("box-8", KEY)


def test_redeem_without_the_box_key_or_id_is_refused_and_keeps_nothing() -> None:
    code = JoinCode.mint()["code"]
    assert JoinCode.redeem(code, "", KEY, PRIMARY) is None
    assert JoinCode.redeem(code, "b", " ", PRIMARY) is None
    assert not JoinCode.pairing_granted("", KEY)
    assert JoinCode.redeem(code, "b", KEY, PRIMARY) is not None


def test_pin_refuses_a_grant_without_a_node_id() -> None:
    code = JoinCode.mint()["code"]
    node = FakeNode(bare=True)
    with pytest.raises(ValueError) as raised:
        JoinCode.join(code, node)
    assert raised.value.args[0] == "primary"
    assert not any(call.startswith("primary:") for call in node.calls)


def test_grant_with_another_node_id_than_the_qr_is_refused() -> None:
    code = JoinCode.mint()["code"]
    node = FakeNode(node_id="evil")
    with pytest.raises(ValueError) as raised:
        JoinCode.join(code, node, expected_node_id="n-1")
    assert raised.value.args[0] == "primary" and raised.value.args[1] == TEXT["join.wrong_primary"]
    assert not any(call.startswith("primary:") for call in node.calls)
    assert not any(call.startswith("pair") for call in node.calls)  # r2 BLOCKING 1
    ok = JoinCode.mint()["code"]
    JoinCode.join(ok, FakeNode(), expected_node_id="n-1")


@pytest.mark.parametrize(
    "content",
    [
        "not json",
        '{"codes": [1], "failures": 0}',
        '{"codes": [], "failures": "x"}',
        '{"codes": [], "failures": true}',
        '{"codes": [], "failures": 0, "pairings": [3]}',
        "[]",
    ],
)
def test_a_malformed_store_fails_closed(content: str) -> None:
    JoinCode.mint()
    JoinCode.path().write_text(content, encoding="utf-8")
    assert JoinCode.redeem("AAAA-BBBB-CCCC-DDDD", "b", KEY, PRIMARY) is None
    assert JoinCode.redeem("AAAA-BBBB-CCCC-DDDD", "b", KEY, PRIMARY) is None


def test_failed_step_text_uses_the_label() -> None:
    code = JoinCode.mint()["code"]
    with pytest.raises(ValueError) as raised:
        JoinCode.join(code, FakeNode(fail="check"))
    assert "check" not in raised.value.args[1].lower().replace("checking", "")
    assert raised.value.args[1] == TEXT["join.failed_step"].format(step=TEXT["join.step.check"])


def test_r2_blocking_1_a_malformed_or_missing_node_id_never_reaches_pair() -> None:
    for bad in ("", "../x", "a b", "x" * 80):
        code = JoinCode.mint()["code"]
        node = FakeNode(node_id=bad)
        with pytest.raises(ValueError) as raised:
            JoinCode.join(code, node)
        assert raised.value.args[0] == "primary"
        assert not any(call.startswith("pair") for call in node.calls), bad


def test_r2_blocking_1_redeem_refuses_a_malformed_box_node_id() -> None:
    code = JoinCode.mint()["code"]
    assert JoinCode.redeem(code, "../evil", KEY, PRIMARY) is None


def test_r2_blocking_2_pairing_grant_is_consumed_on_first_match() -> None:
    code = JoinCode.mint()["code"]
    assert JoinCode.redeem(code, "box-9", KEY, PRIMARY) is not None
    assert [JoinCode.pairing_granted("box-9", KEY) for _ in range(3)] == [True, False, False]


def test_windows_lock_retries_until_free_and_always_unlocks(monkeypatch) -> None:
    import sys
    import types

    from dreamference.node import join_code

    events: list[str] = []
    busy = [2]

    def locking(_fd: int, mode: int, _size: int) -> None:
        if mode == 1:  # LK_NBLCK
            events.append("try")
            if busy[0]:
                busy[0] -= 1
                raise OSError("held")
        else:
            events.append("unlock")

    fake = types.SimpleNamespace(LK_NBLCK=1, LK_UNLCK=0, locking=locking)
    monkeypatch.setitem(sys.modules, "msvcrt", fake)
    monkeypatch.setattr(join_code.time, "sleep", lambda _s: events.append("sleep"))
    monkeypatch.setattr(join_code, "WINDOWS_OS", join_code.os.name)
    with JoinCode._locked():
        events.append("body")
    assert events == ["try", "sleep", "try", "sleep", "try", "body", "unlock"]


def test_windows_lock_is_released_when_the_body_raises(monkeypatch) -> None:
    import sys
    import types

    from dreamference.node import join_code

    events: list[str] = []
    fake = types.SimpleNamespace(
        LK_NBLCK=1, LK_UNLCK=0, locking=lambda _f, mode, _s: events.append(str(mode))
    )
    monkeypatch.setitem(sys.modules, "msvcrt", fake)
    monkeypatch.setattr(join_code, "WINDOWS_OS", join_code.os.name)
    with pytest.raises(RuntimeError), JoinCode._locked():
        raise RuntimeError("boom")
    assert events == ["1", "0"]
    with JoinCode._locked():  # the in-process lock was freed too
        pass
