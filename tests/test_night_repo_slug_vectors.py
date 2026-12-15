"""The repository names on a node, shared with the Rust sender (`ragon-rs/src/night_send.rs`).

A Windows client's launcher hands Night Shift tasks to a node as `NightShiftRemote` does on Linux; both
name the task's job repository from the same vector, `ragon-rs/vectors/night-repo-slugs.json`.
"""

import json
from pathlib import Path

import pytest

from dreamference.node.node_identity import NodeIdentity
from dreamference.node.node_job_sender import NodeJobSender

VECTORS = Path(__file__).resolve().parent.parent / "ragon-rs" / "vectors" / "night-repo-slugs.json"
CASES = json.loads(VECTORS.read_text(encoding="utf-8"))["cases"]


@pytest.mark.parametrize("case", CASES, ids=[case["path"][-24:] for case in CASES])
def test_the_python_sender_names_a_repository_as_the_vector_does(case, monkeypatch):
    monkeypatch.setattr(NodeIdentity, "read", classmethod(lambda cls: case["sender"] or None))
    assert NodeJobSender.repo_slug(case["path"]) == case["slug"]


def test_the_vector_covers_an_empty_sender_a_long_name_and_a_name_with_nothing_left():
    assert any(case["sender"] == "" for case in CASES)
    assert any(len(case["slug"]) == 80 for case in CASES)
    assert any(case["slug"].startswith("repo-") for case in CASES)
