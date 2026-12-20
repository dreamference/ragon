"""More 0.9.11 changes in `dreamference.vllm_server` that no other test pins down."""

import os
import pathlib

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
    monkeypatch.setattr(adapter_serving, "WINDOWS_OS", os.name)
    entry = install()
    hub = ModelDownloader.get_hf_cache_dir()
    AdapterServing.link_library([entry])
    link = hub / AdapterServing.library_name(entry)
    assert link.is_symlink() and link.is_dir()
    assert (link / "adapter_model.safetensors").is_file()


def test_a_dangling_old_link_is_removed_and_a_real_folder_with_the_prefix_is_kept():
    hub = ModelDownloader.get_hf_cache_dir()
    hub.mkdir(parents=True, exist_ok=True)
    old = hub / AdapterServing.library_name({"name": "gone"})
    old.symlink_to("models--missing")
    real = hub / AdapterServing.library_name({"name": "folder"})
    real.mkdir()
    AdapterServing.link_library([])
    assert not old.is_symlink()
    assert real.is_dir()


def test_a_posix_absolute_snapshot_is_refused_on_every_platform():
    # PurePosixPath catches "/x" even where Path would call it relative (Windows).
    with pytest.raises(OSError, match="outside the hub"):
        AdapterServing.link_library([{"name": "far", "snapshot": "/elsewhere/far"}])
