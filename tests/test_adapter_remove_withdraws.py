"""`ragon-admin adapter remove`: the running gate refuses a removed adapter at the next request.

The command, the installed set, the hub cache, the published list and the gate are the real ones;
only the engine behind the gate is a stand-in. The gate is never restarted or told: it has to read
the withdrawal from its list.

A removal that is killed at any change it makes to the disk is finished by running it again.
"""

import argparse
import json
import os
import shutil
import sys
import urllib.error
from pathlib import Path

import pytest
from test_adapter_serving import BASE, Engine, call, gate, install  # noqa: F401 - fixture

from dreamference.cli.adapter_command import AdapterCommand
from dreamference.hardware.adapter_installer import AdapterInstaller
from dreamference.hardware.adapter_store import AdapterStore
from dreamference.hardware.model_downloader import ModelDownloader
from dreamference.vllm_server import model_gate
from dreamference.vllm_server.adapter_serving import AdapterServing


@pytest.fixture
def port(gate, monkeypatch):  # noqa: F811 - the imported fixture
    """The live gate's port, serving the installed adapters rust and cpp from its published list."""
    monkeypatch.setattr(model_gate, "GATE_DIR", gate["state"])
    # The gate runs in this process, not in its container: the hub is where it is on the host.
    hub = ModelDownloader.get_hf_cache_dir()
    monkeypatch.setattr(ModelDownloader, "CONTAINER_HF_HUB_DIR", str(hub))
    # The hub's cache deletes a snapshot by its commit alone, so each adapter has its own.
    adapters = [install("rust", commit="3" * 40), install("cpp", commit="4" * 40)]
    AdapterServing.publish(BASE, adapters, {"max_loaded_loras": 2})
    return gate["port"]


def remove(name):
    root = argparse.ArgumentParser()
    AdapterCommand.add_parser(root.add_subparsers(dest="command"))
    return AdapterCommand._remove(root.parse_args(["adapter", "remove", name]), None)


def ask(port, name):
    return call(port, "/v1/responses", {"model": f"{BASE}+{name}", "input": "hi"})


def served(name):
    return f'data: {{"model":"{BASE}+{name}"}}\n\n'.encode()


def generations():
    return [entry for entry in Engine.seen if entry[1] == "/v1/responses"]


def test_a_session_using_a_removed_adapter_is_refused_at_its_next_request(port):
    folder = AdapterInstaller.folder_of(AdapterStore.get("rust"))
    assert ask(port, "rust") == served("rust")
    assert remove("rust") == 0
    with pytest.raises(urllib.error.HTTPError) as refused:
        ask(port, "rust")
    assert refused.value.code == 404
    assert json.load(refused.value)["error"]["code"] == "adapter_not_installed"
    # Refused, never answered by the base or by the copy the engine still holds.
    assert len(generations()) == 1
    assert AdapterStore.get("rust") is None and not folder.exists()
    assert ask(port, "cpp") == served("cpp")


def test_removing_a_name_that_is_not_installed_fails_and_withdraws_nothing(port):
    # On the gate's list but no longer installed: a failed remove must leave the list alone.
    AdapterStore.drop("rust")
    assert remove("rust") == 1
    assert ask(port, "rust") == served("rust")


# -- an interrupted removal ------------------------------------------------------------------------

RUST, NEWER = "3" * 40, "5" * 40
CHANGES = ("unlink", "remove", "rmdir", "replace", "rename")


class Killed(BaseException):
    """The process is gone: no handler of the product may take it for an error."""


def lay_out(layout):
    """Puts rust's snapshot in the hub as a download leaves it, beside what must survive.

    Returns:
        tuple: What is left of rust's repository after a removal, and the paths that must be there.
    """
    hub = ModelDownloader.get_hf_cache_dir()
    repo = hub / "models--dreamference--ragon-rust"
    cpp = hub / "models--dreamference--ragon-cpp"
    # Another repository's snapshot may have the same commit.
    (cpp / "snapshots" / RUST).mkdir()
    (cpp / "snapshots" / RUST / "same-commit").write_bytes(b"cpp")
    snapshot = repo / "snapshots" / RUST
    kept = []
    if layout != "copied files":
        shutil.rmtree(snapshot)
        snapshot.mkdir()
        (repo / "blobs").mkdir()
        for blob in ("shared", "one", "two", "three"):
            (repo / "blobs" / blob).write_bytes(blob.encode())
            (snapshot / f"{blob}.bin").symlink_to(f"../../blobs/{blob}")
        (repo / "refs").mkdir()
        (repo / "refs" / "main").write_text(RUST, encoding="utf-8")
    if layout == "two revisions":
        newer = repo / "snapshots" / NEWER
        newer.mkdir()
        (newer / "shared.bin").symlink_to("../../blobs/shared")
        (repo / "refs" / "next").write_text(NEWER, encoding="utf-8")
        kept = [repo / "blobs" / "shared", newer / "shared.bin", repo / "refs" / "next"]
    return repo, sorted(kept)


def remove_killed_at(monkeypatch, step, when):
    """Runs the removal in a process that dies at its `step`th change to the disk.

    Returns:
        str | None: The change it died at; None when the removal was over before.
    """
    made = []

    def dying(name, real):
        def change(*args, **kwargs):
            if len(made) >= step:
                raise Killed  # a dead process changes nothing more
            if len(made) == step - 1 and when == "before":
                made.append(f"{name} {Path(args[0]).name}")
                raise Killed
            done = real(*args, **kwargs)
            made.append(f"{name} {Path(args[0]).name}")
            if len(made) == step:
                raise Killed
            return done

        return change

    with monkeypatch.context() as patch:
        for name in CHANGES:
            patch.setattr(os, name, dying(name, getattr(os, name)))
        try:
            remove("rust")
        except Killed:
            return f"{step}: {when} {made[-1]}"
    return None


def left_behind(repo, kept):
    """What a finished removal must not leave, and what of the others it took."""
    found = sorted(path for path in repo.rglob("*") if path.is_symlink() or path.is_file())
    listed = json.loads((AdapterServing.gate_dir() / "adapters.json").read_text(encoding="utf-8"))
    cpp = AdapterStore.get("cpp")
    same = repo.with_name("models--dreamference--ragon-cpp") / "snapshots" / RUST / "same-commit"
    checks = {
        "files": found == kept and all(path.exists() for path in kept),
        "folder": repo.exists() == bool(kept) and not (repo / "snapshots" / RUST).exists(),
        "record": list(AdapterStore.entries()) == ["cpp"],
        "gate": list(listed["adapters"]) == ["cpp"],
        "cpp": (AdapterInstaller.folder_of(cpp) / "adapter_model.safetensors").is_file(),
        "same commit": same.read_bytes() == b"cpp",
    }
    return [name for name, good in checks.items() if not good]


@pytest.mark.parametrize("when", ["before", "after"])
@pytest.mark.parametrize(
    "layout",
    [
        "copied files",
        *(
            pytest.param(
                layout,
                marks=pytest.mark.skipif(
                    sys.platform == "win32", reason="a symlink needs a privilege on Windows"
                ),
            )
            for layout in ("one revision", "two revisions")
        ),
    ],
)
@pytest.mark.xfail(strict=True, reason="bug #2394: a second remove leaves the files and the gate")
def test_a_removal_killed_at_any_step_is_finished_by_running_it_again(
    monkeypatch, tmp_path, layout, when
):
    monkeypatch.setattr(model_gate, "GATE_DIR", tmp_path / "gate")
    hub = ModelDownloader.get_hf_cache_dir()
    unfinished, step, died = {}, 0, ""
    while died is not None:
        step += 1
        shutil.rmtree(hub, ignore_errors=True)
        adapters = [install("rust", commit=RUST), install("cpp", commit="4" * 40)]
        AdapterServing.publish(BASE, adapters, {"max_loaded_loras": 2})
        repo, kept = lay_out(layout)
        died = remove_killed_at(monkeypatch, step, when)
        installed = AdapterStore.get("rust") is not None
        if died is not None:
            assert remove("rust") == (0 if installed else 1)
        left = left_behind(repo, kept)
        if left:
            unfinished[died or "never killed"] = left
    # The gate's list, at least one file, its folders and the installed set.
    assert step > 5
    assert unfinished == {}
