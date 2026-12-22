"""A state file whose fields have the wrong types is a damaged file: the empty state."""

import json

import pytest

from dreamference.advisor.state import AdvisorState


@pytest.mark.parametrize(
    "doc",
    [
        {"installed": "no"},
        {"installed": True, "half": "x"},
        {"installed": True, "half": True},
        {"installed": True, "peer": None},
        {"installed": True, "previous_target": 5},
        {"installed": True, "link": ["a"]},
    ],
)
def test_a_state_with_wrong_types_is_the_empty_state(tmp_path, doc):
    (tmp_path / "state.json").write_text(json.dumps(doc), encoding="utf-8")
    assert AdvisorState.read(tmp_path) == AdvisorState()


def test_a_good_state_is_read_back(tmp_path):
    state = AdvisorState(
        installed=True,
        half=1,
        peer="box",
        link="3.0 ms, 900 Mbit/s",
        previous_target="graphical.target",
    )
    state.write(tmp_path)
    assert AdvisorState.read(tmp_path) == state
