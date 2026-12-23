"""A state file that holds valid JSON of the wrong shape reads as the empty state, like a damaged one."""

import pytest

from dreamference.advisor.state import AdvisorState


@pytest.mark.parametrize("text", ["[]", "null", "3", '"x"', "[1, 2]"])
def test_json_that_is_not_an_object_gives_the_empty_state(tmp_path, text):
    (tmp_path / "state.json").write_text(text, encoding="utf-8")
    assert AdvisorState.read(tmp_path) == AdvisorState()
