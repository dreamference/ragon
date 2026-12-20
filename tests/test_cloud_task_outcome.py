"""The report a cloud-task node sends the primary."""

from dreamference.remote.cloud_task_outcome import Outcome


def test_document_carries_every_field_with_defaults():
    assert Outcome(status="done").document() == {
        "status": "done",
        "turns": [],
        "diff": "",
        "error": None,
    }


def test_document_carries_given_values():
    turns = [{"role": "user", "text": "hi"}]
    body = Outcome(status="failed", turns=turns, diff="d", error="boom").document()
    assert body == {"status": "failed", "turns": turns, "diff": "d", "error": "boom"}


def test_default_turn_lists_are_not_shared_between_outcomes():
    first, second = Outcome(status="a"), Outcome(status="b")
    first.turns.append({"role": "user", "text": "x"})
    assert second.turns == []
