"""Unit tests for dreamference.vllm_server.chat_template_patcher."""

from pathlib import Path

import pytest

from dreamference.hardware.model_downloader import ModelDownloader
from dreamference.vllm_server import chat_template_patcher
from dreamference.vllm_server.chat_template_patcher import (
    CONTAINER_TEMPLATE_DIR,
    HOST_TEMPLATE_DIR,
    ChatTemplatePatcher,
)

REPO_ID = "example-org/node-a-model"
REVISION = "0123456789abcdef0123"


@pytest.fixture
def cache_dirs(monkeypatch: pytest.MonkeyPatch, tmp_path: Path) -> tuple[Path, Path]:
    hf_cache, host_dir = tmp_path / "hf-cache", tmp_path / "chat-templates"
    monkeypatch.setattr(ModelDownloader, "get_hf_cache_dir", classmethod(lambda cls: hf_cache))
    monkeypatch.setattr(chat_template_patcher, "HOST_TEMPLATE_DIR", host_dir)
    return hf_cache, host_dir


def _snapshot_path(hf_cache: Path, repo_id: str = REPO_ID) -> Path:
    return hf_cache / f"models--{repo_id.replace('/', '--')}" / "snapshots" / REVISION


def _write_snapshot_template(hf_cache: Path, content: str) -> Path:
    snapshot = _snapshot_path(hf_cache)
    snapshot.mkdir(parents=True, exist_ok=True)
    source = snapshot / "chat_template.jinja"
    source.write_text(content, encoding="utf-8")
    return source


def test_template_dir_constants() -> None:
    assert HOST_TEMPLATE_DIR.parts[-3:] == (".cache", "dreamference", "chat-templates")
    assert CONTAINER_TEMPLATE_DIR == "/root/.cache/dreamference/chat-templates"


def test_file_name_and_container_path_are_deterministic() -> None:
    list_patches = [["old_a", "new_a"], ["old_b", "new_b"]]
    tuple_patches = (("old_a", "new_a"), ("old_b", "new_b"))
    name = ChatTemplatePatcher.file_name(REPO_ID, REVISION, list_patches)

    assert name == ChatTemplatePatcher.file_name(REPO_ID, REVISION, tuple_patches)
    assert name.startswith("example-org--node-a-model-0123456789ab-")
    assert name.endswith(".jinja")
    assert len(name.removesuffix(".jinja").rsplit("-", 1)[1]) == 12
    assert name != ChatTemplatePatcher.file_name(REPO_ID, REVISION, list(reversed(list_patches)))
    assert name != ChatTemplatePatcher.file_name(REPO_ID, REVISION, [])
    assert ChatTemplatePatcher.file_name("team/sub/m", "abc", []).startswith("team--sub--m-abc-")
    assert ChatTemplatePatcher.container_path(REPO_ID, REVISION, list_patches) == (
        f"{CONTAINER_TEMPLATE_DIR}/{name}"
    )


def test_apply_substitutes_unique_anchors_and_reports_failures() -> None:
    patched, failed = ChatTemplatePatcher.apply(
        "header {{ role }} body {{ effort }}",
        [("{{ role }}", "system"), ("{{ effort }}", "medium"), ("system", "assistant")],
    )
    assert (patched, failed) == ("header assistant body medium", [])
    assert ChatTemplatePatcher.apply("unchanged", []) == ("unchanged", [])

    partial, bad = ChatTemplatePatcher.apply(
        "dup dup keep",
        [("missing", "x"), ("dup", "y"), ("keep", "patched")],
    )
    assert (partial, bad) == ("dup dup patched", ["missing", "dup"])


def test_prepare_writes_patched_template_without_mutating_snapshot(
    cache_dirs: tuple[Path, Path],
) -> None:
    hf_cache, host_dir = cache_dirs
    source = _write_snapshot_template(hf_cache, "hello {{ endpoint }} — ✓")
    patches = [("{{ endpoint }}", "https://example.invalid")]
    written = ChatTemplatePatcher.prepare(REPO_ID, REVISION, patches)

    assert written == host_dir / ChatTemplatePatcher.file_name(REPO_ID, REVISION, patches)
    assert written is not None
    assert written.read_text(encoding="utf-8") == "hello https://example.invalid — ✓"
    assert source.read_text(encoding="utf-8") == "hello {{ endpoint }} — ✓"


def test_prepare_returns_none_when_snapshot_missing_or_not_a_file(
    cache_dirs: tuple[Path, Path],
) -> None:
    hf_cache, host_dir = cache_dirs
    assert ChatTemplatePatcher.prepare(REPO_ID, REVISION, [("a", "b")]) is None
    (_snapshot_path(hf_cache) / "chat_template.jinja").mkdir(parents=True)
    assert ChatTemplatePatcher.prepare(REPO_ID, REVISION, [("a", "b")]) is None
    assert not host_dir.exists()


def test_prepare_returns_none_when_anchor_fails(cache_dirs: tuple[Path, Path]) -> None:
    hf_cache, host_dir = cache_dirs
    _write_snapshot_template(hf_cache, "repeat repeat")
    assert ChatTemplatePatcher.prepare(REPO_ID, REVISION, [("repeat", "once")]) is None
    assert ChatTemplatePatcher.prepare(REPO_ID, REVISION, [("absent", "once")]) is None
    assert not host_dir.exists()


def test_prepare_returns_none_and_warns_on_os_error(
    cache_dirs: tuple[Path, Path], capsys: pytest.CaptureFixture[str]
) -> None:
    hf_cache, host_dir = cache_dirs
    _write_snapshot_template(hf_cache, "before")
    host_dir.write_text("blocker file", encoding="utf-8")
    assert ChatTemplatePatcher.prepare(REPO_ID, REVISION, [("before", "after")]) is None
    assert "Could not write the patched chat template" in capsys.readouterr().out
