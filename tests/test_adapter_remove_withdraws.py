"""`ragon-admin adapter remove`: the running gate refuses a removed adapter at the next request.

The command, the installed set, the hub cache, the published list and the gate are the real ones;
only the engine behind the gate is a stand-in. The gate is never restarted or told: it has to read
the withdrawal from its list.

A removal that is killed at any change it makes to the disk is finished by running it again, and
one that cannot delete every file says which stayed and keeps the record for the next run.
"""

import argparse
import errno
import json
import logging
import os
import shutil
import sys
import urllib.error
from pathlib import Path

import pytest
from test_adapter_serving import BASE, Engine, call, gate, install, spoil  # noqa: F401 - fixture

from dreamference.cli.adapter_command import AdapterCommand
from dreamference.cli.dreamference_cli_controller import DreamferenceCLIController
from dreamference.config import DreamferenceConfig
from dreamference.hardware.adapter_installer import AdapterInstaller
from dreamference.hardware.adapter_store import AdapterStore
from dreamference.hardware.adapter_verifier import AdapterVerifier
from dreamference.hardware.model_downloader import ModelDownloader
from dreamference.node.node_identity import NodeIdentity
from dreamference.vllm_server import model_gate
from dreamference.vllm_server.adapter_serving import AdapterServing


@pytest.fixture
def port(gate, monkeypatch):  # noqa: F811 - the imported fixture
    """The live gate's port, serving the installed adapters rust and cpp from its published list."""
    monkeypatch.setattr(model_gate, "GATE_DIR", gate["state"])
    gate["adapters"].list_file = AdapterServing.list_path(8000).name
    # The gate runs in this process, not in its container: the hub is where it is on the host.
    hub = ModelDownloader.get_hf_cache_dir()
    monkeypatch.setattr(ModelDownloader, "CONTAINER_HF_HUB_DIR", str(hub))
    # The hub's cache deletes a snapshot by its commit alone, so each adapter has its own.
    adapters = [install("rust", commit="3" * 40), install("cpp", commit="4" * 40)]
    AdapterServing.publish(BASE, adapters, {"max_loaded_loras": 2}, port=8000)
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


def after_a_start_took_its_port(monkeypatch, then=lambda: None):
    """Has a start write its list between the withdrawal and the removal of the files.

    It still finds the adapter installed, so its list names it again.
    """
    path, real = AdapterServing.list_path(8000), AdapterInstaller.remove
    before = path.read_bytes()

    def removing(_cls, name):
        path.write_bytes(before)
        then()
        return real(name)

    monkeypatch.setattr(AdapterInstaller, "remove", classmethod(removing))


def test_an_adapter_that_a_start_listed_during_its_removal_is_refused_too(port, monkeypatch):
    """#4932: a start writes its list once it has the port, which may be in between."""
    after_a_start_took_its_port(monkeypatch)
    assert remove("rust") == 0
    assert list(json.loads(AdapterServing.list_path(8000).read_text("utf-8"))["adapters"]) == [
        "cpp"
    ]
    with pytest.raises(urllib.error.HTTPError) as refused:
        ask(port, "rust")
    assert refused.value.code == 404


def test_a_removal_says_when_a_list_may_name_the_adapter_after_all(port, monkeypatch, capsys):
    """#4932: its files are gone, and the gate would go on giving it out."""

    def no_more_writing():
        def denied(_cls, _name):
            raise PermissionError(errno.EACCES, os.strerror(errno.EACCES))

        monkeypatch.setattr(AdapterServing, "withdraw", classmethod(denied))

    after_a_start_took_its_port(monkeypatch, no_more_writing)
    assert remove("rust") == 1
    out = capsys.readouterr().out
    assert "rust is removed" in out and "may still name it" in out and "✅" not in out
    assert AdapterStore.get("rust") is None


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
    listed = json.loads(AdapterServing.list_path(8000).read_text(encoding="utf-8"))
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
        AdapterServing.publish(BASE, adapters, {"max_loaded_loras": 2}, port=8000)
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


# -- a removal that cannot delete ------------------------------------------------------------------


@pytest.fixture
def typed(monkeypatch, tmp_path):
    """`ragon-admin adapter remove rust` as a person types it, on a node with rust and cpp."""
    monkeypatch.setattr(model_gate, "GATE_DIR", tmp_path / "gate")
    monkeypatch.setattr(NodeIdentity, "read", classmethod(lambda cls: object()))
    monkeypatch.setattr(AdapterVerifier, "served_base", classmethod(lambda cls, host, model: None))
    adapters = [install("rust", commit=RUST), install("cpp", commit="4" * 40)]
    AdapterServing.publish(BASE, adapters, {"max_loaded_loras": 2}, port=8000)
    args = DreamferenceCLIController.build_parser().parse_args(["adapter", "remove", "rust"])
    return lambda: AdapterCommand.run(args, DreamferenceConfig())


@pytest.fixture
def library_log():
    """What the hub library would print on the person's terminal, tracebacks included."""
    records = []
    handler = logging.Handler()
    handler.emit = records.append
    logger = logging.getLogger("huggingface_hub")
    logger.addHandler(handler)
    yield records
    logger.removeHandler(handler)


@pytest.mark.skipif(sys.platform == "win32", reason="Windows has no read-only folders")
@pytest.mark.xfail(
    sys.platform != "win32" and os.geteuid() == 0,
    strict=True,
    raises=AssertionError,
    reason="bug #4576 (#2928): chmod does not prevent root from deleting the files",
)
@pytest.mark.parametrize(
    ("layout", "locked", "stays"),
    [
        ("copied files", f"snapshots/{RUST}", f"snapshots/{RUST}/adapter_model.safetensors"),
        ("one revision", f"snapshots/{RUST}", f"snapshots/{RUST}/one.bin"),
        ("one revision", "blobs", "blobs/one"),
        ("two revisions", f"snapshots/{RUST}", f"snapshots/{RUST}/one.bin"),
        ("two revisions", "blobs", "blobs/one"),
        ("two revisions", "refs", "refs/main"),
        ("two revisions", "snapshots", ""),
    ],
)
def test_files_that_cannot_be_deleted_are_named_and_the_next_run_finishes(
    typed, capsys, library_log, layout, locked, stays
):
    repo, kept = lay_out(layout)
    # Read-only; the folder of every revision cannot even be listed.
    (repo / locked).chmod(0o000 if locked == "snapshots" else 0o555)
    try:
        code, out = typed(), capsys.readouterr().out
    finally:
        if (repo / locked).exists():
            (repo / locked).chmod(0o755)
    assert code == 1
    assert str(repo / stays) in out and "Permission denied" in out
    assert "✅" not in out and "ragon-admin adapter remove rust" in out
    # Another revision's files are neither deleted nor said to be this adapter's.
    assert all(path.exists() and str(path) not in out for path in kept)
    assert library_log == []
    assert (repo / stays).exists() or (repo / stays).is_symlink()
    assert AdapterStore.get("rust") is not None
    assert typed() == 0
    assert left_behind(repo, kept) == []


def on_disk(repo):
    """Every file and link of a repository, with what it holds or points to."""
    return {
        str(path.relative_to(repo)): path.readlink() if path.is_symlink() else path.read_bytes()
        for path in repo.rglob("*")
        if path.is_symlink() or path.is_file()
    }


@pytest.mark.skipif(sys.platform == "win32", reason="a symlink needs a privilege on Windows")
@pytest.mark.xfail(
    strict=True, raises=AssertionError, reason="bug #4576 (#2915): linked cache is left behind"
)
def test_a_linked_cache_repository_is_reported_without_deleting_it(typed, tmp_path, capsys):
    repo, _ = lay_out("one revision")
    relocated = tmp_path / "relocated"
    repo.rename(relocated)
    repo.symlink_to(relocated, target_is_directory=True)
    before = on_disk(relocated)

    assert typed() == 1
    out = capsys.readouterr().out
    assert str(repo) in out and "symbolic link" in out
    assert repo.is_symlink()
    assert on_disk(relocated) == before
    assert AdapterStore.get("rust") is not None


@pytest.mark.skipif(
    sys.platform == "win32" or os.geteuid() == 0,
    reason="requires POSIX directory write permissions",
)
@pytest.mark.xfail(
    strict=True, raises=PermissionError, reason="bug #4576 (#2916): store write error escapes"
)
def test_an_unwritable_installed_set_is_reported_and_removal_can_resume(typed, capsys):
    repo, kept = lay_out("copied files")
    folder = AdapterStore.folder()
    mode = folder.stat().st_mode
    folder.chmod(0o555)
    try:
        assert typed() == 1
    finally:
        folder.chmod(mode)

    out = capsys.readouterr().out
    assert "Permission denied" in out and str(folder) in out
    assert "ragon-admin adapter remove rust" in out
    assert AdapterStore.get("rust") is not None
    assert typed() == 0
    assert AdapterStore.get("rust") is None
    assert left_behind(repo, kept) == []


@pytest.mark.skipif(sys.platform == "win32", reason="Windows has no unreadable folders by mode")
@pytest.mark.parametrize("mode", [0o000, 0o311, 0o444])
@pytest.mark.parametrize(
    ("layout", "locked"),
    [
        *(
            (layout, locked)
            for layout in ("one revision", "two revisions")
            for locked in (".", "blobs", "refs", "snapshots", f"snapshots/{RUST}")
        ),
        ("two revisions", f"snapshots/{NEWER}"),
        ("two revisions", f"snapshots/{NEWER}/nested"),
    ],
)
def test_a_folder_that_cannot_be_read_is_not_empty_and_nothing_is_deleted(
    typed, capsys, layout, locked, mode
):
    repo, kept = lay_out(layout)
    if locked.endswith("nested"):
        # The only link of the other revision to a blob that both use.
        (repo / locked).mkdir()
        (repo / locked / "one.bin").symlink_to("../../../blobs/one")
        kept = sorted([*kept, repo / locked / "one.bin", repo / "blobs" / "one"])
    before = on_disk(repo)
    (repo / locked).chmod(mode)
    try:
        code, out = typed(), capsys.readouterr().out
    finally:
        (repo / locked).chmod(0o755)
    assert on_disk(repo) == before
    assert code == 1
    assert "Permission denied" in out and str(repo / locked) in out
    assert "✅" not in out and "ragon-admin adapter remove rust" in out
    assert AdapterStore.get("rust") is not None
    assert typed() == 0
    assert left_behind(repo, kept) == []


@pytest.mark.skipif(sys.platform == "win32", reason="Windows has no unreadable folders by mode")
@pytest.mark.parametrize("missing", [False, True])
def test_another_revision_on_a_disk_that_cannot_be_reached_is_not_taken_for_none(
    typed, tmp_path, missing
):
    repo, _ = lay_out("two revisions")
    disk = tmp_path / "disk"
    disk.mkdir()
    newer = repo / "snapshots" / NEWER
    shutil.move(newer, disk / NEWER)
    newer.symlink_to(disk / NEWER)
    (disk / NEWER / "shared.bin").unlink()
    (disk / NEWER / "shared.bin").symlink_to(repo / "blobs" / "shared")
    if missing:
        disk.rename(tmp_path / "unmounted")
    else:
        disk.chmod(0o000)
    before = on_disk(repo)
    try:
        code = typed()
    finally:
        if missing:
            (tmp_path / "unmounted").rename(disk)
        disk.chmod(0o755)
    assert code == 1 and on_disk(repo) == before
    assert AdapterStore.get("rust") is not None
    assert typed() == 0
    assert (newer / "shared.bin").read_bytes() == b"shared"
    assert not (repo / "snapshots" / RUST).exists()


@pytest.mark.skipif(sys.platform == "win32", reason="Windows has no unreadable folders by mode")
@pytest.mark.parametrize("mode", [0o000, 0o311, 0o444])
@pytest.mark.parametrize("locked", [".", "blobs", "refs", "snapshots", f"snapshots/{RUST}"])
@pytest.mark.parametrize("layout", ["copied files", "one revision", "two revisions"])
def test_an_unrelated_repository_that_cannot_be_read_does_not_stop_the_removal(
    typed, capsys, layout, locked, mode
):
    repo, kept = lay_out(layout)
    foreign = repo.with_name("models--org--foreign")
    for folder in ("blobs", "refs", f"snapshots/{RUST}"):
        (foreign / folder).mkdir(parents=True)
    # The same commit and the same blob name as the adapter's own.
    (foreign / "blobs" / "one").write_bytes(b"foreign")
    (foreign / "snapshots" / RUST / "one.bin").symlink_to("../../blobs/one")
    (foreign / "refs" / "main").write_text(RUST, encoding="utf-8")
    before = on_disk(foreign)
    (foreign / locked).chmod(mode)
    try:
        code, out = typed(), capsys.readouterr().out
    finally:
        (foreign / locked).chmod(0o755)
    assert code == 0 and "✅ Removed rust" in out
    assert on_disk(foreign) == before
    assert left_behind(repo, kept) == []


@pytest.mark.skipif(sys.platform == "win32", reason="a symlink needs a privilege on Windows")
@pytest.mark.parametrize("other", ["none", "readable", "unreadable"])
def test_a_file_in_the_librarys_shared_store_goes_only_when_no_repository_may_use_it(typed, other):
    """The library's store holds a file once for all repositories that have it."""
    store_module = pytest.importorskip("huggingface_hub.utils._shared_blobs")
    repo, kept = lay_out("one revision")
    hub, name = repo.parent, "ab" * 32
    users = [repo / "blobs" / "one"]
    foreign = hub / "models--org--foreign"
    if other != "none":
        (foreign / "blobs").mkdir(parents=True)
        users.append(foreign / "blobs" / "one")
    for blob in users:
        blob.write_bytes(b"payload")
        assert store_module.publish_blob_to_shared_store(
            blob_path=str(blob), xet_hash=name, cache_dir=hub, expected_size=len(b"payload")
        )
        assert blob.is_symlink()
    stored = store_module.shared_blob_path(hub, name)
    if other == "unreadable":
        (foreign / "blobs").chmod(0o000)
    try:
        code = typed()
    finally:
        if other == "unreadable":
            (foreign / "blobs").chmod(0o755)
    assert code == 0 and left_behind(repo, kept) == []
    assert stored.exists() == (other != "none")
    assert all(blob.read_bytes() == b"payload" for blob in users[1:])


def test_a_disk_error_the_library_does_not_catch_is_said_and_keeps_the_record(
    typed, capsys, monkeypatch
):
    repo, kept = lay_out("copied files")

    def read_only(path, *args, **kwargs):
        raise OSError(errno.EROFS, "Read-only file system", str(path))

    with monkeypatch.context() as patch:
        patch.setattr(shutil, "rmtree", read_only)
        assert typed() == 1
    out = capsys.readouterr().out
    assert "adapter_model.safetensors" in out and "Read-only file system" in out
    assert AdapterStore.get("rust") is not None
    assert typed() == 0
    assert left_behind(repo, kept) == []


def test_without_a_hub_cache_folder_there_is_nothing_to_delete_and_the_record_goes(typed, capsys):
    shutil.rmtree(ModelDownloader.get_hf_cache_dir())
    assert typed() == 0
    assert "✅ Removed rust" in capsys.readouterr().out
    assert list(AdapterStore.entries()) == ["cpp"]


def test_a_list_that_cannot_be_changed_keeps_the_adapter_installed(monkeypatch, capsys):
    """The gate would go on serving it, so the command does not call it removed."""
    entry = install("rust")
    folder = AdapterInstaller.folder_of(entry)
    AdapterServing.publish(BASE, [entry], {"max_loaded_loras": 2}, port=8000)
    real = Path.open

    def denied(path, *args, **kwargs):
        if path.name == f"{AdapterServing.list_path(8000).name}.lock":
            raise PermissionError(errno.EACCES, os.strerror(errno.EACCES), str(path))
        return real(path, *args, **kwargs)

    monkeypatch.setattr(Path, "open", denied)
    assert remove("rust") == 1
    assert "rust is not removed" in capsys.readouterr().out
    assert AdapterStore.get("rust") is not None and folder.is_dir()
    record = json.loads(AdapterServing.list_path(8000).read_text(encoding="utf-8"))
    assert list(record["adapters"]) == ["rust"]


@pytest.mark.parametrize("which", ["adapters-8000.json", "adapters-8010.json", "adapters.json"])
@pytest.mark.parametrize("how", ["denied", "cut off"])
def test_a_list_that_cannot_be_read_keeps_the_adapter_installed(monkeypatch, capsys, how, which):
    """It may name the adapter, so its gate may go on serving it."""
    entry = install("rust")
    AdapterServing.publish(BASE, [entry], {"max_loaded_loras": 2}, port=8000)
    path = AdapterServing.gate_dir() / which
    AdapterServing.list_path(8000).rename(path)
    with monkeypatch.context() as patch:
        spoil(patch, path, how)
        assert remove("rust") == 1
    out = capsys.readouterr().out
    assert "rust is not removed" in out and which in out
    assert AdapterStore.get("rust") is not None and AdapterInstaller.folder_of(entry).is_dir()


def test_a_removed_adapter_leaves_the_list_of_every_gate():
    entry = install("rust")
    for port in (8000, 8010):
        AdapterServing.publish(BASE, [entry], {"max_loaded_loras": 2}, port=port)
    old = AdapterServing.gate_dir() / "adapters.json"
    old.write_bytes(AdapterServing.list_path(8000).read_bytes())
    assert remove("rust") == 0
    lists = sorted(AdapterServing.gate_dir().glob("adapters*.json"))
    assert len(lists) == 3
    assert [json.loads(path.read_text(encoding="utf-8"))["adapters"] for path in lists] == [{}] * 3
