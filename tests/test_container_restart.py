"""Containers that the update record starts, and not Docker (tracker #1566)."""

import re
from pathlib import Path

import pytest

from dreamference.config import container_restart
from dreamference.config.container_restart import ContainerRestart

ROOT = Path(__file__).resolve().parents[1]
HELPER = "dreamference/config/container_restart.py"


@pytest.fixture
def state(tmp_path, monkeypatch) -> Path:
    monkeypatch.setattr(container_restart, "STATE", tmp_path)
    return tmp_path


def test_without_an_update_record_docker_starts_a_container_again(state):
    assert ContainerRestart.args() == ["--restart", "unless-stopped"]


def test_with_an_update_record_docker_starts_nothing_by_itself(state):
    (state / "record.json").write_text("{}")
    assert ContainerRestart.args() == ["--restart", "no", "--label", "ragon.restart=unless-stopped"]


def test_no_container_is_made_past_the_update_record():
    """Each `docker run` that wants a restart asks `ContainerRestart`; one more place would undo the set-up."""
    policy = re.compile(r"""["']--restart["'],\s*["'](?!no["'])|["']--restart=(?!no["'])""")
    past = [
        str(path.relative_to(ROOT))
        for path in sorted((ROOT / "dreamference").rglob("*.py"))
        if policy.search(path.read_text(encoding="utf-8"))
    ]
    assert past == []
    helper = (ROOT / HELPER).read_text(encoding="utf-8")
    assert '["--restart", POLICY]' in helper


def test_a_stop_is_written_only_where_the_set_up_made_the_file(state):
    ContainerRestart.write_stop("dreamference-vllm-8000")
    assert list(state.iterdir()) == []
    (state / container_restart.STOPPED).touch()
    ContainerRestart.write_stop("dreamference-vllm-8000")
    ContainerRestart.write_stop("dreamference-stt")
    lines = (state / container_restart.STOPPED).read_text().splitlines()
    assert [line.split(" ")[0] for line in lines] == ["dreamference-vllm-8000", "dreamference-stt"]
