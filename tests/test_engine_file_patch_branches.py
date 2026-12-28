"""Where the engine's file patches stop short of patching, and what they leave behind."""

import hashlib
import subprocess
from pathlib import Path

import pytest

from dreamference.hardware.model_downloader import ModelDownloader
from dreamference.vllm_server.chat_template_patcher import ChatTemplatePatcher
from dreamference.vllm_server.sglang_runtime_patcher import SGLangRuntimePatcher

IMAGE = "registry.example/sglang:1"
PATCH = {"path": "/sgl/srt/server.py", "sha256": "0" * 64, "substitutions": [["a", "b"]]}
ORIGINAL = b"import os\n\ntext = merge(old)\r\nsend(text)\n"
WRITTEN = b"import os\n\ntext = merge(old, phase=None)\r\nsend(text)\nflush()\n"
REAL_PATCH = {
    "path": "/sgl/srt/server.py",
    "sha256": hashlib.sha256(ORIGINAL).hexdigest(),
    "substitutions": [
        ["merge(old)", "merge(old, phase=None)"],
        ["send(text)\n", "send(text)\nflush()\n"],
    ],
}


@pytest.fixture
def docker(monkeypatch, tmp_path):
    """`_docker` answers from `codes` (command word to exit code) and records each command."""
    seen = []
    codes = {"create": 0, "cp": 0, "rm": 0}

    def run(command):
        seen.append(command)
        return subprocess.CompletedProcess(command, codes[command[1]], stdout="c0ffee\n")

    monkeypatch.setattr(
        SGLangRuntimePatcher, "_docker", classmethod(lambda cls, command: run(command))
    )
    monkeypatch.setattr(SGLangRuntimePatcher, "host_dir", classmethod(lambda cls: tmp_path))
    return seen, codes


# -- SGLangRuntimePatcher.prepare ------------------------------------------------------------------------


@pytest.fixture
def image_copy(docker, monkeypatch):
    """The image holds `ORIGINAL`: `docker cp` writes it where it is asked to."""
    seen, codes = docker
    answer = SGLangRuntimePatcher._docker

    def run(command):
        done = answer(command)
        if command[1] == "cp" and codes["cp"] == 0:
            Path(command[-1]).write_bytes(ORIGINAL)
        return done

    monkeypatch.setattr(
        SGLangRuntimePatcher, "_docker", classmethod(lambda cls, command: run(command))
    )
    return seen, codes


def test_a_patched_file_already_written_is_not_copied_out_again(docker, tmp_path):
    seen, _codes = docker
    target = tmp_path / SGLangRuntimePatcher.file_name(REAL_PATCH)
    target.write_bytes(WRITTEN)

    assert SGLangRuntimePatcher.prepare(IMAGE, [REAL_PATCH]) is None
    assert seen == []
    assert target.read_bytes() == WRITTEN


@pytest.mark.parametrize(
    "found",
    [
        b"",
        ORIGINAL,
        WRITTEN[:-9],
        WRITTEN + b"# a line of someone's own\n",
        WRITTEN.replace(b"import os", b"import oz"),
        WRITTEN.replace(b"\r\n", b"\n"),
        WRITTEN.replace(b"send(text)", b"send(text)\nflush()\nsend(text)"),
        b"\xff\xfe" + WRITTEN,
    ],
    ids=["empty", "unpatched", "cut off", "longer", "edited", "line ends", "twice", "not text"],
)
def test_a_patched_file_that_is_not_what_would_be_written_now_is_made_again(
    image_copy, tmp_path, found
):
    """#4350: the engine is never given a file that only has the right name."""
    target = tmp_path / SGLangRuntimePatcher.file_name(REAL_PATCH)
    target.write_bytes(found)

    assert SGLangRuntimePatcher.prepare(IMAGE, [REAL_PATCH]) is None
    assert target.read_bytes() == WRITTEN
    assert list(tmp_path.iterdir()) == [target]


def test_a_differing_patched_file_that_cannot_be_made_again_stops_the_launch(image_copy, tmp_path):
    """#4350: refused with the reason, not mounted as it is."""
    _seen, codes = image_copy
    codes["cp"] = 1
    (tmp_path / SGLangRuntimePatcher.file_name(REAL_PATCH)).write_bytes(ORIGINAL)

    assert (
        SGLangRuntimePatcher.prepare(IMAGE, [REAL_PATCH])
        == f"could not copy /sgl/srt/server.py out of {IMAGE}"
    )


def test_a_file_docker_cannot_copy_out_stops_the_launch(docker):
    _seen, codes = docker
    codes["cp"] = 1

    assert (
        SGLangRuntimePatcher.prepare(IMAGE, [PATCH])
        == f"could not copy /sgl/srt/server.py out of {IMAGE}"
    )


# -- SGLangRuntimePatcher.extract ------------------------------------------------------------------------


def test_an_image_docker_cannot_create_a_container_from_gives_nothing_and_leaves_nothing(docker):
    seen, codes = docker
    codes["create"] = 125

    assert SGLangRuntimePatcher.extract(IMAGE, "/sgl/srt/server.py") is None
    assert seen == [["docker", "create", IMAGE]]


def test_a_failed_copy_still_removes_the_container_it_made(docker):
    seen, codes = docker
    codes["cp"] = 1

    assert SGLangRuntimePatcher.extract(IMAGE, "/sgl/srt/server.py") is None
    assert seen[-1] == ["docker", "rm", "-f", "c0ffee"]


def test_sglang_runtime_patcher_extract_gives_nothing_when_the_copied_file_cannot_be_read(docker):
    seen, _codes = docker

    assert SGLangRuntimePatcher.extract(IMAGE, "/sgl/srt/server.py") is None
    assert seen[-1] == ["docker", "rm", "-f", "c0ffee"]


# -- ChatTemplatePatcher.prepare -------------------------------------------------------------------------


def test_a_snapshot_without_a_chat_template_cannot_be_patched(monkeypatch, tmp_path):
    monkeypatch.setattr(ModelDownloader, "get_hf_cache_dir", classmethod(lambda cls: tmp_path))
    (tmp_path / "models--org--model" / "snapshots" / "abc123").mkdir(parents=True)

    assert ChatTemplatePatcher.prepare("org/model", "abc123", [["a", "b"]]) is None
