"""Both node programs answer the Advisor's requests alike.

The Python one here, the native Windows one in ragon-rs/supervisor/tests/advisor_answers.rs.
"""

import json
from pathlib import Path

import pytest

from dreamference.advisor.stage_record import StageRecord
from dreamference.node.node_advisor_serve import NodeAdvisorServe
from dreamference.node.node_pairing import KEY_NAME

VECTORS = json.loads(
    (Path(__file__).parents[1] / "ragon-rs/vectors/advisor/node-requests.json").read_text("utf-8")
)


@pytest.mark.parametrize("case", VECTORS["cases"], ids=lambda case: case["name"])
def test_the_python_node_answers_as_the_shared_file_says(
    case, tmp_path, monkeypatch, capsysbinary
):
    monkeypatch.setenv("HOME", str(tmp_path))
    if not case.get("no_key"):
        (tmp_path / ".ssh").mkdir()
        (tmp_path / f".ssh/{KEY_NAME}.pub").write_text(f"{VECTORS['key']} a comment\n")
    operation, *arguments = case["request"]
    assert NodeAdvisorServe.serve(operation, arguments, "0123456789abcdef") == case["exit"]
    out, err = capsysbinary.readouterr()
    assert out == (bytes(case["zeros"]) if "zeros" in case else case.get("stdout", "").encode())
    assert err.decode() == case.get("stderr", "")


def test_the_record_line_is_the_one_that_the_other_half_reads():
    record = StageRecord(**VECTORS["record"])
    assert record.to_json() == VECTORS["record_line"]
    assert StageRecord.from_json(VECTORS["record_line"].encode()) == record
