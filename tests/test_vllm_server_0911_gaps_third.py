"""More 0.9.11 changes in `dreamference.vllm_server` that no other test pins down."""

import os
import pathlib
from pathlib import PureWindowsPath

import pytest
from test_adapter_serving import ORIGINAL, image_file, install, patch_for  # noqa: F401

from dreamference.hardware.model_downloader import ModelDownloader
from dreamference.vllm_server import adapter_serving
from dreamference.vllm_server.adapter_serving import AdapterServing
from dreamference.vllm_server.model_gate_compat import ModelGateCompat
from dreamference.vllm_server.sglang_runtime_patcher import SGLangRuntimePatcher

USER = {"id": "u1", "username": "alice", "role": "plus"}


@pytest.mark.parametrize("tail", ["plugins/list", "plugins/featured", "plugins/installed"])
def test_the_plugin_listings_are_no_longer_answered_by_the_empty_stub(tail):
    # The account service mirrors these now; an empty stub would hide every installed plugin.
    assert ModelGateCompat.stub(tail, USER) is None


def test_the_bare_plugins_tail_still_answers_an_empty_list():
    body = ModelGateCompat.stub("backend-api/plugins", USER)
    assert body is not None and body["plugins"] == [] and body["items"] == []


def test_a_patched_file_is_written_with_unix_newlines(image_file, monkeypatch):  # noqa: F811
    seen = []
    real = pathlib.Path.write_text

    def spy(self, data, *args, **kwargs):
        seen.append(kwargs.get("newline"))
        return real(self, data, *args, **kwargs)

    monkeypatch.setattr(pathlib.Path, "write_text", spy)
    assert SGLangRuntimePatcher.prepare("image@sha256:x", [patch_for(ORIGINAL)]) is None
    # The file is mounted into a Linux container: a CRLF written on Windows would break the anchor.
    assert seen == ["\n"]


def test_the_library_links_are_made_the_windows_way_too(monkeypatch):
    # Windows path semantics on any host: backslashes in the target, and a directory link.
    monkeypatch.setattr(adapter_serving, "WINDOWS_OS", os.name)
    monkeypatch.setattr(adapter_serving, "Path", PureWindowsPath)
    calls = []

    def record(self, target, target_is_directory=False):
        calls.append((self.name, target, target_is_directory))

    monkeypatch.setattr(pathlib.Path, "symlink_to", record)
    entry = {"name": "win", "snapshot": "models--x/snapshots/abc"}
    AdapterServing.link_library([entry])
    assert calls == [(AdapterServing.library_name(entry), "models--x\\snapshots\\abc", True)]


def test_only_a_recorded_old_link_is_removed_and_a_real_folder_with_the_prefix_is_kept():
    hub = ModelDownloader.get_hf_cache_dir()
    hub.mkdir(parents=True, exist_ok=True)
    old = hub / AdapterServing.library_name({"name": "gone"})
    AdapterServing.link_library([{"name": "gone", "snapshot": "models--missing"}])
    assert old.is_symlink()
    unrecorded = hub / AdapterServing.library_name({"name": "mine"})
    unrecorded.symlink_to("models--missing")
    real = hub / AdapterServing.library_name({"name": "folder"})
    real.mkdir()
    AdapterServing.link_library([])
    assert not old.is_symlink()
    assert unrecorded.is_symlink()
    assert real.is_dir()


def test_a_posix_absolute_snapshot_is_refused_on_every_platform(monkeypatch):
    # With Windows semantics `/x` has no drive, so Path calls it relative: only the POSIX guard refuses.
    monkeypatch.setattr(adapter_serving, "Path", PureWindowsPath)
    assert not PureWindowsPath("/elsewhere/far").is_absolute()
    with pytest.raises(OSError, match="outside the hub"):
        AdapterServing.link_library([{"name": "far", "snapshot": "/elsewhere/far"}])
