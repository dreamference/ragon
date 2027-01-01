"""The repository names on a node, shared with the Rust sender (`ragon-rs/src/night_send.rs`).

A Windows client's launcher hands Night Shift tasks to a node as `NightShiftRemote` does on Linux; both
name the task's job repository from the same vector, `ragon-rs/vectors/night-repo-slugs.json`.
"""

import json
from pathlib import Path

import pytest

from dreamference.node.node_identity import NodeIdentity
from dreamference.node.node_job import NodeJob
from dreamference.node.node_job_sender import NodeJobSender
from dreamference.node.node_serve import GIT_PATH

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


@pytest.mark.parametrize("folder", ["naïve repo", "Résumé", "日本", "é_x"])
def test_the_node_accepts_the_name_of_a_checkout_with_a_non_ascii_folder(folder):
    slug = NodeJobSender.repo_slug(f"/srv/ragon-vectors/{folder}")
    assert GIT_PATH.fullmatch(f"/jobs/{slug}.git"), slug
    assert NodeJob.repo_path(slug).name == f"{slug}.git"


@pytest.mark.xfail(strict=True, raises=ValueError, reason="bug #7044: sender leaves consecutive dots")
def test_the_node_accepts_a_checkout_name_with_consecutive_dots(tmp_path):
    checkout = tmp_path / "a...b"
    checkout.mkdir()
    slug = NodeJobSender.repo_slug(str(checkout))
    assert NodeJob.repo_path(slug).name == f"{slug}.git"
