"""Node join by one-time code, with a mocked second node (spec row A11)."""

from typing import Any

import pytest

from dreamference.node.join_code import MAX_FAILURES, TEXT, JoinCode


class FakeNode:
    """The new box and the primary's answers, no network."""

    def __init__(self, fail: str | None = None) -> None:
        self.fail = fail
        self.calls: list[str] = []

    def redeem(self, code: str) -> dict[str, Any] | None:
        self.calls.append("redeem")
        grant = JoinCode.redeem(code)
        return None if grant is None else {**grant, "node_id": "n-1", "name": "alpha"}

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
    assert JoinCode.redeem(code) is not None
    assert JoinCode.redeem(code) is None
    with pytest.raises(ValueError):
        JoinCode.join(code, FakeNode())


def test_code_survives_a_failed_later_step_only_as_used() -> None:
    code = JoinCode.mint()["code"]
    with pytest.raises(ValueError) as raised:
        JoinCode.join(code, FakeNode(fail="pair"))
    assert raised.value.args[0] == "pair"
    assert JoinCode.redeem(code) is None


def test_code_expires() -> None:
    clock = [1000.0]
    code = JoinCode.mint(ttl_s=60, now=lambda: clock[0])["code"]
    clock[0] += 61
    assert JoinCode.redeem(code, now=lambda: clock[0]) is None


def test_wrong_code_refused_and_message_is_uniform() -> None:
    JoinCode.mint()
    with pytest.raises(ValueError) as raised:
        JoinCode.join("AAAA-BBBB-CCCC-DDDD", FakeNode())
    assert raised.value.args[1] == TEXT["join.refused"]


def test_too_many_wrong_codes_withdraw_every_code() -> None:
    code = JoinCode.mint()["code"]
    for _ in range(MAX_FAILURES):
        assert JoinCode.redeem("WRONG-WRONG-WRONG-WRONG") is None
    assert JoinCode.redeem(code) is None


def test_typed_code_is_normalised() -> None:
    code = JoinCode.mint()["code"]
    assert JoinCode.redeem(" " + code.lower().replace("-", " ") + " ") is not None


def test_ttl_is_capped_at_one_hour() -> None:
    with pytest.raises(ValueError):
        JoinCode.mint(ttl_s=3601)
    with pytest.raises(ValueError):
        JoinCode.mint(ttl_s=0)


def test_only_a_hash_is_stored() -> None:
    code = JoinCode.mint()["code"]
    text = JoinCode.path().read_text()
    assert code not in text and code.replace("-", "") not in text
    assert oct(JoinCode.path().stat().st_mode & 0o777) == "0o600"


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
    assert JoinCode.parse_payload(text) == ("primary.local", "ABCD-EFGH")
    assert JoinCode.parse_payload("https://x") is None
