"""`ragon-admin advisor {setup,status,remove,text-only}` against a stub engine and injected seams."""

import contextlib
import errno
import functools
import hashlib
import io
import json
import os
import re
import shutil
import signal
import subprocess
import sys
import tempfile
import threading
import time
from collections.abc import Callable, Iterable, Iterator
from dataclasses import replace
from pathlib import Path
from types import SimpleNamespace
from typing import NamedTuple
from unittest.mock import Mock

import pytest
from test_advisor_real import needs_proc

from dreamference.accounts.accounts_migrate import AccountsMigrate
from dreamference.advisor import (
    AdvisorEnv,
    AdvisorState,
    LinkReading,
    ManifestEntry,
    StubAdvisorEngine,
    known_folder,
    link_authorization,
    native_model_server,
    own_file,
    serve_only,
    windows_access_list,
    windows_entry,
    windows_stage_load,
)
from dreamference.advisor.installed_stage import InstalledStage
from dreamference.advisor.link_authorization import (
    GATE_REL,
    LEFT_OVER,
    STATE_REL,
    LinkAuthorization,
)
from dreamference.advisor.link_binding import LINK_FILES, NEXT_NAME, PEERS_NAME, LinkBinding
from dreamference.advisor.model_hash_error import ModelHashError
from dreamference.advisor.own_stage import OwnStage
from dreamference.advisor.private_place import PRIVATE, PrivatePlace
from dreamference.advisor.purge_record import PurgeRecord
from dreamference.advisor.serve_only import AdvisorServeOnly
from dreamference.advisor.service import AdvisorService
from dreamference.advisor.setup_snapshot import SetupSnapshot
from dreamference.advisor.ssh_link_keys import SshLinkKeys
from dreamference.advisor.ssh_link_probe import SshLinkProbe
from dreamference.advisor.ssh_reply import SshReply
from dreamference.advisor.stage_stop_error import StageStopError
from dreamference.advisor.store import CHANGED, ModelStore
from dreamference.advisor.systemd_host import SystemdHost
from dreamference.advisor.what_stays import WhatStays
from dreamference.advisor.windows_pair_files import WindowsPairFiles
from dreamference.advisor.windows_service_manager import WindowsServiceManager
from dreamference.cli import advisor_command, dreamference_cli_controller
from dreamference.cli.advisor_command import AdvisorCommand
from dreamference.config.file_lock import FileLock
from dreamference.link_or_copy import is_link, link_or_copy
from dreamference.node.node_admin_runtime import NodeAdminRuntime
from dreamference.node.node_certificate import NodeCertificate
from dreamference.node.node_certificate_receiver import NodeCertificateReceiver
from dreamference.node.node_leave import NodeLeave
from dreamference.node.node_pairing import NodePairing
from dreamference.node.node_remove import DATA_FOLDERS, NodeRemove
from dreamference.node.node_serve import NodeServe
from dreamference.node.node_settings import NodeSettings
from dreamference.node.removed_nodes import MAX_REASON, RemovedNodes
from dreamference.vllm_server.model_gate import ModelGate
from dreamference.vllm_server.vllm_server_manager import VLLMServerManager

# The forced command of a box whose node answers the Advisor. A line that names no program is read as
# the native Windows node on Windows, and every setup is then refused there (`NativeNode.here`).
SERVE_JOB = "ragon-admin node serve-job --key"
# A whole key, as ensure_key takes no other.
OWN_PUBLIC = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIGZpeHR1cmUtb3duLXB1YmxpYy1rZXktMDAwMDAwMDAw"
REAL_RUN = subprocess.run  # before any stand-in
PAIR_FILES = [name for name in LINK_FILES if name != NEXT_NAME]
TEXT = "multi-user.target"
DESKTOP = "graphical.target"


class FakeSource:
    """A model source with two halves; counts the files it served."""

    def __init__(self, corrupt: str | None = None) -> None:
        self.blobs = {
            "half0/w.bin": b"zero" * 100,
            "half1/w.bin": b"one" * 100,
            "common/tok.json": b"{}",
        }
        self.corrupt = corrupt
        self.served: list[str] = []

    def manifest(self) -> list[ManifestEntry]:
        halves = {"half0/w.bin": 0, "half1/w.bin": 1, "common/tok.json": None}
        return [
            ManifestEntry(n, hashlib.sha256(b).hexdigest(), halves[n])
            for n, b in self.blobs.items()
        ]

    def open(self, name: str) -> Iterable[bytes]:
        self.served.append(name)
        data = self.blobs[name]
        yield (b"x" + data[1:]) if name == self.corrupt else data


def pinned() -> str:
    """The manifest digest the build would pin for FakeSource."""
    return ModelStore.manifest_digest(FakeSource().manifest())


class FakeSystem:
    def __init__(self, target: str = DESKTOP) -> None:
        self.target = target
        self.sets: list[str] = []

    def default_target(self) -> str:
        return self.target

    def set_default_target(self, target: str) -> None:
        self.target = target
        self.sets.append(target)


class FakeProbe:
    def __init__(self, rtt_ms: float = 1.0, mbit_s: float = 9000.0) -> None:
        self.reading = LinkReading(rtt_ms, mbit_s)

    def measure(self, peer: str) -> LinkReading:
        return self.reading


class FakeKeys:
    def __init__(self, tmp_path: Path, peer_key: str = "ssh-ed25519 AAAApeer") -> None:
        self.path = tmp_path / "own_key"
        self.path.write_text("PRIVATE-OWN")
        self.peer_key = peer_key
        self.fail = False

    def private_key(self) -> Path:
        return self.path

    def own_public(self) -> str:
        return OWN_PUBLIC

    def peer_public(self, peer: str) -> str:
        if self.fail:
            raise RuntimeError(f"{peer} has no ed25519 pairing key; pair it again")
        return self.peer_key


@pytest.fixture
def env(tmp_path):
    return AdvisorEnv(
        root=tmp_path / "advisor",
        engine=StubAdvisorEngine(),
        source=FakeSource(),
        system=FakeSystem(),
        probe=FakeProbe(),
        keys=FakeKeys(tmp_path),
        manifest_sha256=pinned(),
    )


def run(env, *argv):
    return AdvisorCommand.run(list(argv), env=env)


def model_files(env) -> list[Path]:
    return sorted(p for p in (env.root / "model").rglob("*") if p.is_file())


def test_setup_fetches_only_its_half_and_loads_the_engine(env, capsys):
    assert run(env, "setup", "--half", "0", "--peer", "peer-a") == 0
    names = {p.relative_to(env.root / "model").as_posix() for p in model_files(env)}
    assert names == {"half0/w.bin", "common/tok.json"}
    assert env.source.served == ["half0/w.bin", "common/tok.json"]
    assert env.engine.loaded_half == 0
    assert AdvisorState.read(env.root).installed
    assert "Advisor is set up" in capsys.readouterr().out


def test_setup_of_half_0_whose_pair_does_not_answer_yet_says_so(env, capsys):
    """Bug #3304: 'Advisor is set up' while status says the engine does not answer."""
    env.engine.fail_health = True
    assert run(env, "setup", "--half", "0", "--peer", "peer-a") == 0
    out = capsys.readouterr().out
    assert "Advisor is set up" not in out
    assert "This machine is set up" in out and "until the other machine is" in out
    assert run(env, "status") == 1 and "NOT answering" in capsys.readouterr().out


def test_status_before_and_after_setup(env, capsys):
    assert run(env, "status") == 3
    out = capsys.readouterr().out
    assert "not set up" in out and "Preview" in out
    run(env, "setup", "--half", "1", "--peer", "p")
    out = capsys.readouterr().out
    assert "Preview" in out and "on by default" in out and "off by default" not in out
    assert run(env, "status") == 0
    out = capsys.readouterr().out
    assert "Advisor (Preview)" in out
    assert "half 1" in out and "model: present" in out and "text-only: yes" in out
    env.engine.fail_health = True
    assert run(env, "status") == 1


@pytest.mark.parametrize(
    "shipped, preview",
    [
        (("linux", ""), False),
        (("linux", "true"), False),
        (("linux", "false"), True),
        (("darwin", ""), True),
        (("win32", ""), True),
    ],
)
def test_spark_pair_release_label(env, tmp_path, monkeypatch, capsys, shipped, preview):
    platform, setting = shipped
    settings = tmp_path / "release.toml"
    settings.write_text(f"[features]\nadvisor_out_of_preview = {setting}\n" if setting else "")
    with monkeypatch.context() as box:
        box.setattr(advisor_command, "sys", SimpleNamespace(platform=platform))
        default = AdvisorCommand.default_env(str(settings))
    pair = replace(env, out_of_preview=default.out_of_preview)
    with monkeypatch.context() as missing:
        missing.setattr(pair.engine, "unavailable", lambda: "engine unavailable")
        assert run(pair, "status") == 3
        text = capsys.readouterr().out
        assert "not available on this box: engine unavailable" in text
        assert ("preview" in text.lower()) == preview
    for args, code, message in (
        (("status",), 3, "not set up"),
        (("setup", "--half", "1", "--peer", "p"), 0, "on by default"),
        (("status",), 0, "half 1"),
    ):
        assert run(pair, *args) == code
        text = capsys.readouterr().out
        assert message in text
        assert ("preview" in text.lower()) == preview


def test_a_bad_hash_stores_nothing_and_fails_setup(tmp_path, capsys):
    env = AdvisorEnv(
        tmp_path / "a",
        StubAdvisorEngine(),
        FakeSource("half0/w.bin"),
        FakeSystem(),
        FakeProbe(),
        FakeKeys(tmp_path),
        pinned(),
    )
    assert run(env, "setup", "--half", "0", "--peer", "p") == 1
    assert "hash" in capsys.readouterr().out
    assert not (env.root / "model").exists() or model_files(env) == []
    assert not (AdvisorState.read(env.root).installed)
    assert env.system.sets == []


@pytest.mark.parametrize("reading", [LinkReading(250.0, 9000.0), LinkReading(1.0, 20.0)])
def test_a_bad_link_is_refused_before_anything_changes(env, reading, capsys):
    env.probe.reading = reading
    assert run(env, "setup", "--half", "0", "--peer", "p") == 1
    assert "link" in capsys.readouterr().out
    assert env.source.served == [] and env.system.sets == []
    assert not AdvisorState.read(env.root).installed


def test_wifi_grade_link_is_accepted(env):
    env.probe.reading = LinkReading(8.0, 600.0)
    assert run(env, "setup", "--half", "0", "--peer", "p") == 0


def test_text_only_switch_is_told_and_reversible(env, capsys):
    run(env, "setup", "--half", "0", "--peer", "p")
    out = capsys.readouterr().out
    assert env.system.target == TEXT
    assert "text-only" in out and "ragon-admin advisor text-only off" in out
    assert run(env, "text-only", "off") == 0
    assert env.system.target == DESKTOP
    assert run(env, "text-only", "on") == 0
    assert env.system.target == TEXT
    assert run(env, "remove") == 0
    assert env.system.target == DESKTOP


def test_a_box_already_text_only_is_left_text_only_by_remove(tmp_path):
    env = AdvisorEnv(
        tmp_path / "a",
        StubAdvisorEngine(),
        FakeSource(),
        FakeSystem(TEXT),
        FakeProbe(),
        FakeKeys(tmp_path),
        pinned(),
    )
    run(env, "setup", "--half", "0", "--peer", "p")
    assert env.system.sets == []
    run(env, "remove")
    assert env.system.target == TEXT and env.system.sets == []


def test_keep_desktop_skips_the_switch_and_says_so(env, capsys):
    assert run(env, "setup", "--half", "0", "--peer", "p", "--keep-desktop") == 0
    assert env.system.sets == []
    assert "desktop" in capsys.readouterr().out


def test_remove_keeps_the_model_and_resetup_does_not_refetch(env):
    run(env, "setup", "--half", "0", "--peer", "p")
    files = model_files(env)
    assert run(env, "remove") == 0
    assert env.engine.loaded_half is None
    assert not AdvisorState.read(env.root).installed
    assert model_files(env) == files
    env.source.served.clear()
    assert run(env, "setup", "--half", "0", "--peer", "p") == 0
    assert env.source.served == []


def test_remove_purge_deletes_the_model(env):
    run(env, "setup", "--half", "0", "--peer", "p")
    assert run(env, "remove", "--purge") == 0
    assert not (env.root / "model").exists()


def test_a_purge_that_cannot_delete_a_model_file_does_not_report_success(env, monkeypatch, capsys):
    run(env, "setup", "--half", "0", "--peer", "p")
    held = env.root / "model" / "held-open.bin"
    held.write_bytes(b"weights")
    unlink = os.unlink

    def refused(path, *args, **kwargs):
        if Path(path).name == held.name:  # as Windows refuses a file that is open
            raise PermissionError(13, "in use", str(path))
        return unlink(path, *args, **kwargs)

    capsys.readouterr()
    with monkeypatch.context() as context:
        context.setattr(os, "unlink", refused)
        code = run(env, "remove", "--purge")
    said = capsys.readouterr().out
    assert model_files(env) == [held]  # one refusal does not keep the rest
    assert code != 0
    assert "the model was deleted" not in said and str(held.parent) in said
    assert not AdvisorState.read(env.root).installed
    assert run(env, "remove", "--purge") == 0 and not held.parent.exists()


def test_a_corrupted_stored_file_is_fetched_again(env):
    run(env, "setup", "--half", "0", "--peer", "p")
    victim = env.root / "model" / "half0" / "w.bin"
    victim.write_bytes(b"damaged")
    env.source.served.clear()
    assert run(env, "setup", "--half", "0", "--peer", "p") == 0
    assert env.source.served == ["half0/w.bin"]


def test_remove_when_not_set_up_is_harmless(env):
    assert run(env, "remove") == 0


def test_usage_errors(env, capsys):
    assert run(env, "bogus") == 2
    assert run(env, "setup", "--half", "2", "--peer", "p") == 2
    assert run(env, "setup", "--half", "0") == 2
    assert run(env) == 2


def test_the_controller_dispatches_the_group(monkeypatch, tmp_path):
    from dreamference.cli import DreamferenceCLIController

    seen = []
    monkeypatch.setattr(
        AdvisorCommand, "run", classmethod(lambda cls, argv, env=None: seen.append(argv) or 0)
    )
    for argv in (
        ["status"],
        ["setup", "--half", "1", "--peer", "p", "--keep-desktop"],
        ["remove", "--purge"],
        ["text-only", "off"],
    ):
        with pytest.raises(SystemExit) as info:
            DreamferenceCLIController.run_cli(
                ["--config", str(tmp_path / "d.toml"), "advisor", *argv]
            )
        assert info.value.code == 0
    assert seen == [
        ["status"],
        ["setup", "--half", "1", "--peer", "p", "--keep-desktop"],
        ["remove", "--purge"],
        ["text-only", "off"],
    ]


class FailingEngine(StubAdvisorEngine):
    def load(self, model_dir, half) -> None:
        raise RuntimeError("engine refused to load")


class BrokenSystem(FakeSystem):
    def default_target(self) -> str:
        raise FileNotFoundError("systemctl")

    def set_default_target(self, target: str) -> None:
        raise subprocess.CalledProcessError(1, "systemctl")


def recorded(env) -> set[str]:
    return {p.name for p in env.root.iterdir() if p.is_file()} - {"link.lock"}


def test_a_failed_engine_load_after_the_switch_is_undone(env, capsys):
    env.engine = FailingEngine()
    assert run(env, "setup", "--half", "0", "--peer", "p") == 1
    out = capsys.readouterr().out
    assert "engine refused to load" in out and "is set up" not in out
    assert env.system.sets == [TEXT, DESKTOP]
    assert recorded(env) == set()
    assert model_files(env)  # verified files are kept for the next try
    assert run(env, "remove") == 0
    assert env.system.target == DESKTOP


def test_an_interrupted_setup_is_undone(env):
    class Interrupted(StubAdvisorEngine):
        def load(self, model_dir, half) -> None:
            raise KeyboardInterrupt

    env.engine = Interrupted()
    with pytest.raises(KeyboardInterrupt):
        run(env, "setup", "--half", "0", "--peer", "p")
    assert env.system.target == DESKTOP and recorded(env) == set()


def test_a_setup_whose_endpoint_cannot_be_bound_leaves_no_engine(env, monkeypatch):
    from dreamference.advisor.link_binding import LinkBinding

    def full(*_: object) -> None:
        raise OSError("No space left on device")

    monkeypatch.setattr(LinkBinding, "write", full)
    assert run(env, "setup", "--half", "0", "--peer", "p") == 1
    assert env.engine.loaded_half is None
    assert env.system.target == DESKTOP and recorded(env) == set()


def test_a_boot_target_that_cannot_be_put_back_is_told_and_remove_still_does_it(env, capsys):
    switch = env.system.set_default_target

    def only_to_text(target: str) -> None:
        if target != TEXT:
            raise subprocess.CalledProcessError(1, "systemctl")
        switch(target)

    engine, env.engine = env.engine, FailingEngine()
    env.system.set_default_target = only_to_text
    assert run(env, "setup", "--half", "0", "--peer", "p") == 1
    out = capsys.readouterr().out
    assert "Not everything could be put back" in out and "ragon-admin advisor remove" in out
    assert "as they were before" not in out
    env.engine, env.system.set_default_target = engine, switch
    assert run(env, "remove") == 0
    assert env.system.target == DESKTOP


def test_systemctl_errors_are_told_not_raised(env, capsys):
    env.system = BrokenSystem()
    assert run(env, "setup", "--half", "0", "--peer", "p") == 1
    assert "❌" in capsys.readouterr().out
    assert run(env, "text-only", "on") == 1


def test_status_does_not_need_systemctl(env, capsys):
    run(env, "setup", "--half", "0", "--keep-desktop", "--peer", "p")
    env.system = BrokenSystem()
    capsys.readouterr()
    assert run(env, "status") == 0
    assert "text-only: unknown" in capsys.readouterr().out


@pytest.mark.parametrize(
    "reading",
    [
        LinkReading(float("nan"), float("nan")),
        LinkReading(float("nan"), 900.0),
        LinkReading(5.0, float("nan")),
        LinkReading(-1.0, 900.0),
    ],
)
def test_an_unreadable_link_measurement_is_refused(env, reading, capsys):
    env.probe.reading = reading
    assert run(env, "setup", "--half", "0", "--peer", "p") == 1
    assert "not good enough" in capsys.readouterr().out
    assert env.source.served == [] and env.system.sets == []
    assert not AdvisorState.read(env.root).installed


# ---- AD1 F5: the state file is user-writable; nothing from it reaches sudo unchecked -------------


@pytest.mark.parametrize(
    "bad", ["--root=/tmp/x", "-h", "graphical", "a b.target", "x.target\n--root=/", "", 7]
)
def test_ad1_f5_a_bad_previous_target_is_dropped_and_never_reaches_the_host(tmp_path, bad):
    env = AdvisorEnv(
        tmp_path / "a",
        StubAdvisorEngine(),
        FakeSource(),
        FakeSystem(TEXT),
        FakeProbe(),
        FakeKeys(tmp_path),
        pinned(),
    )
    env.root.mkdir(parents=True)
    (env.root / "state.json").write_text(json.dumps({"installed": True, "previous_target": bad}))
    assert AdvisorState.read(env.root).previous_target is None
    # A value of another type is no record of ours: then nothing is written over it.
    assert run(env, "text-only", "off") == (0 if isinstance(bad, str) else 1)
    assert env.system.sets == []


def test_ad1_f5_a_bad_peer_is_dropped_and_the_real_host_refuses_a_bad_target(tmp_path):
    root = tmp_path / "a"
    root.mkdir()
    (root / "state.json").write_text(
        json.dumps({"installed": True, "half": 1, "peer": "--peer=evil;rm"})
    )
    assert AdvisorState.read(root).peer == ""
    with pytest.raises(ValueError):
        SystemdHost().set_default_target("--root=/tmp/x")
    AdvisorState(installed=True, half=1, previous_target=DESKTOP, peer="spark-1").write(root)
    assert AdvisorState.read(root).previous_target == DESKTOP
    # POSIX permission bits only exist on POSIX; Windows reports 0o666 for every file.
    if os.name == "posix":
        assert (root / "state.json").stat().st_mode & 0o777 == 0o600


# ---- AD1 F6: an authenticated manifest and a private exclusive temporary file --------------------


def test_ad1_f6_a_manifest_that_is_not_the_pinned_one_fetches_nothing(tmp_path, capsys):
    for pin in (None, "0" * 64):
        env = AdvisorEnv(
            tmp_path / str(pin),
            StubAdvisorEngine(),
            FakeSource(),
            FakeSystem(),
            FakeProbe(),
            FakeKeys(tmp_path),
            pin,
        )
        assert run(env, "setup", "--half", "0", "--peer", "p") == 1
        assert env.source.served == []
        assert "pinned" in capsys.readouterr().out


def test_ad1_f6_the_partial_file_is_private_unpredictable_and_never_follows_a_planted_name(
    tmp_path,
):
    store = ModelStore(tmp_path, pinned())
    (tmp_path / "model").mkdir()
    entry = FakeSource().manifest()[2]
    victim = tmp_path / "victim"
    victim.write_text("keep")
    (tmp_path / "model" / f".{Path(entry.name).name}.{os.getpid()}.part").symlink_to(victim)
    (tmp_path / "model" / "common").mkdir()
    (tmp_path / "model" / "common" / f".tok.json.{os.getpid()}.part").symlink_to(victim)
    store.fetch(FakeSource(), 0)
    assert victim.read_text() == "keep"
    seen: list[int] = []
    real = os.fdopen

    def spy(fd, *a, **k):
        seen.append(os.fstat(fd).st_mode & 0o777)
        return real(fd, *a, **k)

    import unittest.mock as mock

    with mock.patch("dreamference.advisor.store.os.fdopen", spy):
        ModelStore(tmp_path / "b", pinned()).fetch(FakeSource(), 1)
    assert seen
    # POSIX permission bits only exist on POSIX; Windows reports 0o666 for every file.
    if os.name == "posix":
        assert set(seen) == {0o600}


@pytest.fixture
def read_only_model(env, monkeypatch) -> Iterator[Path]:
    """A whole model in a folder that refuses every change, also to an administrator."""
    ModelStore(env.root, pinned()).fetch(env.source, 0)
    env.source.served.clear()
    model = env.root / "model"
    folders = [model, *(path for path in model.rglob("*") if path.is_dir())]

    def refused(real, writes):
        def call(path, *args, **options):
            inside = isinstance(path, str | Path) and Path(path).is_relative_to(model)
            if inside and writes(*args):
                raise PermissionError(errno.EACCES, "read-only", str(path))
            return real(path, *args, **options)

        return call

    with monkeypatch.context() as patch:
        patch.setattr(os, "open", refused(os.open, lambda flags=0, *_: flags & os.O_CREAT))
        for name in ("mkdir", "unlink", "rmdir"):
            patch.setattr(os, name, refused(getattr(os, name), lambda *_: True))
        patch.setattr(shutil, "rmtree", lambda *a, **k: None)
        for folder in folders:
            folder.chmod(0o555)
        try:
            yield model
        finally:
            for folder in folders:
                folder.chmod(0o755)


@pytest.mark.parametrize("system", ["linux", "windows"])
def test_a_setup_reuses_a_whole_model_that_it_may_only_read(
    env, read_only_model, windows_setup, request, system, capsys
):
    """#3971: every file is here with its hash, so nothing has to be written beside it."""
    setup = ("setup", "--half", "0", "--peer", "p")
    if system == "windows":
        request.getfixturevalue("windows_scm")
        setup = windows_setup
    assert run(env, *setup) == 0, capsys.readouterr().out
    assert "already here, hashes match" in capsys.readouterr().out
    assert env.source.served == [] and AdvisorState.read(env.root).installed
    assert not list(env.root.glob(".setup-running.*"))


# ---- the link files, the recorded endpoint and its binding ---------------------------------


def test_setup_writes_the_link_files_remove_deletes_them_and_setup_again_renews(env, capsys):
    assert run(env, "setup", "--half", "0", "--peer", "p") == 0
    key, peers = env.root / "link.key", env.root / "link.peers"
    assert key.read_text() == "PRIVATE-OWN"
    # POSIX permission bits only exist on POSIX; Windows reports 0o666 for every file.
    if os.name == "posix":
        assert key.stat().st_mode & 0o777 == 0o600
    assert peers.read_text() == "ssh-ed25519 AAAApeer\n"
    assert run(env, "remove") == 0
    assert not key.exists() and not peers.exists()
    env.keys.peer_key = "ssh-ed25519 AAAArepaired"
    assert run(env, "setup", "--half", "0", "--peer", "p") == 0
    assert peers.read_text() == "ssh-ed25519 AAAArepaired\n"
    # POSIX permission bits only exist on POSIX; Windows reports 0o666 for every file.
    if os.name == "posix":
        assert key.stat().st_mode & 0o777 == 0o600


def test_setup_again_over_existing_files_replaces_them(env):
    run(env, "setup", "--half", "1", "--peer", "p")
    env.keys.path.write_text("PRIVATE-NEW")
    assert run(env, "setup", "--half", "1", "--peer", "p") == 0
    assert (env.root / "link.key").read_text() == "PRIVATE-NEW"


def test_a_peer_without_a_key_fails_setup_before_the_switch(env, capsys):
    env.keys.fail = True
    assert run(env, "setup", "--half", "0", "--peer", "p") == 1
    assert "pair it again" in capsys.readouterr().out
    assert env.system.sets == [] and env.engine.loaded_half is None
    assert not (env.root / "link.key").exists()
    assert not AdvisorState.read(env.root).installed


class _EndpointEngine(StubAdvisorEngine):
    def __init__(self) -> None:
        super().__init__()
        import tempfile

        self.ca = str(Path(tempfile.mkdtemp()) / "ca.pem")
        Path(self.ca).write_text("CA-PEM", encoding="utf-8")

    def endpoint(self) -> tuple[str, str]:
        return "https://advisor.test:8730", self.ca


def _launcher_exports(root: Path) -> dict[str, str]:
    """What the launcher exports from the state file (the same rule as ragon-rs/advise/src/setup.rs)."""
    import json

    try:
        data = json.loads((root / "state.json").read_text(encoding="utf-8"))
    except (OSError, ValueError):
        return {}
    if data.get("installed") is not True or not str(data.get("url", "")).strip():
        return {}
    # only with a recorded peer and the pairing's key files beside the state.
    if not data.get("peer") or not all((root / n).is_file() for n in ("link.key", "link.peers")):
        return {}
    pair = (root / "link.bind").read_text().strip()
    out = {"RAGON_ADVISOR_URL": data["url"], "RAGON_ADVISOR_PAIR": pair}
    if str(data.get("ca_file", "")).strip():
        out["RAGON_ADVISOR_CA"] = data["ca_file"]
    return out


def test_setup_records_the_address_and_the_ca_the_launcher_exports(tmp_path: Path) -> None:
    from dreamference.advisor import AdvisorService

    env = AdvisorEnv(
        root=tmp_path / "adv",
        engine=_EndpointEngine(),
        source=FakeSource(),
        system=FakeSystem(),
        probe=FakeProbe(),
        keys=FakeKeys(tmp_path),
        manifest_sha256=pinned(),
    )
    assert AdvisorService(env, say=lambda _m: None).setup(0, "b") == 0
    state = AdvisorState.read(env.root)
    assert (state.url, state.ca_file) == ("https://advisor.test:8730", env.engine.ca)
    assert _launcher_exports(env.root) == {
        "RAGON_ADVISOR_URL": "https://advisor.test:8730",
        "RAGON_ADVISOR_PAIR": (env.root / "link.bind").read_text().strip(),
        "RAGON_ADVISOR_CA": env.engine.ca,
    }


def test_not_set_up_exports_nothing_and_status_says_so(tmp_path: Path) -> None:
    from dreamference.advisor import AdvisorService

    said: list[str] = []
    env = AdvisorEnv(
        root=tmp_path / "adv",
        engine=_EndpointEngine(),
        source=FakeSource(),
        system=FakeSystem(),
        probe=FakeProbe(),
        keys=FakeKeys(tmp_path),
        manifest_sha256=pinned(),
    )
    assert AdvisorService(env, say=said.append).status() == 3
    assert "not set up" in said[0]
    assert _launcher_exports(env.root) == {}


def test_remove_clears_the_address_so_nothing_is_exported(tmp_path: Path) -> None:
    from dreamference.advisor import AdvisorService

    env = AdvisorEnv(
        root=tmp_path / "adv",
        engine=_EndpointEngine(),
        source=FakeSource(),
        system=FakeSystem(),
        probe=FakeProbe(),
        keys=FakeKeys(tmp_path),
        manifest_sha256=pinned(),
    )
    service = AdvisorService(env, say=lambda _m: None)
    service.setup(0, "b")
    assert _launcher_exports(env.root)
    service.remove()
    state = AdvisorState.read(env.root)
    assert (state.installed, state.url, state.ca_file) == (False, "", "")
    assert _launcher_exports(env.root) == {}


def test_the_pinned_source_reads_the_listing_and_every_file_at_its_revision() -> None:
    """No request goes to a moving branch."""
    from dreamference.advisor.hf_model_source import HuggingFaceSource

    urls: list[str] = []

    class Response:
        def __init__(self, body: bytes) -> None:
            self.body = body

        def __enter__(self):
            return self

        def __exit__(self, *_):
            return False

        def read(self, _n: int = -1) -> bytes:
            body, self.body = self.body, b""
            return body

    def get(url: str):
        urls.append(url)
        if "/api/" in url:
            return Response(b'[{"type":"file","path":"config.json","size":2}]')
        return Response(b'{"weight_map":{}}')

    revision = "a" * 40
    source = HuggingFaceSource("r/m", get, revision=revision)
    source.manifest()
    b"".join(source.open("config.json"))
    assert urls and all(revision in url and "/main" not in url for url in urls), urls


def test_setup_refuses_a_source_whose_manifest_is_not_the_trusted_one(tmp_path: Path) -> None:
    """Through setup, a missing or mismatched digest refuses before anything is kept or switched."""
    from dreamference.advisor import AdvisorService
    from dreamference.advisor.store import ModelStore

    said: list[str] = []
    for digest in ("0" * 64, "f" * 64):
        env = AdvisorEnv(
            root=tmp_path / f"adv{len(digest)}",
            engine=_EndpointEngine(),
            source=FakeSource(),
            system=FakeSystem(),
            probe=FakeProbe(),
            keys=FakeKeys(tmp_path),
            manifest_sha256=digest,
        )
        assert AdvisorService(env, say=said.append).setup(0, "b") == 1
        assert not AdvisorState.read(env.root).installed
        assert not (env.root / "model").exists() or not any((env.root / "model").iterdir())
    assert any("pinned" in line for line in said)
    good = ModelStore.manifest_digest(list(FakeSource().manifest()))
    env = AdvisorEnv(
        root=tmp_path / "adv-good",
        engine=_EndpointEngine(),
        source=FakeSource(),
        system=FakeSystem(),
        probe=FakeProbe(),
        keys=FakeKeys(tmp_path),
        manifest_sha256=good,
    )
    assert AdvisorService(env, say=said.append).setup(0, "b") == 0


def test_setup_records_the_endpoint_binding_and_remove_deletes_it(tmp_path: Path) -> None:
    """`link.bind` binds the peer, address, CA and the pairing's key files; Rust verifies it."""
    from dreamference.advisor import AdvisorService
    from dreamference.advisor.link_binding import BIND_NAME, LinkBinding

    # The vector tests/setup.rs (the Rust reader) also asserts.
    vector = LinkBinding.digest(
        "b", "https://advisor.test:8730", "/x/ca.pem", b"CA-PEM", b"KEY", b"ssh-ed25519 AAAA"
    )
    assert vector == "3478a37988a0a809df30f3abe7c37d3929fba8db10b347fa0af126ffb2fca6a4"
    env = AdvisorEnv(
        root=tmp_path / "adv",
        engine=_EndpointEngine(),
        source=FakeSource(),
        system=FakeSystem(),
        probe=FakeProbe(),
        keys=FakeKeys(tmp_path),
        manifest_sha256=pinned(),
    )
    service = AdvisorService(env, say=lambda _m: None)
    assert service.setup(0, "b") == 0
    state = AdvisorState.read(env.root)
    expected = LinkBinding.digest(
        "b",
        state.url,
        state.ca_file,
        Path(state.ca_file).read_bytes() if state.ca_file else b"",
        (env.root / "link.key").read_bytes(),
        (env.root / "link.peers").read_bytes(),
    )
    assert (env.root / BIND_NAME).read_text().strip() == expected
    assert service.remove() == 0
    assert not (env.root / BIND_NAME).exists()


HOST, ENGINE = "bin/ragon.exe", "engine/ragon-advisor-packed.exe"


def _node_program(name: str) -> Path:
    """One of the two programs that the installer keeps on a Windows node."""
    return WindowsServiceManager.node_folder() / name


MACHINE_FOLDER = WindowsServiceManager.__dict__["machine_folder"]  # the fixture replaces it


class Ace(NamedTuple):
    """One entry of an access list, in the words Windows writes it down with."""

    kind: str  # A allows, D denies; O before it: for one property; X: on a condition
    flags: str  # OICI: what is in the folder takes it over; ID: it came from the folder above
    rights: str
    who: str
    of: str = ""  # the property
    when: str = ""  # the condition

    def __str__(self) -> str:
        when = f";{self.when}" if self.when else ""
        return f"({self.kind};{self.flags};{self.rights};{self.of};;{self.who}{when})"

    @classmethod
    def read(cls, words: str) -> list["Ace"]:
        """Every entry of a list that Windows would take."""
        entries = [
            cls(kind, flags, NAMED.get(rights, rights), WELL_KNOWN.get(who, who), of, when)
            for kind, flags, rights, of, who, when in ACE_WORDS.findall(words)
        ]
        assert re.sub(ACE_WORDS, "", words) in ("D:P", "D:AI")
        order = [("ID" in ace.flags, not ace.denies) for ace in entries]
        assert order == sorted(order), "denied before allowed, inherited last"
        return list(dict.fromkeys(entries))  # Windows keeps one of two equal entries

    @property
    def denies(self) -> bool:
        return self.kind.endswith("D")

    def word(self) -> str:
        """The same entry as a word of `icacls`."""
        name = next(name for name, mask in ICACLS_RIGHTS.items() if mask == self.rights)
        who = "RagonJob" if self.who == LOGIN else f"*{self.who}"
        return f"{who}:(OI)(CI){name}" if self.flags else f"{who}:({name})"


ICACLS_RIGHTS = {"RX": "0x1200a9", "F": "FA", "M": "0x1301bf", "R,W": "0x12019f"}
NAMED = {"0x120089": "FR", "0x1200a0": "FX"}  # what Windows has a word for, it writes as that word
IN_CONDITION = r"(?:[^()\"]|\"[^\"]*\")"  # one character, or a quoted text
CONDITION = rf"\({IN_CONDITION}*\)"
for _ in range(2):  # as deep as the tests' own conditions go
    CONDITION = rf"\((?:{IN_CONDITION}|{CONDITION})*\)"
ACE_WORDS = re.compile(rf"\((\w+);(\w*);(\w+);([\w-]*);;([\w-]+)(?:;({CONDITION}))?\)")
LOGIN = "S-1-5-21-7-7-7-1001"  # the account RagonJob
WELL_KNOWN = {"SY": "S-1-5-18", "BA": "S-1-5-32-544"}


def _report() -> Path:
    """The file in which the service says how its stage is."""
    return WindowsServiceManager.machine_path() / "pair" / "state.json"


class FakeWindowsSCM:
    """Track registration, running state and access lists without spawning processes."""

    SID = "S-1-5-80-1-2-3-4-5"
    READS = Ace("A", "OICI", ICACLS_RIGHTS["RX"], SID)  # what a person or a tool would grant
    # What setup grants on the model folder: together the same, and nobody else writes it so.
    OWN = (Ace("A", "OICI", "0x120081", SID), Ace("A", "OICI", "0x1200a8", SID))

    def __init__(self) -> None:
        self.observe: Callable[[list[str]], None] = lambda args: None
        self.commands: list[list[str]] = []
        self.image: str | None = None
        self.name = ""
        self.running = False
        self.fail: str | None = None
        self.keep_registration = False
        self.access: dict[str, list[Ace]] = {}
        self.owner = "own"
        self.port: str | None = None
        self.says: str | None = None  # the stage's health instead of the one that serves
        self.process, self.created = 4000, 134_000_000_000_000_001  # of the service's last start
        self.reuses = False  # whether the next start gets the last one's process id again
        self.speaks = True  # whether a start says at once how the stage is
        self.clock = 900_000  # milliseconds since the machine started
        self.corrected = 0  # seconds by which somebody has set the wall clock since
        self.starts = 0  # how often the service was started
        self.told: tuple[str, str] | None = None  # what it last said of itself, as it went on

    @property
    def grants(self) -> set[str]:
        """The model folders that setup's own two entries are on."""
        self._forget_deleted()
        named = {path for path, entries in self.access.items() if {*self.OWN} <= {*entries}}
        return named - set(self.opened)

    @property
    def opened(self) -> dict[str, list[str]]:
        """Who is allowed what in the box's Advisor folder, as words of `icacls`."""
        box = WindowsServiceManager.machine_path()
        return {
            path: [ace.word() for ace in entries if ace.kind == "A"]
            for path, entries in self.access.items()
            if box in Path(path).parents and Path(path).exists()
        }

    def dacl(self, path: Path) -> str:
        """The list as Windows writes it down, each entry apart."""
        self._forget_deleted()
        self._refuse(path)
        if not Path(path).exists():
            raise FileNotFoundError(2, "GetNamedSecurityInfoW failed: 2")
        return "D:AI" + "".join(map(str, self.access.get(str(path), [])))

    def set_dacl(self, path: Path, sddl: str) -> None:
        """Takes any account, registered or not, and nothing that is not in Windows' own order."""
        args = ["SetNamedSecurityInfoW", str(path), sddl]
        self.observe(args)
        self.commands.append(args)
        if self.fail == f"set {path.name}":
            raise OSError(5, "SetNamedSecurityInfoW failed: 5")
        self.access[str(path)] = Ace.read(sddl)

    def _refuse(self, path: Path) -> None:
        if self.fail == path.name:
            raise OSError(5, "GetNamedSecurityInfoW failed: 5")

    def _forget_deleted(self) -> None:
        """An access list goes with its file, so one made again later starts without it."""
        self.access = {path: each for path, each in self.access.items() if Path(path).exists()}

    def run(self, args, *, check, capture_output, encoding, errors, timeout):
        assert check and capture_output and encoding == "utf-8" and errors == "replace"
        assert timeout == 30
        self._forget_deleted()
        self.observe(args)
        self.commands.append(args)
        tool = Path(args[0]).name
        if tool == "sc.exe":
            out = self._sc(args)
        else:
            assert tool.endswith("powershell.exe")
            out = self._powershell(args)
        return subprocess.CompletedProcess(args, 0, out)

    def _sc(self, args):
        command, service = args[1:3]
        assert service == "RagonAdvisor"
        if command == self.fail:
            raise subprocess.CalledProcessError(5, args)
        if command == "showsid":
            return f"SERVICE SID: {self.SID}\n"
        if command == "create":
            if self.image is not None:
                raise subprocess.CalledProcessError(1073, args)
            self.image = args[4]
            self.name = args[args.index("DisplayName=") + 1]
            return ""
        if self.image is None:
            raise subprocess.CalledProcessError(1060, args)
        if command == "delete":
            assert not self.running
            if not self.keep_registration:
                self.image = None
        else:
            assert command == "query"
        return ""

    def report(self, state: str, why: str = "", **other: object) -> str:
        """The service's report as `Told::tell` in advisor_stage.rs writes it; `other` replaces fields."""
        assert self.image is not None
        started = json.loads(
            (WindowsServiceManager.machine_path() / "link" / "stage.json").read_text("utf-8")
        )
        said = {name: started[name] for name in ("build", "manifest", "split")}
        said |= {"half": int("--stage 1" in self.image), "state": state, "why": why}
        said |= {"start": self.start, "at": self.clock}
        return json.dumps(said | other)

    def tell(self, state: str, why: str = "", **other: object) -> None:
        """What the service leaves for `status` and the other box; `other` is what it says otherwise."""
        path = _report()
        assert path.exists(), "the service may make no file there"
        assert self.opened.get(str(path)) == [f"*{self.SID}:(R,W)"], "it may not write there"
        path.write_text(self.report(state, why, **other))
        self.told = None if other else (state, why)

    @property
    def start(self) -> str:
        """What Windows says of the running service's process: no other start has the same two."""
        return f"{self.process} {self.created}"

    def begin(self) -> None:
        """Starts the service anew, as somebody else may do while a command runs."""
        self.starts += 1
        self.process += not self.reuses
        self.created += 10_000_000
        self.running = True
        if self.speaks:
            self.tell(self.says or ("up" if "--stage 0" in self.image else "listening"))

    def _powershell(self, args):
        script = args[-1]
        if "ReparsePoint" in script:
            return f"{self.owner}\r\n"
        if "NetFirewallRule" in script:
            self.port = script if "New-NetFirewallRule" in script else None
            return ""
        if self.fail is not None and self.fail in script:
            raise subprocess.CalledProcessError(1, args)
        if "NTAccount('RagonJob')" in script:
            return f"{LOGIN}\r\n"
        if self.image is None:
            raise subprocess.CalledProcessError(1, args)
        if "Get-ItemProperty" in script:  # one line for each property that was asked for
            asked = {"-Name ImagePath": self.image, ").DisplayName": self.name}
            return "".join(f"{value}\r\n" for name, value in asked.items() if name in script)
        return self._service_state(script)

    def _service_state(self, script: str) -> str:
        """Applies the requested transition and returns what the service manager saw."""
        if self.running and self.speaks and self.told and "-Service" not in script:
            self._renew()
        if "Win32_Service" in script:
            assert "StartTime" in script
            return f"{self.start}\r\n" if self.running else ""
        if (
            "Start-Service" in script and not self.running
        ):  # as `_transition`: a running one is left
            self.begin()
        if "Stop-Service" in script:
            self.running = False
        return "Running\n" if self.running else "Stopped\n"

    def _renew(self) -> None:
        """A service that runs writes its words anew every two seconds, over what is there."""
        path = _report()
        try:
            said = json.loads(path.read_text("utf-8") or "{}")
        except (OSError, ValueError):
            return
        if isinstance(said, dict) and said.get("start") not in (None, self.start) and self.told:
            self.tell(*self.told)


@pytest.fixture
def windows_scm(env, monkeypatch, tmp_path):
    # The host under the simulated service manager is no Mac: there `NativeModelServer` asks the
    # installed `ragon` through `subprocess.run`, which this fake stands in for (tracker #4659).
    for module in (serve_only, native_model_server):
        monkeypatch.setattr(module, "sys", SimpleNamespace(platform="linux", stderr=sys.stderr))
    env.windows = True
    env.windows_service = WindowsServiceManager()
    env.windows_pair_enabled = True
    env.system = BrokenSystem()
    env.engine = FailingEngine()
    scm = FakeWindowsSCM()
    monkeypatch.setattr(windows_access_list, "windows_dacl", scm.dacl)
    monkeypatch.setattr(windows_access_list, "set_windows_dacl", scm.set_dacl)
    # What makes a system have a service manager where none is named. A real SYSTEMROOT is kept: a
    # child the test starts inherits it, and without the system's folder it cannot open a socket.
    if not Path(os.environ.get("SYSTEMROOT", "")).is_absolute():
        monkeypatch.setenv("SYSTEMROOT", str(tmp_path))
    machine = tmp_path / "machine folder"
    machine.mkdir()
    monkeypatch.setattr(WindowsServiceManager, "machine_folder", staticmethod(lambda: machine))
    monkeypatch.setattr(
        WindowsServiceManager, "machine_path", staticmethod(lambda: machine), raising=False
    )
    node = tmp_path / "Program Files" / "Ragon" / "current"
    monkeypatch.setattr(
        WindowsServiceManager, "node_folder", staticmethod(lambda: node), raising=False
    )
    for name in (HOST, ENGINE):
        (node / name).parent.mkdir(parents=True)
        (node / name).write_bytes(name.encode())
        (node / name).chmod(0o755)
    monkeypatch.setattr(subprocess, "run", scm.run)
    monkeypatch.setattr(windows_stage_load, "LOOK_EVERY_S", 0.01)
    monkeypatch.setattr(windows_stage_load, "LOAD_WAIT_S", 3.0)  # a wait that never ends shows soon
    monkeypatch.setattr(WindowsServiceManager, "since_boot", staticmethod(lambda: scm.clock))
    wall = time.time
    monkeypatch.setattr(time, "time", lambda: wall() + scm.corrected)
    return scm


@pytest.mark.parametrize("setting", ["", "false", '"true"'])
def test_windows_pair_requires_opt_in(env, windows_scm, setting, tmp_path, monkeypatch, capsys):
    config = tmp_path / "ragon.toml"
    config.write_text(
        f"[features]\nadvisor_windows_pair = {setting}\n" if setting else "[features]\n",
        encoding="utf-8",
    )
    monkeypatch.setattr(advisor_command, "_WINDOWS", advisor_command.sys.platform)
    default = AdvisorCommand.default_env(str(config))
    env.windows_service = default.windows_service
    env.windows_pair_enabled = default.windows_pair_enabled
    assert default.windows
    assert run(env, "setup", "--half", "0", "--peer", "stage-b") == 1
    assert "comes in Ragon 0.9.13" in capsys.readouterr().out
    assert run(env, "start") == 1
    assert run(env, "restart") == 1
    assert windows_scm.commands == []
    assert env.source.served == []


@pytest.mark.parametrize("half", [0, 1])
def test_windows_stage_service_lifecycle(env, windows_scm, half, monkeypatch, tmp_path, capsys):
    config = tmp_path / "ragon.toml"
    config.write_text("[features]\nadvisor_windows_pair = true\n", encoding="utf-8")
    monkeypatch.setattr(advisor_command, "_WINDOWS", advisor_command.sys.platform)
    default = AdvisorCommand.default_env(str(config))
    env.windows_service = default.windows_service
    env.windows_pair_enabled = default.windows_pair_enabled
    assert run(env, "setup", "--half", str(half), "--peer", "stage-peer") == 0
    install = next(argv for argv in windows_scm.commands if argv[1] == "create")
    (start,) = [argv for argv in windows_scm.commands if "Start-Service" in argv[-1]]
    assert install[1:4] == ["create", "RagonAdvisor", "binPath="]
    assert install[4].startswith(
        f'"{_node_program(HOST)}" node advisor-stage --stage {half} --model-dir '
    )
    assert install[4].endswith(" --peer stage-peer")
    assert install[5:9] == ["start=", "demand", "obj=", r"NT SERVICE\RagonAdvisor"]
    assert install[10] == f"Ragon Advisor stage {AdvisorState.read(env.root).setup_id}"
    assert "Start-Service" in start[-1]
    assert AdvisorState.read(env.root).half == half

    assert run(env, "status") == 0
    out = capsys.readouterr().out
    assert f"stage {half}, peer stage-peer" in out
    assert "Windows service: running" in out

    assert run(env, "restart") == 0
    stop, start = windows_scm.commands[-2:]
    assert "Stop-Service" in stop[-1] and "Start-Service" in start[-1]
    assert "WaitForStatus('Stopped'" in stop[-1]
    assert run(env, "stop") == 0
    assert run(env, "status") == 1
    assert "Sessions can continue without advice." in capsys.readouterr().out
    assert run(env, "start") == 0
    assert run(env, "remove") == 0
    assert any("Stop-Service" in argv[-1] for argv in windows_scm.commands)
    assert ["delete", "RagonAdvisor"] in [argv[1:] for argv in windows_scm.commands]
    assert windows_scm.image is None
    assert not AdvisorState.read(env.root).installed


def test_windows_start_failure_preserves_registration_and_recovers(
    env, windows_scm, tmp_path, capsys
):
    windows_scm.fail = "Start-Service"
    setup = ("setup", "--half", "0", "--peer", "stage-peer")
    assert run(env, *setup) == 1
    assert "Sessions can continue without advice." in capsys.readouterr().out
    assert windows_scm.image is not None
    # The error does not tell a refusal from a stage that started and ended, so none is set up (#4052).
    assert not AdvisorState.read(env.root).installed

    windows_scm.fail = None
    assert run(env, *setup) == 0
    assert sum(argv[1] == "create" for argv in windows_scm.commands) == 1
    assert run(env, "status") == 0

    windows_scm.fail = "Win32_Service"
    assert run(env, "status") == 1
    assert "Sessions can continue without advice." in capsys.readouterr().out


@pytest.fixture
def mac_host(monkeypatch):
    """The two modules that ask which host they are on, on a Mac."""
    for module in (serve_only, native_model_server):
        monkeypatch.setattr(module, "sys", SimpleNamespace(platform="darwin", stderr=sys.stderr))


def test_the_simulated_windows_setup_asks_no_program_of_a_mac_host(
    mac_host, env, windows_scm, windows_setup
):
    """`mac_host` comes first, so the simulation has to undo it (tracker #4659)."""
    assert run(env, *windows_setup) == 0
    assert windows_scm.running


@pytest.fixture
def windows_setup():
    return ("setup", "--half", "0", "--peer", "stage-peer")


def test_windows_disabled_preview_still_manages_existing_stage(
    env, windows_scm, windows_setup, capsys
):
    assert run(env, *windows_setup) == 0
    env.windows_pair_enabled = False
    windows_scm.commands.clear()
    assert run(env, *windows_setup) == 1
    assert run(env, "start") == 1
    assert run(env, "restart") == 1
    assert windows_scm.commands == []
    assert run(env, "status") == 0
    assert "Windows service: running" in capsys.readouterr().out
    assert run(env, "stop") == 0
    assert not windows_scm.running
    assert run(env, "remove") == 0
    assert windows_scm.image is None
    assert run(env, "status") == 3


@pytest.mark.parametrize("state_contents", [None, "{"])
def test_windows_setup_without_its_record_is_replaced_only_after_a_remove(
    env, windows_scm, windows_setup, state_contents, capsys
):
    assert run(env, *windows_setup) == 0
    state_path = env.root / "state.json"
    if state_contents is None:
        state_path.unlink()
    else:
        state_path.write_text(state_contents, encoding="utf-8")
    before = (_contents(env.root), windows_scm.image, windows_scm.name)
    for command in (("status",), ("stop",), ("restart",), windows_setup):
        capsys.readouterr()
        assert run(env, *command) == 1
        assert "has no matching record in this profile" in (out := capsys.readouterr().out)
        assert "run ragon-admin advisor remove and then the setup again" in out
    assert windows_scm.running
    assert (_contents(env.root), windows_scm.image, windows_scm.name) == before
    assert run(env, "remove") == 0
    assert run(env, *windows_setup) == 0 and run(env, "status") == 0
    assert windows_scm.name != before[2]


def test_windows_remove_finds_registration_and_model_from_another_home(
    env, windows_scm, windows_setup, tmp_path
):
    env.root = tmp_path / "Original Profile"
    assert run(env, *windows_setup) == 0
    assert windows_scm.grants == {str((env.root / "model").resolve())}
    env.root = tmp_path / "Other Profile"
    assert run(env, "status") == 1  # this profile has no record of the files setup verified
    assert run(env, "remove") == 0
    assert not windows_scm.running
    assert windows_scm.image is None
    assert not windows_scm.grants


def test_windows_remove_purges_stale_state_after_external_delete(env, windows_scm, windows_setup):
    assert run(env, *windows_setup) == 0
    windows_scm.running = False
    windows_scm.image = None
    assert run(env, "status") == 3
    assert run(env, "remove", "--purge") == 0
    assert not AdvisorState.read(env.root).installed
    assert not model_files(env)
    assert not windows_scm.grants


def test_windows_setup_reinstalls_after_external_delete(env, windows_scm, windows_setup):
    assert run(env, *windows_setup) == 0
    windows_scm.running = False
    windows_scm.image = None
    assert run(env, *windows_setup) == 0
    assert windows_scm.running
    assert sum(argv[1] == "create" for argv in windows_scm.commands) == 2


def test_windows_remove_with_registration_still_present_fails(
    env, windows_scm, windows_setup, capsys
):
    assert run(env, *windows_setup) == 0
    windows_scm.keep_registration = True
    assert run(env, "remove", "--purge") == 1
    assert "still exists" in capsys.readouterr().out
    assert AdvisorState.read(env.root).installed
    assert model_files(env)


def test_windows_scm_query_failure_is_distinct_from_missing(
    env, windows_scm, windows_setup, capsys
):
    windows_scm.fail = "query"
    assert run(env, *windows_setup) == 1
    assert run(env, "status") == 1
    assert run(env, "remove") == 1
    assert "Advisor removed" not in capsys.readouterr().out
    assert all(argv[1] == "query" for argv in windows_scm.commands)


def test_windows_setup_grants_only_model_read_execute_before_start(env, windows_scm, windows_setup):
    assert run(env, *windows_setup) == 0
    model = str((env.root / "model").resolve())
    (grant,) = [argv for argv in windows_scm.commands if argv[1] == model]
    assert windows_scm.access[model] == [*windows_scm.OWN]
    assert windows_scm.commands.index(grant) < next(
        i for i, argv in enumerate(windows_scm.commands) if "Start-Service" in argv[-1]
    )
    assert run(env, "remove") == 0
    assert not windows_scm.grants


def test_windows_acl_failure_blocks_setup_and_allows_retry(env, windows_scm, windows_setup, capsys):
    windows_scm.fail = "model"
    assert run(env, *windows_setup) == 1
    assert "grant model access" in capsys.readouterr().out
    assert not AdvisorState.read(env.root).installed
    assert not windows_scm.running
    assert all("Start-Service" not in argv[-1] for argv in windows_scm.commands)
    windows_scm.fail = None
    assert run(env, *windows_setup) == 0
    assert windows_scm.running
    assert sum(argv[1] == "create" for argv in windows_scm.commands) == 1
    windows_scm.fail = "model"
    assert run(env, "remove", "--purge") == 1
    assert "revoke model access" in capsys.readouterr().out
    assert windows_scm.image is None and windows_scm.grants, "the service goes first"
    assert model_files(env)
    windows_scm.fail = None
    assert run(env, "remove", "--purge") == 0


def _pair_folders() -> list[str]:
    """The folders of the pair that are on this box."""
    return sorted(
        each.name for each in WindowsServiceManager.machine_path().iterdir() if each.is_dir()
    )


@pytest.mark.parametrize("half", [0, 1])
def test_windows_setup_names_the_services_account_only_once_it_is_registered(
    env, windows_scm, half
):
    """Windows makes the account with the registration and refuses its SID before."""
    assert run(env, "setup", "--half", str(half), "--peer", "stage-peer") == 0
    created = next(i for i, argv in enumerate(windows_scm.commands) if argv[1] == "create")
    named = [
        i
        for i, argv in enumerate(windows_scm.commands)
        if argv[0] == "SetNamedSecurityInfoW" and any(windows_scm.SID in word for word in argv)
    ]
    assert len(named) >= 4 and min(named) > created  # model, link, run and state.json
    assert windows_scm.running


def test_windows_setup_cut_off_before_the_last_grant_is_repaired_by_a_repeat(
    env, windows_scm, windows_setup, capsys
):
    windows_scm.fail = "state.json"
    assert run(env, *windows_setup) == 1
    assert "set who may open the files" in capsys.readouterr().out
    assert windows_scm.image is not None and not windows_scm.running
    windows_scm.fail = None
    assert run(env, *windows_setup) == 0
    assert sum(argv[1] == "create" for argv in windows_scm.commands) == 1
    assert run(env, "status") == 0


@pytest.mark.parametrize("earlier", [False, True], ids=["fresh", "after an external delete"])
def test_windows_setup_whose_registration_fails_leaves_nothing_behind(
    env, windows_scm, windows_setup, earlier, capsys
):
    if earlier:
        assert run(env, *windows_setup) == 0
        windows_scm.running, windows_scm.image = False, None
    windows_scm.fail = "create"
    assert run(env, *windows_setup) == 1
    assert "Could not install Windows service RagonAdvisor (exit 5)." in capsys.readouterr().out
    assert _pair_folders() == []
    assert (
        bool(windows_scm.grants) == earlier
    )  # this setup granted nothing, so it takes nothing back
    assert not any((env.root / name).exists() for name in LINK_FILES)
    state = AdvisorState.read(env.root)
    assert state.half is None and not state.setup_id and not state.installed
    assert model_files(env), "a repeat needs no second download"
    assert run(env, "status") == 3
    windows_scm.fail = None
    assert run(env, "remove") == 0 and not windows_scm.grants
    assert run(env, *windows_setup) == 0 and run(env, "status") == 0


@pytest.mark.parametrize("listed", [False, True], ids=["refused", "refused but registered"])
def test_windows_failed_registration_takes_nothing_off_the_model_folder(
    env, windows_scm, windows_setup, monkeypatch, listed
):
    """Setup grants the access after the registration, so entries like its own were there before."""
    there = [*windows_scm.OWN]
    model = (env.root / "model").resolve()
    model.mkdir(parents=True)
    windows_scm.access[str(model)] = list(there)
    register = WindowsServiceManager.install

    def refused(manager, *args):
        if listed:
            register(manager, *args)
        raise OSError("refused")

    monkeypatch.setattr(WindowsServiceManager, "install", refused)
    assert run(env, *windows_setup) == 1
    assert windows_scm.image is None and _pair_folders() == []
    assert windows_scm.access[str(model)] == there


def test_windows_setup_that_cannot_be_undone_is_finished_by_a_remove(
    env, windows_scm, windows_setup, monkeypatch, capsys
):
    def stuck(manager, folders=()):
        raise OSError("a file of the pair is in use")

    windows_scm.fail = "create"
    with monkeypatch.context() as patch:
        patch.setattr(WindowsServiceManager, "withdraw", stuck)
        assert run(env, *windows_setup) == 1
    out = capsys.readouterr().out
    assert "Could not install" in out and "a file of the pair is in use" in out
    assert "ragon-admin advisor remove" in out
    windows_scm.fail = None
    assert run(env, "remove") == 0
    assert _pair_folders() == [] and AdvisorState.read(env.root).half is None


def test_windows_remove_without_the_service_deletes_the_key_and_ends_its_access(
    env, windows_scm, windows_setup
):
    assert run(env, *windows_setup) == 0
    assert _pair_folders() == ["link", "pair", "run"] and windows_scm.grants
    windows_scm.running, windows_scm.image = False, None
    assert run(env, "remove") == 0
    assert _pair_folders() == [] and not windows_scm.grants


SERVICE_DENIED = Ace("D", "OICI", "DCLCRPCR", FakeWindowsSCM.SID)  # may not write
SERVICE_WRITES = Ace("A", "OICI", "DCLCRPCR", FakeWindowsSCM.SID)
SERVICE_CHANGES = Ace("A", "OICI", ICACLS_RIGHTS["M"], FakeWindowsSCM.SID)
PLAIN_READ = Ace("A", "OICI", "FR", FakeWindowsSCM.SID)
PLAIN_EXECUTE = Ace("A", "OICI", "FX", FakeWindowsSCM.SID)
STAYS = "still allows the service's account something"
ELSEWHERE = "if another profile ran the setup"
LOGIN_DENIED = Ace("D", "OICI", ICACLS_RIGHTS["RX"], LOGIN)
# What a condition may hold: parentheses, and text that reads like an entry of its own.
WHEN = f'((Member_of {{SID(BG)}}) && (@User.team == "a) (A;OICIID;{ICACLS_RIGHTS["RX"]};;;WD"))'
DENIED_WHEN = Ace("XD", "OICI", "FX", "S-1-1-0", when=WHEN)
DENIED_BELOW = Ace("XD", "OICIIO", "DCLCRPCR", FakeWindowsSCM.SID, when="(Exists @User.team)")
DENIED_PROPERTY = Ace(
    "OD", "OICI", "CR", FakeWindowsSCM.SID, of="ab721a53-1e2f-11d0-9819-00aa0040529b"
)
DENIALS = [SERVICE_DENIED, DENIED_WHEN, DENIED_BELOW, DENIED_PROPERTY]
INHERITED = [
    Ace("A", "OICIID", ICACLS_RIGHTS["RX"], FakeWindowsSCM.SID),
    Ace("A", "OICIID", "FA", "S-1-5-32-544"),
]


@pytest.mark.parametrize(
    "end",
    ["removal", "removal without the service", "removal from elsewhere", "failed registration"],
)
@pytest.mark.parametrize(
    "others",
    [
        [SERVICE_DENIED],
        [SERVICE_CHANGES],
        [SERVICE_WRITES],
        [*DENIALS, SERVICE_WRITES],
        [SERVICE_DENIED, FakeWindowsSCM.READS],
        [PLAIN_READ],
        [PLAIN_EXECUTE],
        [PLAIN_READ, PLAIN_EXECUTE],
    ],
    ids=[
        "denied",
        "allowed more",
        "allowed something else",
        "every kind",
        "allowed the same",
        "allowed to read",
        "allowed to execute",
        "allowed both apart",
    ],
)
def test_windows_takes_only_what_setup_granted_off_the_model_folder(
    env, windows_scm, windows_setup, others, end, capsys
):
    """An administrator's own entries for the service's account outlive every end of a setup."""
    model = (env.root / "model").resolve()
    model.mkdir(parents=True)
    before = [*others, *INHERITED]
    windows_scm.access[str(model)] = list(before)
    if end == "failed registration":
        windows_scm.fail = "create"
        assert run(env, *windows_setup) == 1
    else:
        for _ in range(2):  # a repeat adds nothing
            assert run(env, *windows_setup) == 0
            expected = [*others, *windows_scm.OWN, *INHERITED]
            assert windows_scm.access[str(model)] == expected
        if end == "removal without the service":
            windows_scm.running, windows_scm.image = False, None
        if end == "removal from elsewhere":
            env.root = env.root.with_name("another profile")
        assert run(env, "remove") == 0
        said = capsys.readouterr().out
        allowed = any(not each.denies for each in others)
        assert (STAYS in said and str(model) in said) == allowed
    assert windows_scm.access[str(model)] == before


@pytest.mark.parametrize("again", ["start", "setup"])
@pytest.mark.parametrize(
    ("name", "denied"),
    [
        (name, denied)
        for name, denials in {
            "pair": [LOGIN_DENIED, DENIED_WHEN, DENIED_BELOW, DENIED_PROPERTY],
            "link": DENIALS,
            "run": DENIALS,
            "pair/state.json": DENIALS,
        }.items()
        for denied in denials
    ],
)
def test_windows_closes_its_folders_again_without_erasing_what_is_denied_there(
    env, windows_scm, windows_setup, name, denied, again
):
    """What somebody else allowed there goes, for the files are secret; a denial opens nothing."""
    assert run(env, *windows_setup) == 0
    path = str(WindowsServiceManager.machine_path() / name)
    ours = windows_scm.access[path]
    everyone = Ace("A", "OICI", ICACLS_RIGHTS["RX"], "S-1-1-0")
    folder, closed_now = "/" not in name, name == "pair" or again == "setup"
    sometimes = everyone._replace(kind="XA", when=WHEN)
    more = [everyone, sometimes] if folder and closed_now else []
    windows_scm.access[path] = [denied, *ours, *more]
    assert run(env, *(windows_setup if again == "setup" else ("start",))) == 0
    assert windows_scm.access[path] == [denied, *ours]


def test_windows_box_folder_is_closed_without_erasing_what_is_denied_there(
    windows_scm, monkeypatch
):
    monkeypatch.setattr(WindowsServiceManager, "machine_folder", MACHINE_FOLDER)
    folder = WindowsServiceManager.machine_path()
    windows_scm.access[str(folder)] = [*DENIALS, SERVICE_CHANGES, *INHERITED]
    assert WindowsServiceManager.machine_folder() == folder
    administrators = [Ace("A", "OICI", "FA", who) for who in WELL_KNOWN.values()]
    assert windows_scm.access[str(folder)] == [*DENIALS, *administrators]


@pytest.mark.parametrize(
    "odd", [Ace("ZX", "OICI", "FX", FakeWindowsSCM.SID), '(XD;;FX;;;WD;(@User.team == "a))']
)
def test_windows_folder_with_an_entry_that_setup_cannot_read_is_left_as_it_is(
    env, windows_scm, windows_setup, odd, monkeypatch, capsys
):
    """What such an entry does is not known, so it is neither dropped nor carried over."""
    pair = WindowsServiceManager.machine_path() / "pair"
    pair.mkdir()
    monkeypatch.setattr(windows_access_list, "windows_dacl", lambda path: f"D:AI{odd}")
    assert run(env, *windows_setup) == 1
    assert "has an entry that setup cannot read" in capsys.readouterr().out
    assert not any(argv[1] == str(pair) for argv in windows_scm.commands)


@pytest.mark.parametrize("single", [FakeWindowsSCM.READS, PLAIN_READ, PLAIN_EXECUTE])
@pytest.mark.parametrize("at", [0, 1, 2], ids=["before", "between", "after"])
def test_windows_removal_takes_its_two_entries_from_around_somebody_elses(
    env, windows_scm, windows_setup, single, at
):
    model = str((env.root / "model").resolve())
    assert run(env, *windows_setup) == 0
    windows_scm.access[model].insert(at, single)
    held = list(windows_scm.access[model])
    assert run(env, *windows_setup) == 0 and windows_scm.access[model] == held
    for _ in range(2):  # a repeat finds nothing of its own
        assert run(env, "remove") == 0
        assert windows_scm.access[model] == [single]


@pytest.mark.parametrize("done", [False, True], ids=["before it", "after it"])
@pytest.mark.parametrize("step", ["stop", "access", "delete", "port", "folders"])
def test_windows_removal_that_was_cut_off_takes_nothing_more_when_repeated(
    env, windows_scm, windows_setup, monkeypatch, step, done
):
    """Whether setup's entries are gone is read from the list itself, so no cut can make it wrong."""
    model = str((env.root / "model").resolve())
    assert run(env, *windows_setup) == 0
    windows_scm.access[model].append(windows_scm.READS)
    owner, name = {
        "stop": (WindowsServiceManager, "stop"),
        "access": (windows_access_list, "set_windows_dacl"),
        "delete": (windows_scm, "_sc"),
        "port": (WindowsServiceManager, "close_link_port"),
        "folders": (WindowsServiceManager, "withdraw"),
    }[step]
    whole = getattr(owner, name)

    def cut(*args, **more):
        if step == "delete" and args[0][1] != "delete":
            return whole(*args, **more)
        if done:
            whole(*args, **more)
        raise OSError("cut off")

    with monkeypatch.context() as patch:
        patch.setattr(owner, name, cut)
        assert run(env, "remove") == 1
    taken = step in ("port", "folders") or (step == "access" and done)
    held = [] if taken else [*windows_scm.OWN]  # the service goes first, then its access
    assert windows_scm.access[model] == [*held, windows_scm.READS]
    registered = step == "stop" or (step == "delete" and not done)
    assert (windows_scm.image is not None) == registered
    for _ in range(2):
        assert run(env, "remove") == 0
        assert windows_scm.access[model] == [windows_scm.READS]
    assert windows_scm.image is None and _pair_folders() == []


@pytest.mark.parametrize("there", [[], [PLAIN_EXECUTE]])
@pytest.mark.parametrize("why", ["refused", "held open"])
def test_windows_service_that_could_not_be_deleted_keeps_its_access_and_can_start(
    env, windows_scm, windows_setup, there, why, capsys
):
    """It is still registered, so it must be able to read its model when it is started again."""
    model = (env.root / "model").resolve()
    model.mkdir(parents=True)
    windows_scm.access[str(model)] = list(there)
    assert run(env, *windows_setup) == 0
    held = list(windows_scm.access[str(model)])
    windows_scm.fail = "delete" if why == "refused" else None
    windows_scm.keep_registration = why == "held open"
    capsys.readouterr()
    assert run(env, "remove") == 1
    said = capsys.readouterr().out
    assert "access to the model folder was left as it was" in said and "Retry removal" in said
    assert windows_scm.access[str(model)] == held and AdvisorState.read(env.root).installed
    windows_scm.fail, windows_scm.keep_registration = None, False
    if why == "refused":  # Windows starts none whose deletion waits for a program to let go of it
        assert run(env, "start") == 0 and windows_scm.running
    else:
        windows_scm.image = None  # the program let go of it
    assert run(env, "remove") == 0
    assert windows_scm.image is None and _pair_folders() == []
    assert windows_scm.access[str(model)] == there


def test_windows_removal_from_another_profile_that_was_cut_off_is_ended_by_the_setups_own(
    env, windows_scm, windows_setup, tmp_path, capsys
):
    """With the service goes the only name of the folder that another profile has."""
    own, model = env.root, (env.root / "model").resolve()
    assert run(env, *windows_setup) == 0
    env.root, windows_scm.fail = tmp_path / "another profile", "set model"
    assert run(env, "remove") == 1
    assert str(model) in capsys.readouterr().out, "it names the folder that it could not change"
    assert windows_scm.image is None and windows_scm.grants
    windows_scm.fail = None
    assert run(env, "remove") == 0
    assert ELSEWHERE in capsys.readouterr().out and windows_scm.grants
    env.root = own
    assert run(env, "remove") == 0 and not windows_scm.grants


@pytest.mark.parametrize("there", [[PLAIN_READ], [*FakeWindowsSCM.OWN]], ids=["another", "both"])
def test_windows_setup_whose_undo_cannot_delete_the_service_leaves_the_access(
    env, windows_scm, windows_setup, monkeypatch, there, capsys
):
    model = (env.root / "model").resolve()
    model.mkdir(parents=True)
    windows_scm.access[str(model)] = list(there)
    register = WindowsServiceManager.install

    def refused(manager, *args):
        register(manager, *args)
        raise OSError("refused")

    windows_scm.fail = "delete"
    with monkeypatch.context() as patch:
        patch.setattr(WindowsServiceManager, "install", refused)
        assert run(env, *windows_setup) == 1
    said = capsys.readouterr().out
    assert "could not be undone" in said and "ragon-admin advisor remove" in said
    assert "access to the model folder was left as it was" in said
    assert windows_scm.image is not None and windows_scm.access[str(model)] == there
    windows_scm.fail = None
    assert run(env, "remove") == 0 and windows_scm.image is None
    assert windows_scm.access[str(model)] == [each for each in there if each == PLAIN_READ]


@pytest.mark.parametrize("service", [True, False], ids=["registered", "gone"])
def test_windows_removal_leaves_a_folder_that_took_the_models_place_as_it_is(
    env, windows_scm, windows_setup, service
):
    model = (env.root / "model").resolve()
    assert run(env, *windows_setup) == 0
    shutil.rmtree(model)
    model.mkdir()
    windows_scm.access[str(model)] = [windows_scm.READS, PLAIN_READ]
    if not service:
        windows_scm.running, windows_scm.image = False, None
    assert run(env, "remove") == 0
    assert windows_scm.access[str(model)] == [windows_scm.READS, PLAIN_READ]


def test_windows_removal_needs_no_model_folder(env, windows_scm, windows_setup, capsys):
    assert run(env, *windows_setup) == 0
    shutil.rmtree(env.root / "model")
    assert run(env, "remove") == 0
    assert windows_scm.image is None and STAYS not in capsys.readouterr().out


@pytest.mark.parametrize(
    "joined",
    [
        [FakeWindowsSCM.READS],
        [SERVICE_CHANGES],
        [PLAIN_READ._replace(rights="0x120197"), FakeWindowsSCM.OWN[1]],
        [FakeWindowsSCM.READS, FakeWindowsSCM.OWN[1]],  # what `icacls /grant (RX)` leaves
    ],
    ids=["into one", "with somebody else's", "one of them", "one into the same"],
)
@pytest.mark.parametrize("again", [False, True], ids=["removal", "setup and removal"])
def test_windows_entries_that_a_tool_joined_stay_and_are_named(
    env, windows_scm, windows_setup, joined, again, capsys
):
    """Nothing tells such an entry from somebody else's, so it is not setup's to take away."""
    model = str((env.root / "model").resolve())
    assert run(env, *windows_setup) == 0
    windows_scm.access[model] = list(joined)
    if again:  # one of the two that was left over is refused
        refused = windows_scm.OWN[1] in joined
        assert run(env, *windows_setup) == int(refused)
        added = [] if refused else [*windows_scm.OWN]
        assert windows_scm.access[model] == [*joined, *added] and windows_scm.running
    assert run(env, "remove") == 0
    assert windows_scm.access[model] == joined
    said = capsys.readouterr().out
    assert STAYS in said and model in said


def test_windows_removal_takes_two_entries_like_setups_own_whoever_wrote_them(
    env, windows_scm, windows_setup
):
    """The two are the mark that setup goes by, no proof of who wrote them.

    They name only the service's account, which goes with the service, so nobody loses an access.
    """
    model = (env.root / "model").resolve()
    model.mkdir(parents=True)
    windows_scm.access[str(model)] = [SERVICE_DENIED, *windows_scm.OWN, PLAIN_READ]
    assert run(env, *windows_setup) == 0 and run(env, "remove") == 0
    assert windows_scm.access[str(model)] == [SERVICE_DENIED, PLAIN_READ]


def _refusal(scm, folder: Path) -> list[str]:
    """What a setup says of a lone entry: the folder, what shows it and what takes it away."""
    return [
        f"{folder} has an entry for the Advisor's service that setup did not leave there like this",
        f'icacls "{folder}"',
        f'icacls "{folder}" /remove:g *{scm.SID}',
    ]


LONE = pytest.mark.parametrize(
    "lone",
    [
        [FakeWindowsSCM.OWN[0]],
        [FakeWindowsSCM.OWN[1]],
        [FakeWindowsSCM.READS, FakeWindowsSCM.OWN[1]],  # what `icacls /grant (RX)` leaves
        [SERVICE_DENIED, FakeWindowsSCM.OWN[0], PLAIN_READ],
    ],
    ids=["the first", "the second", "the second beside a joined one", "the first among others"],
)


@LONE
def test_windows_setup_refuses_one_of_its_two_entries_without_the_other(
    env, windows_scm, windows_setup, lone, capsys
):
    """Setup writes both at once, and Windows keeps one of two equal entries: one more would be lost."""
    model = (env.root / "model").resolve()
    model.mkdir(parents=True)
    before = [*lone, *INHERITED]
    windows_scm.access[str(model)] = list(before)
    for _ in range(2):
        assert run(env, *windows_setup) == 1
        said = capsys.readouterr().out
        assert all(each in said for each in _refusal(windows_scm, model))
        assert windows_scm.access[str(model)] == before
    assert windows_scm.image is None and _pair_folders() == [] and _offer(windows_scm) is None
    assert not any("create" in argv for argv in windows_scm.commands)
    assert not any(model.iterdir()), "nothing was downloaded"
    assert AdvisorState.read(env.root).half is None
    assert run(env, "remove") == 0 and windows_scm.access[str(model)] == before
    windows_scm.access[str(model)] = [*INHERITED]  # as the command that it names leaves the list
    assert run(env, *windows_setup) == 0 and run(env, "remove") == 0
    assert windows_scm.access[str(model)] == [*INHERITED]


def _lone_entry(env, scm) -> None:
    model = (env.root / "model").resolve()
    model.mkdir(parents=True)
    scm.access[str(model)] = [scm.OWN[1]]


def _no_program(env, scm) -> None:
    _node_program(ENGINE).unlink()


def _not_paired(env, scm) -> None:
    def unpaired(peer):
        raise RuntimeError("no such node")

    env.peer_id = unpaired


def _other_half(env, scm) -> None:
    assert run(env, "setup", "--half", "1", "--peer", "stage-peer") == 0


def _other_profile(env, scm) -> None:
    assert run(env, "setup", "--half", "0", "--peer", "stage-peer") == 0
    env.root = env.root.with_name("second-profile")
    state = AdvisorState(setup_id="f" * 32)
    state.write(env.root)


@pytest.mark.parametrize("there", [True, False], ids=["the folder is there", "it is not"])
@pytest.mark.parametrize(
    "refusal",
    [
        (_lone_entry, "did not leave there like this"),
        (_no_program, "which the native Ragon node of this box installs"),
        (_not_paired, "no such node"),
        (_other_half, "Remove the current Advisor stage before changing its half"),
        (_other_profile, "was set up from another profile"),
    ],
    ids=["lone entry", "no program", "not paired", "other half", "other profile"],
)
def test_windows_setup_that_refuses_leaves_the_box_folder_as_it_is(
    env, windows_scm, monkeypatch, refusal, there, capsys
):
    """Opening the lock of the box makes its folder and closes it, so a refusal comes before that."""
    arrange, says = refusal
    arrange(env, windows_scm)
    box = WindowsServiceManager.machine_path()
    windows_scm.access[str(box)] = [PLAIN_READ, *INHERITED]
    if not there:
        shutil.rmtree(box)
    monkeypatch.setattr(WindowsServiceManager, "here", staticmethod(lambda: True))
    monkeypatch.setattr(WindowsServiceManager, "machine_folder", MACHINE_FOLDER)
    windows_scm._forget_deleted()
    before = {path: list(entries) for path, entries in windows_scm.access.items()}
    capsys.readouterr()
    assert run(env, "setup", "--half", "0", "--peer", "stage-peer") == 1
    assert says in capsys.readouterr().out
    assert box.exists() == there and windows_scm.access == before


# -- a Windows half and the model server of its machine -------------------------------------------------


@pytest.fixture
def windows_box(env, windows_scm, monkeypatch):
    """The Windows box as all three modules see it, with the production opener of its folder.

    `docker` is not there: `windows_scm` fails on every program that a Windows setup does not run.
    """
    env.root = AdvisorServeOnly.home()
    monkeypatch.setattr(WindowsServiceManager, "here", staticmethod(lambda: True))
    monkeypatch.setattr(WindowsServiceManager, "machine_folder", MACHINE_FOLDER)
    monkeypatch.setattr(serve_only, "sys", SimpleNamespace(platform="win32", stderr=sys.stderr))
    return windows_scm


def _admits_a_server() -> bool:
    """Whether a model server may start here now."""
    with contextlib.suppress(SystemExit), AdvisorServeOnly.admission():
        return True
    return False


@pytest.mark.parametrize("there", [True, False], ids=["the folder is there", "it is not"])
def test_a_server_start_beside_a_windows_half_leaves_the_box_folder_as_it_is(
    env, windows_box, windows_setup, there, capsys
):
    """The half is on this profile's record, so the refusal needs no lock of the box."""
    assert run(env, *windows_setup) == 0
    box = WindowsServiceManager.machine_path()
    windows_box.access[str(box)] = [PLAIN_READ, *INHERITED]
    if not there:
        shutil.rmtree(box)
    windows_box._forget_deleted()
    before = {path: list(entries) for path, entries in windows_box.access.items()}
    capsys.readouterr()
    assert not _admits_a_server()
    assert "ragon-admin advisor remove" in capsys.readouterr().out
    assert box.exists() == there and windows_box.access == before


def test_server_start_in_another_windows_profile_refuses_without_touching_the_box(
    env, windows_box, windows_setup, tmp_path, monkeypatch
):
    assert run(env, *windows_setup) == 0
    other = tmp_path / "other-profile"
    monkeypatch.setattr(AdvisorServeOnly, "home", staticmethod(lambda: other))
    box = WindowsServiceManager.machine_path()
    windows_box.access[str(box)] = [PLAIN_READ, *INHERITED]
    before = list(windows_box.access[str(box)])
    assert not _admits_a_server()
    assert windows_box.running and windows_box.access[str(box)] == before
    assert not other.exists()


@pytest.mark.parametrize("native_stage", ["win32"], indirect=True)
@pytest.mark.parametrize("late", [False, True], ids=["before the lock", "after the download"])
def test_a_windows_setup_that_is_refused_keeps_no_model_server_off(
    env, windows_box, native_stage, late
):
    """Both identity checks precede any native server stop."""
    peers = iter(["node-a", "node-a", "node-b"] if late else [])

    def peer_id(peer):
        if (node := next(peers, None)) is None:
            raise RuntimeError("no such node")
        return node

    env.peer_id = peer_id
    assert native_stage.setup() == 1
    assert native_stage.running and native_stage.actions == []
    assert (env.source.served != []) == late and next(peers, None) is None
    assert windows_box.image is None and AdvisorState.read(env.root) == AdvisorState()
    assert _admits_a_server()


@pytest.mark.parametrize("native_stage", ["win32"], indirect=True)
def test_a_windows_setup_cut_off_after_registration_restores_the_model_server(
    windows_box, native_stage, capsys
):
    windows_box.fail = "Start-Service"
    capsys.readouterr()
    assert native_stage.setup() == 1
    said = capsys.readouterr().out
    assert "Advisor removed" in said and "stays registered" not in said
    assert windows_box.image is None and _admits_a_server()
    assert native_stage.running and native_stage.actions == ["stop", "stage", "start"]
    assert native_stage.remove() == 0
    assert native_stage.actions.count("start") == 1


@pytest.mark.parametrize("native_stage", ["win32"], indirect=True)
def test_a_windows_setup_whose_undo_fails_says_that_the_stage_stays_registered(
    windows_box, native_stage, monkeypatch, capsys
):
    """#6078: the model server it stopped cannot come back while the registration is there."""
    windows_box.says = "loading"
    windows_box.fail = "delete"
    monkeypatch.setattr(windows_stage_load, "LOAD_WAIT_S", 0.0)
    monkeypatch.setattr(windows_stage_load, "LOOK_EVERY_S", 0.01)
    assert native_stage.setup() == 1
    said = capsys.readouterr().out
    assert windows_box.image is not None and not _admits_a_server()
    assert "stays registered on this box" in said and "ragon-admin advisor remove" in said
    assert "Advisor removed" not in said and "nothing is set up" not in said


@pytest.mark.parametrize("native_stage", ["win32"], indirect=True)
def test_a_windows_setup_whose_last_look_fails_after_a_failed_undo_gives_both_ways_on(
    windows_box, native_stage, monkeypatch, capsys
):
    """#6078: the undo did not get through either, so nothing is known of the registration."""
    windows_box.fail = "Start-Service"
    silent = Mock(side_effect=OSError("the service manager does not answer"))

    def undo(manager, stage, **_):
        monkeypatch.setattr(WindowsServiceManager, "configuration", silent)
        raise OSError("the service manager does not answer")

    monkeypatch.setattr(WindowsServiceManager, "uninstall", undo)
    assert native_stage.setup() == 1 and silent.called
    said = capsys.readouterr().out
    _says_that_nobody_knows_the_registration(said)
    assert "Advisor removed" not in said


@pytest.mark.parametrize("native_stage", ["win32"], indirect=True)
def test_a_windows_removal_starts_the_model_server_only_once_the_service_is_gone(
    env, windows_box, native_stage
):
    assert native_stage.setup() == 0
    windows_box.fail = "delete"
    assert native_stage.remove() == 1
    assert windows_box.image is not None and not _admits_a_server()
    assert native_stage.actions == ["stop", "stage"] and not native_stage.running
    assert AdvisorState.read(env.root).services_off == ["native-model-server"]
    windows_box.fail = None
    assert native_stage.remove() == 0
    assert native_stage.running and native_stage.actions == ["stop", "stage", "start"]
    assert not AdvisorState.read(env.root).services_off
    assert native_stage.remove() == 0
    assert native_stage.actions.count("start") == 1


@pytest.mark.parametrize("native_stage", ["win32"], indirect=True)
def test_windows_removal_restores_a_recorded_server_with_the_preview_off(native_stage):
    env = native_stage.env
    env.windows_pair_enabled = False
    native_stage.running = False
    AdvisorState(services_off=["native-model-server"]).write(env.root)

    assert native_stage.remove() == 0
    assert native_stage.running and native_stage.actions == ["start"]
    assert not AdvisorState.read(env.root).services_off
    assert native_stage.remove() == 0
    assert native_stage.actions == ["start"]


@pytest.mark.parametrize("native_stage", ["win32"], indirect=True)
@pytest.mark.parametrize("operation", ["start", "restart"])
def test_windows_release_refusal_precedes_the_live_model_check(native_stage, operation, capsys):
    native_stage.env.windows_pair_enabled = False
    assert run(native_stage.env, operation) == 1
    assert LATER in capsys.readouterr().out
    assert native_stage.running and native_stage.actions == []


def test_a_windows_setup_a_server_and_a_removal_take_the_locks_in_one_order(
    env, windows_box, windows_setup, monkeypatch
):
    """The box, the profile's gate, the profile: in another order two of them could wait for each other."""
    order = [
        str(WindowsServiceManager.machine_path() / link_authorization.BOX_LOCK_NAME),
        str(Path.home() / link_authorization.GATE_REL),
        str(env.root / link_authorization.LOCK_NAME),
    ]
    Path(order[0]).touch()  # an earlier setup made it
    taken = []
    take = LinkAuthorization._take

    def noted(handle, wait_s):
        assert LinkAuthorization._names() == {*order[: order.index(handle.name)]}
        taken.append(handle.name)
        take(handle, wait_s)

    monkeypatch.setattr(LinkAuthorization, "_take", noted)
    ended = []
    commands = [
        lambda: _admits_a_server(),
        lambda: VLLMServerManager._end_gate(8000, ended.append),
        lambda: run(env, *windows_setup) == 0,
        lambda: VLLMServerManager._end_gate(8000, ended.append),
        lambda: run(env, "remove") == 0,
    ]
    monkeypatch.setattr(ModelGate, "stop_accounts", lambda: None)
    monkeypatch.setattr(ModelGate, "stop_web", lambda: None)
    monkeypatch.setattr(VLLMServerManager, "_another_gate_runs", staticmethod(lambda port: False))
    for command in commands:
        taken.clear()
        assert command() in (True, None)
        assert taken and taken == order * (len(taken) // len(order))
    assert ended == [8000]  # the gate of the half stays


def test_a_server_start_refuses_while_a_windows_setup_still_holds_the_box(
    env, windows_box, monkeypatch
):
    """A short try is short for every lock, so the start sees the half that was recorded meanwhile."""
    ready, recorded, done = (threading.Event() for _ in range(3))

    def setup() -> None:
        with LinkAuthorization.lock(env.root, installing=True):
            ready.set()
            recorded.wait(30)
            AdvisorState(half=0, peer="stage-peer").write(env.root)
            done.wait(10)

    holder = threading.Thread(target=setup)
    holder.start()
    assert ready.wait(30)
    threading.Timer(0.5, recorded.set).start()
    admitted = _admits_a_server()
    held = holder.is_alive()
    done.set()
    holder.join(30)
    assert not admitted and held


@pytest.fixture
def no_box_folder(windows_box):
    """The box's Advisor folder, which no setup has made yet."""
    folder = WindowsServiceManager.machine_path()
    shutil.rmtree(folder)
    return folder


LATER = "The Advisor for Windows comes in Ragon 0.9.13."


@pytest.fixture(params=[None, "", "advisor_windows_pair = false", 'advisor_windows_pair = "true"'])
def windows_release(request, no_box_folder, log_in_file, monkeypatch, tmp_path, capsys):
    """`ragon-admin advisor` of a Windows box without the switch; gives its exit code and its output.

    The words go through the real parser and the settings file through the real reader.
    """
    settings = tmp_path / "ragon.toml"
    if request.param is not None:
        settings.write_text(f"[features]\n{request.param}\n", encoding="utf-8")
    for module in (advisor_command, dreamference_cli_controller):
        monkeypatch.setattr(module, "_WINDOWS", sys.platform)
    monkeypatch.setattr(SshLinkProbe, "measure", lambda *_: pytest.fail("it asked the other box"))
    monkeypatch.setenv("XDG_STATE_HOME", str(tmp_path / "state"))
    run_cli = dreamference_cli_controller.DreamferenceCLIController.run_cli

    def command(*words: str, start=run_cli, before: tuple[str, ...] = ()) -> tuple[int, str]:
        capsys.readouterr()
        with pytest.raises(SystemExit) as info:
            start(["--config", str(settings), *before, "advisor", *words])
        log_in_file.flush()  # A thread writes the log; the process's end waits for it too.
        return info.value.code, "".join(capsys.readouterr())

    return command


@pytest.fixture
def seen(windows_box, tmp_path):
    """Every file of the profile and of the box, the service, the access lists and the changes asked for."""
    scm = windows_box

    def look() -> tuple[object, ...]:
        scm._forget_deleted()
        files = {
            str(path): path.read_bytes() if path.is_file() else None
            for folder in {tmp_path, Path.home()}
            for path in folder.rglob("*")
        }
        asked = [argv for argv in scm.commands if argv[1:2] != ["query"]]
        access = {path: list(entries) for path, entries in scm.access.items()}
        return files, (scm.image, scm.name, scm.running), access, asked

    return look


@pytest.mark.parametrize("folder", ["no machine folder", "an empty one", "one with its lock"])
@pytest.mark.parametrize(
    ("words", "code"),
    [
        (("setup", "--half", "0", "--peer", "SECOND"), 1),
        (("setup", "--half", "1", "--peer", "FIRST"), 1),
        (("setup",), 2),
        (("start",), 1),
        (("stop",), 1),
        (("restart",), 1),
        (("status",), 3),
        (("remove",), 0),
        (("remove", "--purge"), 0),
        (("text-only", "on"), 1),
        (("text-only", "off"), 1),
    ],
    ids=lambda value: " ".join(value) if isinstance(value, tuple) else "",
)
def test_without_the_switch_windows_has_no_advisor_and_every_command_says_when_it_comes(
    windows_release, seen, no_box_folder, words, code, folder
):
    """Ragon 0.9.12 has no Advisor on Windows: a command changes nothing and names 0.9.13.

    The machine folder outlives every removal, so by itself it is no setup.
    """
    if folder != "no machine folder":
        no_box_folder.mkdir()
    if folder == "one with its lock":
        (no_box_folder / link_authorization.BOX_LOCK_NAME).touch()
    before = seen()
    exit_code, said = windows_release(*words)
    assert exit_code == code
    assert said.count(LATER) == 1, said
    # Nor does it send anybody to the switch, to a setup or to a removal.
    assert not re.search(r"advisor_windows_pair|\[features\]|preview off|setup|removed", said, re.I)
    assert seen() == before


CLEAN_UP = [("stop",), ("remove",), ("remove", "--purge")]


@pytest.mark.parametrize("folder", ["no machine folder", "an empty one"])
@pytest.mark.parametrize("words", CLEAN_UP, ids=" ".join)
def test_without_the_switch_the_console_entry_leaves_an_unused_windows_machine_as_it_is(
    windows_release, seen, no_box_folder, words, folder
):
    """The installed program keeps a log of every run; a clean-up with nothing to do makes none."""
    if folder == "an empty one":
        no_box_folder.mkdir()
    before = seen()
    code, said = windows_release(*words, start=dreamference_cli_controller.main)
    assert code == (words == ("stop",)) and said.count(LATER) == 1, said
    assert seen() == before


@pytest.mark.parametrize("words", [("status",), *CLEAN_UP], ids=" ".join)
def test_without_the_switch_every_other_run_of_the_console_entry_is_logged(
    env, windows_release, windows_setup, tmp_path, words
):
    assert run(env, *windows_setup) == 0
    code, _ = windows_release(*words, start=dreamference_cli_controller.main)
    assert code == 0 and (tmp_path / "state/dreamference/logs/admin.log").is_file()


LATE_WRITER = """
import time
from dreamference.config.log_writer import LogWriter

process = LogWriter.process
LogWriter.process = lambda self, record: (time.sleep(0.3), process(self, record))
"""
# A write that failed keeps the writer quiet for a second.
FAILED_WRITE = """
import time
from dreamference.config.setup_logging import ragon_log

ragon_log.retry_at = time.time() + 600
"""


@pytest.mark.parametrize(
    ("inherited", "before"),
    [
        ({"JOURNAL_STREAM": "8:17978"}, ""),
        ({"RAGON_LOG_SINK": "stderr"}, ""),
        ({"RAGON_LOG": "off"}, ""),
        ({}, LATE_WRITER),
        ({}, FAILED_WRITE),
    ],
    ids=["journal", "stderr", "log off", "late writer", "failed write"],
)
def test_the_logged_run_does_not_depend_on_what_started_the_tests_or_ran_before(
    tmp_path, inherited, before
):
    """One logged run in a pytest of its own, after what made it fail in the hosted job (#5179)."""
    (tmp_path / "ran_before.py").write_text(before, encoding="utf-8")
    test = test_without_the_switch_every_other_run_of_the_console_entry_is_logged.__name__
    repo = Path(__file__).resolve().parent.parent
    own = {
        name: value
        for name, value in os.environ.items()
        if name not in ("JOURNAL_STREAM", "RAGON_LOG", "RAGON_LOG_SINK")
        and not name.startswith("PYTEST_")
    }
    ran = subprocess.run(
        [
            *(sys.executable, "-m", "pytest", "-q", "-p", "no:cacheprovider", "-p", "ran_before"),
            *(f"--basetemp={tmp_path / 'inner'}", f"{__file__}::{test}[None-status]"),
        ],
        env={**own, **inherited, "PYTHONPATH": os.pathsep.join((str(tmp_path), str(repo)))},
        cwd=repo,
        capture_output=True,
        text=True,
        timeout=120,
        check=False,
    )
    assert ran.returncode == 0 and "1 passed" in ran.stdout, ran.stdout + ran.stderr


@pytest.mark.parametrize("words", CLEAN_UP, ids=" ".join)
def test_without_the_switch_a_removed_windows_setup_leaves_nothing_to_clean_up(
    env, windows_release, seen, windows_setup, words
):
    """What stays is the locks and a record that names no setup."""
    assert run(env, *windows_setup) == 0
    assert run(env, "remove", "--purge") == 0
    before = seen()
    code, said = windows_release(*words, start=dreamference_cli_controller.main)
    assert code == (words == ("stop",))
    assert said.count(LATER) == 1 and "removed" not in said, said
    assert seen() == before


@pytest.mark.parametrize("words", CLEAN_UP, ids=" ".join)
def test_without_the_switch_a_person_who_may_not_look_into_the_machine_folder_is_told_so(
    windows_release, seen, no_box_folder, monkeypatch, words
):
    """Only an administrator can see whether an offer is left there; nothing is written meanwhile."""
    no_box_folder.mkdir()
    before = seen()
    is_dir = Path.is_dir

    def denied(path, **how):
        if path.parent == no_box_folder:
            raise PermissionError(errno.EACCES, "Access is denied", str(path))
        return is_dir(path, **how)

    with monkeypatch.context() as patch:
        patch.setattr(Path, "is_dir", denied)
        code, said = windows_release(*words, start=dreamference_cli_controller.main)
    assert code == 1
    assert said.count(LATER) == 1 and link_authorization.NOT_ALLOWED in said, said
    assert seen() == before


VERBS = ("setup", "start", "stop", "restart", "status", "remove", "text-only")
SHORT = [("-h",), ("--he",), ("setup", "--he"), ("remove", "--he")]
ASKED_HOW = [((), 1), (("--help",), 0), *(((verb, "--help"), 0) for verb in VERBS)]
ASKED_HOW += [(words, 0) for words in SHORT]
MISTYPED = [("begin",), ("setup", "--half", "2"), ("setup", "--h"), ("text-only",)]
UNKNOWN = [
    *(("--all",), ("--all", "remove"), ("setup", "--machines", "a", "b", "c"), ("status", "now")),
    *((verb, "--all") for verb in VERBS if verb != "text-only"),
    ("text-only", "on", "--all"),
]


@pytest.mark.parametrize(
    ("words", "code"),
    [*ASKED_HOW, *((words, 2) for words in MISTYPED)],
    ids=lambda value: " ".join(value) or "alone" if isinstance(value, tuple) else "",
)
def test_without_the_switch_the_help_on_windows_says_when_the_advisor_comes(
    windows_release, seen, words, code
):
    before = seen()
    exit_code, said = windows_release(*words)
    assert exit_code == code
    assert said.count(LATER) == 1, said
    assert not re.search(r"advisor_windows_pair|\[features\]", said), said
    assert seen() == before


@pytest.mark.parametrize("words", UNKNOWN, ids=" ".join)
def test_without_the_switch_an_unknown_option_of_the_advisor_says_when_it_comes(
    windows_release, seen, words
):
    before = seen()
    code, said = windows_release(*words)
    assert code == 2 and said.count(LATER) == 1, said
    assert "ragon-admin: error: unrecognized arguments: " in said, said
    assert seen() == before


def test_without_the_switch_an_unknown_option_before_the_advisor_says_when_it_comes(
    windows_release,
):
    code, said = windows_release("remove", before=("--all",))
    assert code == 2 and said.count(LATER) == 1, said
    assert "error: unrecognized arguments: --all" in said


@pytest.mark.parametrize(
    "spelling", ["--config FILE", "--config=FILE", "--conf FILE", "--c FILE", "--co=FILE"]
)
@pytest.mark.parametrize("words", [("setup", "--help"), ("remove", "--all"), ()], ids=" ".join)
@pytest.mark.parametrize("preview", [True, False])
def test_the_help_on_windows_follows_the_settings_file_that_the_command_uses(
    monkeypatch, tmp_path, capsys, spelling, words, preview
):
    """Another file, and one that is named after the subcommand, where no such option is, say the opposite."""
    files = {name: tmp_path / f"{name}.toml" for name in ("used", "other")}
    for name, path in files.items():
        switch = str(preview == (name == "used")).lower()
        path.write_text(f"[features]\nadvisor_windows_pair = {switch}\n", encoding="utf-8")
    monkeypatch.setenv("DREAMFERENCE_CONFIG_PATH", str(files["other"]))
    for module in (advisor_command, dreamference_cli_controller):
        monkeypatch.setattr(module, "_WINDOWS", sys.platform)
    controller = dreamference_cli_controller.DreamferenceCLIController
    named = spelling.replace("FILE", str(files["used"])).split(" ")
    assert controller.build_parser().parse_args([*named, "advisor"]).config == str(files["used"])
    after = ["--config", str(files["other"])] if words else []
    for argv in ([*named, "advisor", *words], [*named, "advisor", *words[:1], *after, *words[1:]]):
        with pytest.raises(SystemExit):
            controller.run_cli(argv)
        assert (LATER in "".join(capsys.readouterr())) == (not preview), argv


@pytest.fixture
def advisor_on_windows_host(monkeypatch):
    for module in (advisor_command, dreamference_cli_controller):
        monkeypatch.setattr(module, "sys", Mock(wraps=sys, platform="win32"))


@pytest.mark.usefixtures("advisor_on_windows_host")
@pytest.mark.parametrize("words", [["remove", "--all"], ["--all"]], ids=" ".join)
def test_an_unknown_option_of_the_advisor_is_elsewhere_refused_as_it_was(
    monkeypatch, tmp_path, words, capsys
):
    for module in (advisor_command, dreamference_cli_controller):
        monkeypatch.setattr(module, "_WINDOWS", "not this one")
    controller = dreamference_cli_controller.DreamferenceCLIController
    with pytest.raises(SystemExit) as info:
        controller.run_cli(["--config", str(tmp_path / "none.toml"), "advisor", *words])
    said = f"{controller.build_parser().format_usage()}ragon-admin: error: unrecognized arguments: "
    assert info.value.code == 2 and capsys.readouterr().err == f"{said}--all\n"


@pytest.mark.parametrize("system", ["another system", "Windows with the switch"])
@pytest.mark.parametrize("words", [(), ("--help",), ("setup", "--help")], ids=repr)
def test_the_help_of_the_advisor_is_otherwise_as_it_was(
    monkeypatch, tmp_path, system, words, capsys
):
    settings = tmp_path / "ragon.toml"
    settings.write_text("[features]\n", encoding="utf-8")
    if system == "another system":  # also when the tests run on Windows
        for module in (advisor_command, dreamference_cli_controller):
            monkeypatch.setattr(module, "_WINDOWS", "not this one")
    if system == "Windows with the switch":
        settings.write_text("[features]\nadvisor_windows_pair = true\n", encoding="utf-8")
        for module in (advisor_command, dreamference_cli_controller):
            monkeypatch.setattr(module, "_WINDOWS", sys.platform)
    controller = dreamference_cli_controller.DreamferenceCLIController
    parser = controller.build_parser().command_groups["advisor"][0]
    if words[:1] == ("setup",):
        parser = parser._subparsers._group_actions[0].choices["setup"]
    with pytest.raises(SystemExit):
        controller.run_cli(["--config", str(settings), "advisor", *words])
    said = capsys.readouterr().out
    assert said == parser.format_help() and LATER not in said


def _registered(env):
    assert run(env, "setup", "--half", "0", "--peer", "stage-peer") == 0


def _model_kept(env):
    _registered(env)
    assert run(env, "remove") == 0
    assert model_files(env)


def _only_the_offer(env):
    WindowsPairFiles(env.windows_service).offer(env.keys.own_public())


@pytest.mark.parametrize("arrange", [_registered, _model_kept, _only_the_offer])
@pytest.mark.parametrize("words", CLEAN_UP, ids=" ".join)
def test_without_the_switch_an_earlier_windows_setup_can_still_be_stopped_and_removed(
    env, windows_release, windows_box, seen, arrange, words
):
    """Whoever tried the pair gets rid of all of it: the service, the model and the offer."""
    arrange(env)
    kept, before = model_files(env), seen()
    code, said = windows_release(*words)
    after = seen()
    assert not windows_box.running and _offer(windows_box) is None
    assert model_files(env) == ([] if "--purge" in words else kept)
    if words != ("stop",):
        assert code == 0 and "Advisor removed" in said and windows_box.image is None
    elif arrange is _model_kept:  # a model that nothing runs has nothing to stop
        assert code == 1 and LATER in said and after == before
    else:
        assert code == 0 and "stop complete" in said and after[1][:2] == before[1][:2]


@pytest.mark.parametrize("profile", ["the same profile", "another profile"])
def test_a_server_start_sees_a_first_windows_setup_that_began_after_its_look(
    env, no_box_folder, monkeypatch, tmp_path, profile, capsys
):
    """The start finds no lock of the box, and before it has its own locks a setup makes and takes one."""
    ready, done = threading.Event(), threading.Event()
    own_gate, other = LinkAuthorization._gate, tmp_path / "other profile"
    other.mkdir()
    same = profile == "the same profile"

    def setup() -> None:
        with LinkAuthorization.lock(env.root if same else other, installing=True):
            ready.set()
            done.wait(60)

    holder = threading.Thread(target=setup)

    def gate():
        if threading.current_thread() is holder:
            return own_gate() if same else (other / "gate").open("a+b")
        if not ready.is_set():
            assert not no_box_folder.exists()
            holder.start()
            assert ready.wait(30)
        return own_gate()

    monkeypatch.setattr(LinkAuthorization, "_gate", staticmethod(gate))
    monkeypatch.setattr(serve_only, "ADMISSION_WAIT_S", 0.0)
    try:
        assert not _admits_a_server()
        assert link_authorization.BUSY in capsys.readouterr().out
    finally:
        done.set()
        if holder.ident:
            holder.join(30)
    assert _admits_a_server()


def test_a_first_windows_setup_waits_for_a_server_start_that_made_no_box_folder(env, no_box_folder):
    refused = []

    def setup() -> None:
        try:
            with LinkAuthorization.lock(env.root, installing=True, wait_s=0.2):
                refused.append("")
        except StageStopError as error:
            refused.append(str(error))

    with AdvisorServeOnly.admission():
        assert not no_box_folder.exists()
        for _ in range(2):  # the first of them has made the folder, and the next finds it
            holder = threading.Thread(target=setup)
            holder.start()
            holder.join(30)
    setup()
    assert refused == [link_authorization.BUSY, link_authorization.BUSY, ""]


@pytest.mark.parametrize("owner", ["link", "other"])
def test_windows_setup_checks_who_owns_the_box_folder_before_it_changes_its_access(
    env, windows_scm, windows_setup, monkeypatch, owner
):
    """Bug #3647: a linked or foreign RagonAdvisor folder is refused with its access list as it was."""
    monkeypatch.setattr(WindowsServiceManager, "here", staticmethod(lambda: True))
    monkeypatch.setattr(WindowsServiceManager, "machine_folder", MACHINE_FOLDER)
    box = WindowsServiceManager.machine_path()
    box.mkdir(exist_ok=True)
    windows_scm.access[str(box)] = [PLAIN_READ, *INHERITED]
    windows_scm.owner = owner
    before = {path: list(entries) for path, entries in windows_scm.access.items()}
    assert run(env, *windows_setup) == 1
    assert windows_scm.access == before


@LONE
def test_windows_lone_entry_outlives_a_setup_with_another_model_folder(
    env, windows_scm, windows_setup, lone
):
    """The service's account has the same SID each time, so the entry is of use to the next setup."""
    old = (env.root / "model").resolve()
    old.mkdir(parents=True)
    windows_scm.access[str(old)] = list(lone)
    assert run(env, *windows_setup) == 1 and windows_scm.image is None
    env.root = env.root.with_name("second-profile")
    assert run(env, *windows_setup) == 0 and windows_scm.running
    assert env.windows_service.configuration().model != old
    assert windows_scm.access[str(old)] == lone
    assert run(env, "remove") == 0 and windows_scm.access[str(old)] == lone


@pytest.mark.parametrize("when", ["while it asks and downloads", "after the last check"])
def test_windows_setup_refuses_a_lone_entry_that_comes_while_it_runs(
    env, windows_scm, windows_setup, monkeypatch, when, capsys
):
    model = (env.root / "model").resolve()
    owner, name = (
        (WindowsServiceManager, "install")
        if when == "after the last check"
        else (type(env.keys), "peer_public")
    )
    whole = getattr(owner, name)

    def beside(*args):
        windows_scm.access[str(model)] = [windows_scm.OWN[1]]
        return whole(*args)

    monkeypatch.setattr(owner, name, beside)
    assert run(env, *windows_setup) == 1
    said = capsys.readouterr().out
    assert all(each in said for each in _refusal(windows_scm, model))
    assert windows_scm.access[str(model)] == [windows_scm.OWN[1]] and not windows_scm.running
    assert (windows_scm.image is None) == (when != "after the last check")
    assert run(env, "remove") == 0 and windows_scm.image is None
    assert windows_scm.access[str(model)] == [windows_scm.OWN[1]]


def test_windows_removal_from_another_profile_without_the_service_says_where_to_run_it(
    env, windows_scm, windows_setup, tmp_path, capsys
):
    """Only the registration and the profile that ran the setup name the model folder."""
    own = env.root
    assert run(env, *windows_setup) == 0
    windows_scm.running, windows_scm.image = False, None
    env.root = tmp_path / "another profile"
    assert run(env, "remove") == 0
    assert ELSEWHERE in capsys.readouterr().out and windows_scm.grants
    assert run(env, "remove") == 0  # nothing of a setup is on the box any more
    assert ELSEWHERE not in capsys.readouterr().out
    env.root = own
    assert run(env, "remove") == 0
    assert ELSEWHERE not in capsys.readouterr().out and not windows_scm.grants


def test_windows_setup_refuses_a_model_folder_that_has_no_access_list(
    env, windows_scm, windows_setup, monkeypatch, capsys
):
    """The first entry of a list that was not there would shut everyone else out."""
    monkeypatch.setattr(windows_access_list, "windows_dacl", lambda path: "D:NO_ACCESS_CONTROL")
    assert run(env, *windows_setup) == 1
    assert "has no access list" in capsys.readouterr().out
    assert not any(argv[1] == str(env.root / "model") for argv in windows_scm.commands)


def _offer(scm) -> dict | None:
    """What this box answers the paired nodes with; None when it refuses them."""
    path = WindowsServiceManager.machine_folder() / "pair" / "offer.json"
    return json.loads(path.read_text("utf-8")) if path.exists() else None


def test_windows_setup_offers_the_half_to_its_peer_until_the_remove(
    env, windows_scm, windows_setup
):
    assert _offer(windows_scm) is None
    assert run(env, *windows_setup) == 0
    peer = NodeServe.key_tag("ssh-ed25519 AAAApeer")
    assert _offer(windows_scm) == {"key": OWN_PUBLIC, "peer": peer}
    assert run(env, "stop") == 0
    assert _offer(windows_scm)["peer"] == peer
    assert run(env, "remove") == 0
    assert _offer(windows_scm) is None


def test_windows_setup_offers_its_key_before_it_asks_the_peer(
    env, windows_scm, windows_setup, capsys
):
    """Each box needs the other's key, so the first setup must leave something to ask for."""
    asked = []

    def refuses(peer):
        asked.append(_offer(windows_scm))
        raise RuntimeError(f"{peer} answers nothing yet")

    probe = env.probe
    env.probe = SimpleNamespace(measure=refuses)
    assert run(env, *windows_setup) == 1
    assert asked == [{"key": OWN_PUBLIC, "peer": ""}] == [_offer(windows_scm)]
    assert windows_scm.image is None
    env.probe = probe
    assert run(env, *windows_setup) == 0
    env.probe = SimpleNamespace(measure=refuses)
    kept = _offer(windows_scm)
    assert run(env, *windows_setup) == 1  # the one that runs keeps its peer
    assert kept["peer"] and _offer(windows_scm) == kept


def test_windows_offers_nothing_with_the_preview_off(env, windows_scm, windows_setup):
    env.windows_pair_enabled = False
    assert run(env, *windows_setup) == 1
    assert _offer(windows_scm) is None and windows_scm.commands == []
    env.windows_pair_enabled = True
    assert run(env, *windows_setup) == 0
    kept = _offer(windows_scm)
    env.windows_pair_enabled = False
    assert run(env, "stop") == 0
    assert _offer(windows_scm) is None
    assert run(env, "start") == 1
    assert _offer(windows_scm) is None
    env.windows_pair_enabled = True
    assert run(env, "start") == 0
    assert _offer(windows_scm) == kept


def test_windows_gives_the_paired_login_the_pair_folder_and_nothing_else(
    env, windows_scm, windows_setup
):
    assert run(env, *windows_setup) == 0
    pair = str(WindowsServiceManager.machine_folder() / "pair")
    admins = ["*S-1-5-18:(OI)(CI)F", "*S-1-5-32-544:(OI)(CI)F"]
    assert windows_scm.opened[pair] == [*admins, "RagonJob:(OI)(CI)RX"]
    named = {folder for folder, who in windows_scm.opened.items() if "RagonJob" in str(who)}
    assert named == {pair}


def test_windows_gives_the_service_its_key_before_the_start_and_no_other_account(
    env, windows_scm, windows_setup
):
    machine, written = WindowsServiceManager.machine_folder(), []
    write = Path.write_bytes
    with pytest.MonkeyPatch.context() as patch:
        patch.setattr(
            Path,
            "write_bytes",
            lambda path, data: (
                written.append((path, list(windows_scm.opened.get(str(path.parent), []))))
                or write(path, data)
            ),
        )
        assert run(env, *windows_setup) == 0
    admins = ["*S-1-5-18:(OI)(CI)F", "*S-1-5-32-544:(OI)(CI)F"]
    service = f"*{windows_scm.SID}"
    reads = [*admins, f"{service}:(OI)(CI)RX"]
    keys = [grants for path, grants in written if path.name == "link.key"]
    assert keys == [reads], "written once, in a folder that was closed before"
    assert windows_scm.opened == {
        str(machine / "pair"): [*admins, "RagonJob:(OI)(CI)RX"],
        str(machine / "pair" / "state.json"): [f"{service}:(R,W)"],
        str(machine / "link"): reads,
        str(machine / "run"): [*admins, f"{service}:(OI)(CI)M"],
    }
    assert (machine / "link" / "link.key").read_text() == "PRIVATE-OWN"
    assert (machine / "link" / "link.peers").read_text() == "ssh-ed25519 AAAApeer\n"
    engine = _node_program(ENGINE)
    assert json.loads((machine / "link" / "stage.json").read_text()) == {
        "engine": str(engine),
        "build": hashlib.sha256(engine.read_bytes()).hexdigest(),
        "manifest": env.manifest_sha256,
        "split": "24",
        "node": AdvisorState.read(env.root).peer_node,
    }
    assert "PRIVATE-OWN" not in (machine / "pair" / "offer.json").read_text()
    assert run(env, "remove") == 0
    assert not [path for path in machine.iterdir() if path.is_dir()]


@pytest.mark.parametrize("half", [0, 1])
def test_windows_setup_hands_the_launcher_the_front_and_opens_the_port_of_the_back(
    env, windows_scm, half
):
    assert run(env, "setup", "--half", str(half), "--peer", "stage-peer") == 0
    state = AdvisorState.read(env.root)
    assert state.url == ("http://127.0.0.1:8730" if half == 0 else "")
    key, peers = ((env.root / name).read_bytes() for name in ("link.key", "link.peers"))
    digest = LinkBinding.digest("stage-peer", state.url, "", b"", key, peers)
    assert (env.root / "link.bind").read_text() == f"{digest}\n"
    assert bool(windows_scm.port) == (half == 1)
    if half == 1:
        assert f"-LocalPort 7611 -Program '{_node_program(ENGINE)}'" in windows_scm.port
        assert "-Profile Private,Domain" in windows_scm.port
    assert run(env, "remove") == 0
    assert windows_scm.port is None


def test_windows_setup_after_an_update_starts_the_new_program(env, windows_scm, windows_setup):
    def restarted() -> bool:
        windows_scm.commands.clear()
        assert run(env, *windows_setup) == 0
        return any("Stop-Service" in argv[-1] for argv in windows_scm.commands)

    assert run(env, *windows_setup) == 0
    assert not restarted(), "a stage that is as it was keeps running"
    _node_program(ENGINE).write_bytes(b"the next release")
    assert run(env, "status") == 1
    assert restarted() and run(env, "status") == 0


@pytest.mark.parametrize("which", ["peer", "own"])
@pytest.mark.parametrize("fail", [None, "Stop-Service", "Start-Service"])
def test_windows_setup_with_a_new_key_leaves_no_stage_running_on_the_old_one(
    env, windows_scm, windows_setup, which, fail
):
    """The service read its files when it started, so what it runs on is what lay there then."""
    assert run(env, *windows_setup) == 0
    if which == "peer":
        env.keys.peer_key = "ssh-ed25519 AAAAnewpeer"
    else:
        env.keys.path.write_text("PRIVATE-NEW")
    if fail:  # a setup that ends half way is run again, and must not take the files for the stage
        windows_scm.fail = fail
        assert run(env, *windows_setup) == 1
        windows_scm.fail = None
        assert windows_scm.running == (fail == "Stop-Service")
    stopped_before = not windows_scm.running
    windows_scm.commands.clear()
    assert run(env, *windows_setup) == 0
    scripts = [argv[-1] for argv in windows_scm.commands]
    assert stopped_before or any("Stop-Service" in script for script in scripts)
    assert windows_scm.running


HEALTH = [
    (0, "up", "", "ready, and connected to the other half", "connected", 0),
    (
        0,
        "down",
        "the link was lost",
        "loaded, but without the other half (the link was lost)",
        "",
        1,
    ),
    (0, "loading", "", "loading the model", "not connected", 1),
    (0, "stopped", "the engine ended with exit code 75", "not running (the engine", "", 1),
    (1, "listening", "", "ready, and waiting for stage 0", "status` there says how it is", 0),
    (1, "up", "", "ready, and connected to the other half", "status` there says how it is", 0),
    (1, "down", "it ended", "ready, and waiting for stage 0 (it ended)", "", 0),
    (1, "loading", "", "loading the model", "", 1),
]


@pytest.mark.parametrize("case", HEALTH, ids=lambda case: f"{case[0]}-{case[1]}")
def test_windows_status_has_a_line_for_each_stage(env, windows_scm, case, capsys):
    half, state, why, here, there, code = case
    assert run(env, "setup", "--half", str(half), "--peer", "stage-peer") == 0
    windows_scm.tell(state, why)
    capsys.readouterr()
    assert run(env, "status") == code
    lines = capsys.readouterr().out.splitlines()
    (own,) = [line for line in lines if line.startswith(f"Stage {half} on this box: ")]
    (other,) = [line for line in lines if line.startswith(f"Stage {1 - half} on stage-peer: ")]
    assert here in own and there in other
    assert ("Sessions can continue without advice." in lines) == (code == 1)


SERVING = {0: "up", 1: "down"}
STARTING = "starting"
SILENT = "not known (it has said nothing for 10 seconds)"
ANOTHER = "not known (it runs another half, program, model or split than setup recorded)"
UNREADABLE = "not known (what it says of itself could not be read)"
# What a heartbeat says otherwise than the one of the installed half, from this start of its service.
FOREIGN = {
    "too old": (lambda scm: {"at": scm.clock - 10_001}, SILENT),
    "of another boot": (lambda scm: {"at": scm.clock + 1}, SILENT),
    "without a time": (lambda scm: {"at": None}, SILENT),
    "of another process": (lambda scm: {"start": f"{scm.process - 1} {scm.created}"}, STARTING),
    "of the id's last owner": (lambda scm: {"start": f"{scm.process} {scm.created - 1}"}, STARTING),
    "without a start": (lambda scm: {"start": None}, STARTING),
    "of another program": (lambda scm: {"build": "0" * 64}, ANOTHER),
    "of another model": (lambda scm: {"manifest": "0" * 64}, ANOTHER),
    "of another split": (lambda scm: {"split": "7"}, ANOTHER),
}


def _own_line(half: int, out: str) -> str:
    (line,) = [each for each in out.splitlines() if each.startswith(f"Stage {half} on this box: ")]
    return line


@pytest.fixture(params=[0, 1])
def half(request, env, windows_scm, capsys):
    """An installed half whose stage serves."""
    assert run(env, "setup", "--half", str(request.param), "--peer", "stage-peer") == 0
    windows_scm.tell(SERVING[request.param])
    assert run(env, "status") == 0
    capsys.readouterr()
    return request.param


@pytest.mark.parametrize("kind", FOREIGN)
def test_windows_status_believes_only_this_start_of_the_installed_half(
    env, windows_scm, half, kind, capsys
):
    other, words = FOREIGN[kind]
    windows_scm.tell(SERVING[half], **other(windows_scm))
    assert run(env, "status") == 1
    out = capsys.readouterr().out
    assert _own_line(half, out) == f"Stage {half} on this box: {words}."
    assert "Windows service: running." in out and "Sessions can continue without advice." in out


@pytest.mark.parametrize("typed", [int, bool])
def test_windows_status_believes_no_health_of_the_other_half(env, windows_scm, half, typed, capsys):
    """`true` equals 1 in Python and names no half."""
    windows_scm.tell(SERVING[half], half=1 - half if typed is int else bool(half))
    assert run(env, "status") == 1
    assert _own_line(half, capsys.readouterr().out) == f"Stage {half} on this box: {ANOTHER}."


@pytest.fixture(params=[False, True], ids=["another id", "the same id"])
def ids(request, half, windows_scm):
    """The process ids of the starts after the one that set the half up."""
    windows_scm.reuses = request.param


@pytest.mark.usefixtures("ids")
@pytest.mark.parametrize("by", ["restart", "an equal setup"])
def test_windows_status_believes_no_health_from_before_a_restart(
    env, windows_scm, half, by, capsys
):
    """The service runs again and has said nothing yet: what is there is seconds old and complete."""
    path = WindowsServiceManager.machine_path() / "pair" / "state.json"
    before = path.read_text("utf-8")
    if by == "restart":
        windows_scm.speaks = False
        assert run(env, "restart") == 0
    else:
        assert run(env, "remove") == 0
        assert run(env, "setup", "--half", str(half), "--peer", "stage-peer") == 0
        windows_scm.speaks = False
        path.write_text(before)
    assert path.read_text("utf-8") == before
    capsys.readouterr()
    assert run(env, "status") == 1
    assert _own_line(half, capsys.readouterr().out) == f"Stage {half} on this box: starting."
    windows_scm.tell(SERVING[half])
    assert run(env, "status") == 0


@pytest.mark.usefixtures("ids")
@pytest.mark.parametrize("before", [True, False], ids=["before the reading", "after it"])
@pytest.mark.parametrize("then", ["serves", "is silent", "is stopped", "starts once more"])
def test_windows_status_begins_again_when_the_service_starts_meanwhile(
    env, windows_scm, before, then, monkeypatch, capsys
):
    """What the service manager said, and what the file says, must be of one and the same start."""
    half = AdvisorState.read(env.root).half
    left = [2 if then == "starts once more" else 1]
    windows_scm.speaks = then in ("serves", "starts once more")
    windows_scm.says = SERVING[half]

    def meanwhile() -> None:
        if left[0]:
            left[0] -= 1
            windows_scm.running = False
            if then != "is stopped":
                windows_scm.begin()

    record, health = InstalledStage.record, WindowsPairFiles.health

    def checked(stage):
        if before:
            meanwhile()
        return record(stage)

    def read(*args):
        said = health(*args)
        if not before:
            meanwhile()
        return said

    monkeypatch.setattr(InstalledStage, "record", checked)
    monkeypatch.setattr(WindowsPairFiles, "health", read)
    assert run(env, "status") == (0 if then == "serves" else 1)
    out = capsys.readouterr().out
    if then == "starts once more":
        assert "The Windows Advisor stage was restarted or replaced meanwhile. Ask again." in out
        assert "on this box" not in out
        return
    words = {"is silent": "starting", "is stopped": "not running"}
    assert then == "serves" or _own_line(half, out) == f"Stage {half} on this box: {words[then]}."


@pytest.mark.parametrize("corrected", [-3600, -30, 30, 3600])
def test_windows_status_does_not_go_by_the_wall_clock(env, windows_scm, half, corrected, capsys):
    """A correction neither ends a health that the service renews nor renews one that it let expire."""
    windows_scm.corrected = corrected
    assert run(env, "status") == 0
    windows_scm.tell(SERVING[half])
    windows_scm.clock += 10_000
    assert run(env, "status") == 0
    windows_scm.clock += 20_000
    windows_scm.corrected += 30
    assert run(env, "status") == 1
    windows_scm.corrected -= 30
    capsys.readouterr()
    assert run(env, "status") == 1
    assert _own_line(half, capsys.readouterr().out) == f"Stage {half} on this box: {SILENT}."


def test_windows_status_reads_the_clock_after_the_health(env, windows_scm, half, monkeypatch):
    """A health that the service writes between the two would else be of the future."""

    def since_boot() -> int:
        now = windows_scm.clock
        windows_scm.clock += 500
        windows_scm.tell(SERVING[half])
        return now

    monkeypatch.setattr(WindowsServiceManager, "since_boot", staticmethod(since_boot))
    assert run(env, "status") == 0


@pytest.mark.parametrize(
    ("text", "words"),
    [
        ("", STARTING),  # as setup makes it
        ('{"state": "up", "why": ""}', STARTING),
        ("{", UNREADABLE),
        ("[]", UNREADABLE),
        ("1", UNREADABLE),
        (b"\xff", UNREADABLE),
        (None, UNREADABLE),
    ],
)
def test_windows_status_believes_no_health_it_cannot_read(
    env, windows_scm, half, text, words, capsys
):
    path = WindowsServiceManager.machine_path() / "pair" / "state.json"
    if text is None:
        path.unlink()
    else:
        path.write_bytes(text if isinstance(text, bytes) else text.encode())
    assert run(env, "status") == 1
    assert _own_line(half, capsys.readouterr().out) == f"Stage {half} on this box: {words}."


def test_windows_status_says_so_when_the_service_does_not_run(env, windows_scm, half, capsys):
    """The last health is seconds old and says that the stage serves."""
    windows_scm.running = False
    assert run(env, "status") == 1
    out = capsys.readouterr().out
    assert "Windows service: unavailable." in out
    assert _own_line(half, out) == f"Stage {half} on this box: not running."


@pytest.mark.parametrize("answer", ["4001", "4001 x", "Running", "0"])
def test_windows_status_refuses_an_answer_that_names_no_start(
    env, windows_scm, half, answer, monkeypatch, capsys
):
    monkeypatch.setattr(FakeWindowsSCM, "start", answer)
    assert run(env, "status") == 1
    out = capsys.readouterr().out
    assert "Could not read the start of Windows service RagonAdvisor." in out
    assert "on this box" not in out


def test_windows_status_reads_a_half_written_health_again(env, windows_scm, half, monkeypatch):
    """The service writes over the file, so a reading may meet two of its texts in one."""
    path = WindowsServiceManager.machine_path() / "pair" / "state.json"
    whole = path.read_text("utf-8")
    path.write_text(whole + '"}')
    monkeypatch.setattr(time, "sleep", lambda _s: path.write_text(whole))
    assert run(env, "status") == 0


@pytest.mark.parametrize("owner", ["link", "other"])
def test_windows_setup_refuses_a_folder_that_is_not_the_boxs_own(
    env, windows_scm, windows_setup, owner, capsys
):
    windows_scm.owner = owner
    assert run(env, *windows_setup) == 1
    assert "is a link or belongs to another account" in capsys.readouterr().out
    assert _offer(windows_scm) is None and windows_scm.opened == {}
    assert windows_scm.image is None


def test_windows_setup_says_when_the_box_has_no_paired_login(
    env, windows_scm, windows_setup, capsys
):
    windows_scm.fail = "RagonJob"
    assert run(env, *windows_setup) == 1
    assert "native Ragon node of this box and its account RagonJob" in capsys.readouterr().out
    assert _offer(windows_scm) is None and windows_scm.image is None


@pytest.mark.parametrize("peer", ["-x", "two words"])
def test_windows_refuses_bad_peer_before_probing_or_installing(
    env, windows_scm, windows_setup, peer, monkeypatch, capsys
):
    def unexpected_probe(_peer):
        pytest.fail("invalid peer reached the probe")

    monkeypatch.setattr(env.probe, "measure", unexpected_probe)
    assert run(env, *windows_setup[:3], f"--peer={peer}") == 1
    assert "Invalid Advisor peer" in capsys.readouterr().out
    assert env.source.served == []
    assert windows_scm.commands == []


def test_windows_controller_dispatches_lifecycle(monkeypatch, tmp_path):
    config = tmp_path / "ragon.toml"
    monkeypatch.setattr(
        dreamference_cli_controller, "_WINDOWS", dreamference_cli_controller.sys.platform
    )
    seen = []
    monkeypatch.setattr(AdvisorCommand, "default_env", staticmethod(lambda path: path))
    monkeypatch.setattr(
        AdvisorCommand,
        "run",
        classmethod(lambda cls, argv, env=None: seen.append((argv, env)) or 0),
    )
    for argv in (
        ["setup", "--half", "1", "--peer", "stage-peer"],
        ["start"],
        ["stop"],
        ["restart"],
    ):
        with pytest.raises(SystemExit) as info:
            dreamference_cli_controller.DreamferenceCLIController.run_cli(
                ["--config", str(config), "advisor", *argv]
            )
        assert info.value.code == 0
        assert seen[-1] == (argv, str(config))


class NoEngineProgram(StubAdvisorEngine):
    """The engine of a Windows box: its program is not there, so nothing may start or stop it."""

    def unavailable(self) -> str:
        return "its engine program is not installed"

    def load(self, model_dir, half) -> None:
        pytest.fail("Windows started the engine program")

    def unload(self) -> None:
        pytest.fail("Windows stopped the engine program")


def test_windows_needs_no_linux_engine_and_remove_forgets_the_setup(
    env, windows_scm, windows_setup, capsys
):
    env.engine = NoEngineProgram()
    assert run(env, "status") == 3
    assert run(env, *windows_setup) == 0
    assert run(env, "status") == 0
    assert "not available" not in capsys.readouterr().out
    state = AdvisorState.read(env.root)
    assert state.files and state.build and state.manifest == env.manifest_sha256
    assert run(env, "remove") == 0
    assert not any((env.root / name).exists() for name in LINK_FILES)
    assert windows_scm.image is None and not windows_scm.running
    assert AdvisorState.read(env.root) == AdvisorState(peer="stage-peer", link=state.link)


def test_windows_setup_fails_when_the_model_goes_away_before_the_start(
    env, windows_scm, windows_setup, monkeypatch, capsys
):
    fetch = ModelStore.fetch

    def purged(store, *args):
        names = fetch(store, *args)
        store.purge()
        return names

    monkeypatch.setattr(ModelStore, "fetch", purged)
    assert run(env, *windows_setup) == 1
    assert "deleted or changed" in capsys.readouterr().out
    assert windows_scm.image is None and not AdvisorState.read(env.root).installed


@pytest.mark.parametrize("loss", ["none", "weight", "program", "another program", "record"])
def test_windows_status_requires_what_setup_recorded(env, windows_scm, windows_setup, loss, capsys):
    assert run(env, *windows_setup) == 0
    assert run(env, "status") == 0
    program = _node_program(ENGINE)
    if loss == "weight":
        (env.root / "model" / "half0" / "w.bin").unlink()
    if loss == "program":
        program.unlink()
    if loss == "another program":
        program.write_bytes(b"another stage program")
    if loss == "record":
        (env.root / "state.json").unlink()
    capsys.readouterr()
    assert run(env, "status") == (0 if loss == "none" else 1)
    out = capsys.readouterr().out
    if loss == "record":
        assert "has no matching record in this profile" in out
        return
    assert "Windows service: running" in out
    assert ("Run the setup again" in out) == (loss != "none")
    assert ("model: incomplete" in out) == (loss == "weight")
    assert ("The stage program is missing" in out) == ("program" in loss)
    if (
        "program" in loss
    ):  # the setup again records the program that is there, or says there is none
        assert run(env, *windows_setup) == (1 if loss == "program" else 0)
        assert run(env, "status") == (1 if loss == "program" else 0)


@pytest.fixture
def windows_pair(env, windows_scm, windows_setup, monkeypatch):
    """A Windows stage set up with the paired node `stage-peer`, in the box's own advisor folder."""
    env.root = Path.home() / STATE_REL
    record = {"name": "stage-peer", "node": "a" * 32, "old_way": False}
    env.peer_id = lambda peer: record["node"]
    assert run(env, *windows_setup) == 0
    NodePairing._save(record)
    monkeypatch.setattr(NodeCertificate, "withdraw", lambda *_: True)
    return record


def _where(step: str) -> str:
    """The step, and whether this thread asks another box while it holds a lock."""
    held = LinkAuthorization._held.__dict__.get("names")
    return f"{step} under a lock" if held else step


@pytest.mark.parametrize("confirm", [False, True])
def test_windows_setup_is_kept_until_the_unpairing_is_confirmed(
    env, windows_scm, windows_pair, monkeypatch, confirm
):
    """The stage stops before the node is asked, and starts again when the pairing stays."""
    asked = []
    monkeypatch.setattr(
        NodePairing,
        "run",
        lambda *a, **k: (
            asked.append((windows_scm.running, _where("asked")))
            or subprocess.CompletedProcess([], 0 if confirm else 255)
        ),
    )
    message = NodePairing.forget(windows_pair)
    assert asked == [(False, "asked")] and not windows_scm.running
    assert bool(message) == (not confirm)
    assert NodePairing.record_path(windows_pair["node"]).exists() == (not confirm)
    assert AdvisorState.read(env.root).installed == (not confirm)
    assert (windows_scm.image is None) == confirm and bool(windows_scm.grants) == (not confirm)
    if not confirm:
        assert "run `ragon-admin advisor start` to start it" in message
        assert run(env, "start") == 0 and run(env, "status") == 0


@pytest.mark.parametrize("incoming", [False, True])
def test_windows_unpair_keeps_its_records_until_the_service_has_stopped(
    env, windows_scm, windows_pair, monkeypatch, incoming, capsys
):
    asked = []
    monkeypatch.setattr(
        NodePairing,
        "run",
        lambda *a, **k: asked.append(a) or subprocess.CompletedProcess([], 0),
    )
    key = "ssh-ed25519 AAAApeer"
    tag = NodeServe.key_tag(key)
    auth = NodeServe.authorized_keys()
    auth.parent.mkdir(parents=True, exist_ok=True)
    auth.write_text(NodePairing.authorized_line(key, f"{SERVE_JOB} {tag}") + "\n")

    def unpair() -> bool:
        if incoming:
            return NodeServe.serve("unpair", tag) == 0
        return NodePairing.remove("stage-peer")

    def kept() -> bool:
        return tag in auth.read_text() if incoming else NodePairing.record_path("a" * 32).exists()

    before = AdvisorState.read(env.root)
    windows_scm.fail = "Stop-Service"
    assert not unpair()
    assert windows_scm.running and kept()
    assert AdvisorState.read(env.root) == before and (env.root / "link.peers").is_file()
    if incoming:
        assert "Could not stop the advisor stage" in capsys.readouterr().err

    windows_scm.fail = None
    assert unpair()
    assert not windows_scm.running and windows_scm.image is None and not kept()
    assert AdvisorState.read(env.root) == AdvisorState()
    assert not (env.root / "link.peers").exists()
    assert len(asked) == (0 if incoming else 1)  # not before the stage stopped


def test_windows_setup_that_stops_halfway_is_still_found_by_an_unpairing(
    env, windows_scm, windows_setup, monkeypatch
):
    env.root = Path.home() / STATE_REL
    env.peer_id = lambda peer: "a" * 32
    windows_scm.fail = "set model"
    assert run(env, *windows_setup) == 1
    assert windows_scm.image is not None and not AdvisorState.read(env.root).installed
    windows_scm.fail = None
    record = {"name": "renamed since", "node": "a" * 32, "old_way": False}
    NodePairing._save(record)
    assert NodePairing.forget(record, ask_node=False) == ""
    assert windows_scm.image is None


def purge_beside(monkeypatch, root: Path, is_open: Callable[[Path], bool]) -> None:
    """The real purge, by another program on Windows: it cannot delete the files that are open."""

    def rmtree(*_, **__):
        for path in (root / "model").rglob("*"):
            if path.is_file() and not is_open(path):
                path.unlink()

    with monkeypatch.context() as patch:
        patch.setattr(shutil, "rmtree", rmtree)
        assert not ModelStore(root).purge()


def test_nothing_is_added_to_a_store_purged_during_a_download(tmp_path):
    """#3866: Windows deletes no open file, so a purge leaves the partial one, and its folder."""
    store = ModelStore(tmp_path, pinned())
    source = FakeSource()
    opened = source.open

    def purged_midway(name):
        if source.served:
            for path in store.dir.rglob("*"):
                if path.is_file() and path.suffix != ".part":
                    path.unlink()
        return opened(name)

    source.open = purged_midway
    with pytest.raises(RuntimeError, match=re.escape(CHANGED)):
        store.fetch(source, 0)
    assert [path for path in store.dir.rglob("*") if path.is_file()] == []


@pytest.mark.parametrize(
    "when", ["before the manifest", "in the first file", "after its last byte"]
)
def test_a_purge_by_another_program_ends_a_download_into_an_empty_store(
    tmp_path, monkeypatch, when
):
    """#3866: the first download has verified nothing yet, and Windows leaves its open file."""
    store, source = ModelStore(tmp_path, pinned()), FakeSource()
    manifest, opened = source.manifest, source.open

    def purge():
        purge_beside(monkeypatch, tmp_path, lambda path: path.name.startswith(".w.bin."))

    def manifest_purged():
        if when == "before the manifest":
            assert ModelStore(tmp_path).purge()
        return manifest()

    def open_purged(name):
        if when == "in the first file":
            purge()
        yield from opened(name)
        if when == "after its last byte":
            purge()

    source.manifest, source.open = manifest_purged, open_purged
    with pytest.raises(RuntimeError, match=re.escape(CHANGED)):
        store.fetch(source, 0)
    assert len(source.served) <= 1 and not store.dir.exists()


def test_a_purge_as_a_file_gets_its_name_leaves_nothing(tmp_path, monkeypatch):
    """#3866: the purge has read the folder before the file is renamed in it, so it misses it."""
    store = ModelStore(tmp_path, pinned())
    owner, name = (known_folder, "rename_new")
    if sys.platform == "win32":
        owner, name = (windows_entry, "rename")
    rename, purged = getattr(owner, name), []

    def renamed(*args):
        if purged or not any(Path(str(each)).name == "w.bin" for each in args):
            return rename(*args)  # not the model file's own rename
        purged.append(True)
        with monkeypatch.context() as patch:
            patch.setattr(shutil, "rmtree", lambda *a, **k: None)
            assert not ModelStore(tmp_path).purge()
        return rename(*args)

    monkeypatch.setattr(owner, name, renamed)
    with pytest.raises(RuntimeError, match=re.escape(CHANGED)):
        store.fetch(FakeSource(), 0)
    assert purged and not store.dir.exists()


def test_a_purge_while_a_stored_file_is_read_ends_the_setup(tmp_path, monkeypatch):
    """#3963: Windows leaves the open file; it is not the setup's own, so the next purge has it."""
    ModelStore(tmp_path, pinned()).fetch(FakeSource(), 0)
    store, sha256 = ModelStore(tmp_path, pinned()), ModelStore._sha256
    read: list[Path] = []

    def purged(path):
        read.append(path)
        purge_beside(monkeypatch, tmp_path, lambda other: other == path)
        return sha256(path)

    monkeypatch.setattr(ModelStore, "_sha256", staticmethod(purged))
    source = FakeSource()
    with pytest.raises(RuntimeError, match=re.escape(CHANGED)):
        store.fetch(source, 0)
    assert source.served == []
    assert len(read) == 1 and [p for p in store.dir.rglob("*") if p.is_file()] == read
    assert ModelStore(tmp_path).purge() and not store.dir.exists()


def test_a_cancelled_download_leaves_what_a_newer_setup_stored(tmp_path):
    """#3866: a setup that was purged deletes only its own files, not those of the next setup."""
    store, source = ModelStore(tmp_path, pinned()), FakeSource()
    opened = source.open

    def purged_and_set_up_again(name):
        ModelStore(tmp_path).purge()
        ModelStore(tmp_path, pinned()).fetch(FakeSource(), 0)
        return opened(name)

    source.open = purged_and_set_up_again
    with pytest.raises(RuntimeError, match=re.escape(CHANGED)):
        store.fetch(source, 0)
    left = {p.relative_to(store.dir).as_posix() for p in store.dir.rglob("*") if p.is_file()}
    assert left == {"half0/w.bin", "common/tok.json"}


@pytest.mark.parametrize("there", [True, False])
def test_a_refused_manifest_leaves_the_model_folder_as_it_was(tmp_path, there):
    store = ModelStore(tmp_path, "0" * 64)
    if there:  # empty, and perhaps with access rights of its own
        store.dir.mkdir()
    with pytest.raises(ModelHashError):
        store.fetch(FakeSource(), 0)
    assert store.dir.exists() is there and not list(tmp_path.glob("model/*"))


@pytest.mark.parametrize("corrupt", [None, "half0/w.bin"])
def test_a_download_leaves_only_the_model(tmp_path, corrupt):
    store = ModelStore(tmp_path, pinned())
    with pytest.raises(ModelHashError) if corrupt else contextlib.nullcontext():
        store.fetch(FakeSource(corrupt), 0)
    left = {p.relative_to(store.dir).as_posix() for p in store.dir.rglob("*") if p.is_file()}
    assert left == (set() if corrupt else {"half0/w.bin", "common/tok.json"})


class ByHandle:
    """Stands in for what Windows does through a handle, which this system has not.

    Only the order of the steps is real, and that each acts on the entry that is open.
    """

    @staticmethod
    def is_open(path: Path) -> bool:
        for fd in range(512):
            with contextlib.suppress(OSError):
                if os.path.samestat(os.fstat(fd), path.lstat()):
                    return True
        return False

    @staticmethod
    def create(path: Path) -> int:
        return os.open(path, os.O_RDWR | os.O_CREAT | os.O_EXCL, 0o600)

    @staticmethod
    def take(path: Path, ours: Callable[[os.stat_result], bool]) -> int | None:
        itself = os.O_PATH | os.O_NOFOLLOW if sys.platform == "linux" else os.O_SYMLINK
        fd = os.open(path, itself)  # a link itself, not what it leads to
        if ours(path.lstat()):
            return fd
        os.close(fd)
        return None

    @staticmethod
    @contextlib.contextmanager
    def held(path: Path) -> Iterator[os.stat_result]:
        yield path.lstat()

    @staticmethod
    def settle(path: Path, fd: int) -> None:
        assert os.path.samestat(os.fstat(fd), path.lstat())

    @staticmethod
    def rename(fd: int, path: Path, target: Path) -> None:
        assert os.path.samestat(os.fstat(fd), path.lstat())
        if os.path.lexists(target):
            raise FileExistsError(errno.EEXIST, "it is there", str(target))
        path.rename(target)

    @staticmethod
    def dispose(path: Path, fd: int) -> None:
        assert os.path.samestat(os.fstat(fd), path.lstat())
        path.rmdir() if path.is_dir() else path.unlink()

    @classmethod
    def delete(cls, path: Path, ours: Callable[[os.stat_result], bool]) -> None:
        if (fd := cls.take(path, ours)) is not None:
            try:
                cls.dispose(path, fd)
            finally:
                os.close(fd)


@pytest.fixture(params=["held open", "by name"])
def way(monkeypatch, request) -> str:
    """How a clean-up acts: through held folders, or through handles of the entries (Windows)."""
    if request.param == "by name":
        monkeypatch.setattr(known_folder, "PINS", False)
        if sys.platform != "win32":
            for name in ("create", "take", "held", "settle", "rename", "dispose", "delete"):
                monkeypatch.setattr(windows_entry, name, getattr(ByHandle, name), raising=False)
    elif not known_folder.PINS:
        pytest.skip("Windows holds no folder open")
    return request.param


def _only_empty_private_folders(root: Path, said: str) -> None:
    """What a clean-up may leave of its own: folders with nothing in them, named to the user."""
    left = list(root.rglob(".setup-*"))
    assert all(path.is_dir() and not list(path.iterdir()) for path in left)
    assert all(f"{path} stays" in said for path in left)
    assert os.name == "posix" or not left


def _their_files(env) -> dict[str, bytes]:
    """What `linked_model` puts behind the link: a whole model and a file of its owner."""
    return {
        ".setup-running.theirs.tmp": b"",
        "notes.txt": b"keep",
        "half0/w.bin": env.source.blobs["half0/w.bin"],
        "common/tok.json": env.source.blobs["common/tok.json"],
    }


@pytest.fixture
def linked_model(env, tmp_path, way) -> dict[str, bytes]:
    """The model folder leads elsewhere, to a whole model and files that are not the Advisor's."""
    theirs, files = tmp_path / "theirs", _their_files(env)
    (theirs / "empty").mkdir(parents=True)
    for name, data in files.items():
        (theirs / name).parent.mkdir(exist_ok=True)
        (theirs / name).write_bytes(data)
    env.root.mkdir()
    link_or_copy(env.root / "model", theirs)  # a junction where Windows refuses symbolic links
    return files


def _behind(folder: Path) -> dict[str, bytes]:
    files = [path for path in folder.rglob("*") if path.is_file()]
    return {path.relative_to(folder).as_posix(): path.read_bytes() for path in files}


UNTRUSTED_MOUNT_POINT = 448  # Windows' ERROR_UNTRUSTED_MOUNT_POINT


@functools.cache
def _junctions_followed() -> bool:
    """Whether this process may go through a folder link that this account made; asked once.

    Windows refuses a junction that an ordinary account made to a program that the ssh service
    started (WinError 448); a desktop session, and every other system, goes through it.
    """
    with tempfile.TemporaryDirectory() as folder:
        link, target = Path(folder) / "link", Path(folder) / "target"
        target.mkdir()
        link_or_copy(link, target)  # as `linked_model` makes the model folder
        try:
            list(link.iterdir())
        except OSError as error:
            if getattr(error, "winerror", None) != UNTRUSTED_MOUNT_POINT:
                raise
            return False
        finally:
            _unlink(link)
    return True


def _refused_behind_the_link(env, capsys, code: int, *never: list, scm=None, behind=None) -> None:
    """Where the system will not go through the link, the setup refused it and touched nothing.

    Nothing was downloaded, loaded, registered or granted, and no step in `never` came; the link
    is there and everything behind it is as it was (`behind`, else what `linked_model` put there);
    the refusal names the link, why and what stays.
    """
    link, theirs, said = env.root / "model", env.root.parent / "theirs", capsys.readouterr().out
    files = _their_files(env) if behind is None else behind
    assert code == 1 and not any(never)
    assert f"The model could not be fetched: [WinError {UNTRUSTED_MOUNT_POINT}]" in said
    assert f"{str(link)!r}. Nothing was switched." in said
    assert f"What stays in {env.root}: " in said and "model (a link; its contents could not" in said
    assert env.engine.loaded_half is None and env.source.served == []
    assert not AdvisorState.read(env.root).installed
    assert is_link(link) and _behind(theirs) == files and (theirs / "empty").is_dir()
    assert not list(env.root.glob(".setup-running.*"))
    if scm is not None:
        assert not scm.grants and scm.image is None and not scm.running and not _starts(scm)


def test_a_purge_deletes_nothing_behind_a_linked_model_folder(env, linked_model, tmp_path, capsys):
    """#3963: the purge refuses a link, and then nothing that it leads to may be gone."""
    assert run(env, "remove", "--purge") == 1
    assert "not all of the model could be deleted" in capsys.readouterr().out
    assert _behind(tmp_path / "theirs") == linked_model
    assert (tmp_path / "theirs/empty").is_dir()


def test_a_setup_purged_beside_a_linked_model_folder_deletes_nothing_behind_it(
    env, linked_model, tmp_path, monkeypatch, capsys
):
    """#3963: the setup that is ended cleans up after the purge, and the purge refused the link."""
    sha256, removed = ModelStore._sha256, []

    def purged(path):
        removed.append(run(env, "remove", "--purge"))
        return sha256(path)

    monkeypatch.setattr(ModelStore, "_sha256", staticmethod(purged))
    code = run(env, "setup", "--half", "0", "--peer", "p")
    if not _junctions_followed():
        _refused_behind_the_link(env, capsys, code, removed)
        return
    assert code == 1 and removed == [1] and CHANGED in capsys.readouterr().out
    assert env.engine.loaded_half is None and env.source.served == []
    assert _behind(tmp_path / "theirs") == linked_model
    assert (tmp_path / "theirs/empty").is_dir()


def _unlink(link: Path) -> None:
    """Takes a link to a folder away, also a junction, and nothing behind it."""
    try:
        link.unlink()
    except PermissionError:
        link.rmdir()


def _cancelled(env, monkeypatch, change: Callable) -> list[int]:
    """Sets up; as the first stored file is read, `change` runs, which purges. The purges' exits."""
    sha256, removed = ModelStore._sha256, []

    def changed(path):
        if not removed:
            change(lambda: removed.append(run(env, "remove", "--purge")))
        return sha256(path)

    with monkeypatch.context() as patch:
        patch.setattr(ModelStore, "_sha256", staticmethod(changed))
        assert run(env, "setup", "--half", "0", "--peer", "p") == 1
    assert env.engine.loaded_half is None and env.source.served == []
    assert not AdvisorState.read(env.root).installed
    return removed


def _other_folder(folder: Path) -> dict[str, bytes]:
    """Somebody's own folder: a file with the name of a model file, and an empty folder."""
    (folder / "half0").mkdir(parents=True)
    (folder / "empty").mkdir()
    (folder / "half0/w.bin").write_bytes(b"mine")
    return _behind(folder)


@pytest.mark.parametrize("first", ["the link goes", "the purge"])
def test_a_link_taken_away_while_a_setup_reads_keeps_the_model_behind_it(
    env, linked_model, tmp_path, monkeypatch, capsys, first
):
    """#3963: without the link nothing says any more that the files were not the Advisor's."""
    link = env.root / "model"

    def change(purge):
        if first == "the purge":
            purge()
        _unlink(link)
        if first == "the link goes":
            purge()

    removed = _cancelled(env, monkeypatch, change)
    if not _junctions_followed():
        _refused_behind_the_link(env, capsys, 1, removed)
        return
    assert removed == [1 if first == "the purge" else 0]
    assert _behind(tmp_path / "theirs") == linked_model
    assert (tmp_path / "theirs/empty").is_dir() and not os.path.lexists(link)
    out = capsys.readouterr().out
    assert CHANGED in out and f"{link} is not the folder" in out


def test_a_link_replaced_by_a_folder_while_a_setup_reads_keeps_both(
    env, linked_model, tmp_path, monkeypatch, capsys
):
    """#3963: neither the model behind the former link nor the new folder is the setup's."""
    link, mine = env.root / "model", {}

    def change(purge):
        purge()
        _unlink(link)
        mine.update(_other_folder(link))

    removed = _cancelled(env, monkeypatch, change)
    if not _junctions_followed():
        _refused_behind_the_link(env, capsys, 1, removed, mine)
        return
    assert removed == [1]
    assert _behind(tmp_path / "theirs") == linked_model and _behind(link) == mine
    assert (tmp_path / "theirs/empty").is_dir() and (link / "empty").is_dir()
    out = capsys.readouterr().out
    assert CHANGED in out and f"{link} is not the folder" in out


@pytest.mark.parametrize("linked", [True, False], ids=["link to another", "plain folder"])
def test_a_model_folder_replaced_by_another_while_a_setup_reads_keeps_both(
    env, linked_model, tmp_path, monkeypatch, capsys, linked
):
    """#3963: the very file that was read may lie in the new folder; it is still not the setup's."""
    model, theirs, aside = env.root / "model", tmp_path / "theirs", tmp_path / "aside"
    if not linked:
        _unlink(model)
        shutil.copytree(theirs, model)
    whole = _behind(theirs)

    def change(purge):
        if linked:
            purge()
            _unlink(model)
            _other_folder(aside)
            link_or_copy(model, aside)
            return
        model.rename(aside)
        purge()
        (model / "half0").mkdir(parents=True)
        (model / "empty").mkdir()
        (aside / "half0/w.bin").rename(model / "half0/w.bin")

    removed = _cancelled(env, monkeypatch, change)
    if linked and not _junctions_followed():
        _refused_behind_the_link(env, capsys, 1, removed)
        return
    assert removed == [1 if linked else 0]
    assert _behind(theirs) == whole == linked_model
    assert (model / "half0/w.bin").read_bytes() == (b"mine" if linked else whole["half0/w.bin"])
    assert all((folder / "empty").is_dir() for folder in (theirs, aside, model))
    assert linked or len(_behind(aside)) == len(whole) - 1
    out = capsys.readouterr().out
    assert CHANGED in out and f"{model} is not the folder" in out


@pytest.mark.parametrize("damaged", [False, True], ids=["missing file", "damaged file"])
@pytest.mark.parametrize("when", ["at its first byte", "after its last byte"])
def test_a_link_taken_away_during_a_download_leaves_the_model_behind_it_as_it_was(
    env, linked_model, tmp_path, capsys, when, damaged
):
    """#3963: the partial file is the setup's own and goes; no other file changes."""
    theirs, link = tmp_path / "theirs", env.root / "model"
    (theirs / "common/tok.json").unlink()
    if damaged:
        (theirs / "common/tok.json").write_bytes(b"damaged")
    before, opened, removed = _behind(theirs), env.source.open, []

    def change():
        _unlink(link)
        removed.append(run(env, "remove", "--purge"))

    def changed(name):
        if when == "at its first byte":
            change()
        yield from opened(name)
        if when == "after its last byte":
            change()

    env.source.open = changed
    code = run(env, "setup", "--half", "0", "--peer", "p")
    if not _junctions_followed():
        _refused_behind_the_link(env, capsys, code, removed, behind=before)
        return
    assert code == 1 and _behind(theirs) == before and (theirs / "empty").is_dir()
    assert removed == [0] and CHANGED in capsys.readouterr().out
    assert env.engine.loaded_half is None and not os.path.lexists(link)


def test_a_folder_made_anew_after_a_purge_is_left_by_the_setup_that_it_ended(env, capsys):
    """#3963: its empty folders are not the setup's, also where the system reuses their numbers."""
    model, manifest, removed = env.root / "model", env.source.manifest, []
    model.mkdir(parents=True)

    def changed():
        if not removed:
            removed.append(run(env, "remove", "--purge"))
            (model / "empty").mkdir(parents=True)
            (model / "half0").mkdir()
        return manifest()

    env.source.manifest = changed
    assert run(env, "setup", "--half", "0", "--peer", "p") == 1
    assert sorted(path.name for path in model.rglob("*")) == ["empty", "half0"]
    assert removed == [0] and CHANGED in capsys.readouterr().out
    assert env.source.served == []


@pytest.mark.parametrize("when", ["while a file is read", "after the fetch"])
def test_a_model_folder_exchanged_without_a_purge_ends_the_setup(
    env, linked_model, tmp_path, monkeypatch, capsys, when
):
    """#3963: the engine would start with files that nobody verified."""
    link, sha256, fetch = env.root / "model", ModelStore._sha256, ModelStore.fetch
    mine: dict[str, bytes] = {}

    def exchange():
        if not mine:
            _unlink(link)
            mine.update(_other_folder(link))

    def read(path):
        if when == "while a file is read":
            exchange()
        return sha256(path)

    def fetched(store, *args):
        names = fetch(store, *args)
        exchange()
        return names

    monkeypatch.setattr(ModelStore, "_sha256", staticmethod(read))
    monkeypatch.setattr(ModelStore, "fetch", fetched)
    code = run(env, "setup", "--half", "0", "--peer", "p")
    if not _junctions_followed():
        _refused_behind_the_link(env, capsys, code, mine)
        return
    assert code == 1 and f"{CHANGED} (model folder: {link})" in capsys.readouterr().out
    assert env.engine.loaded_half is None and env.source.served == []
    assert _behind(tmp_path / "theirs") == linked_model and _behind(link) == mine
    assert (link / "empty").is_dir() and not list(env.root.glob(".setup-running.*"))


def test_a_purge_ends_a_setup_that_reads_a_read_only_model(
    env, read_only_model, monkeypatch, capsys
):
    """#3971: the purge can delete nothing there, and it still ends the setup."""
    sha256, removed = ModelStore._sha256, []

    def purged(path):
        removed.append(run(env, "remove", "--purge"))
        return sha256(path)

    monkeypatch.setattr(ModelStore, "_sha256", staticmethod(purged))
    assert run(env, "setup", "--half", "0", "--peer", "p") == 1
    assert removed == [1] and CHANGED in capsys.readouterr().out
    assert env.engine.loaded_half is None and len(model_files(env)) == 2


# ---- the last step of a clean-up, and of a start (#3963, #4052) ------------------------------


def _exchange_at_the_last_step(monkeypatch, path: Path, moved: Path, *, again=False) -> list[str]:
    """As a clean-up first acts on the entry `path`, somebody has just put another one there.

    With `again`, somebody takes the name once more before the clean-up can put that entry back. On
    Windows the entry is open by then, and the exchange has to be refused.
    """
    done: list[str] = []
    rename = os.rename

    def another(text: bytes) -> None:
        path.write_bytes(text) if moved.is_file() else path.mkdir()

    def hooked(real):
        def call(entry, *args, **options):
            mine = isinstance(entry, str | Path) and Path(entry).name == path.name
            if mine and not done:
                done.append("exchanged")
                rename(path, moved)
                another(b"mine")
            real(entry, *args, **options)
            if mine and again and done == ["exchanged"]:
                done.append("again")
                another(b"mine too")

        return call

    if sys.platform != "win32":
        for name in ("rename", "unlink", "rmdir"):
            monkeypatch.setattr(os, name, hooked(getattr(os, name)))
        return done
    dispose = windows_entry.dispose

    def disposed(entry, fd):
        if entry == path:
            with pytest.raises(PermissionError):
                rename(path, moved)
            done.append("refused")
        dispose(entry, fd)

    monkeypatch.setattr(windows_entry, "dispose", disposed)
    return done


def _purged_as_named(env, monkeypatch, then: Callable[[], object]) -> list[int]:
    """Purges once the first download has its name, too late to see that file; then calls `then`."""
    go_on, removed = ModelStore._go_on, []

    def purged(store):
        if store.dir.is_dir() and env.source.served and not removed:
            stored = store.dir / "half0/w.bin"
            if stored.is_file() and stored.stat().st_size == len(env.source.blobs["half0/w.bin"]):
                with monkeypatch.context() as patch:
                    patch.setattr(shutil, "rmtree", lambda *a, **k: None)
                    removed.append(run(env, "remove", "--purge"))
                then()
        go_on(store)

    monkeypatch.setattr(ModelStore, "_go_on", purged)
    return removed


@pytest.mark.parametrize("entry", ["model/half0/w.bin", "model/half0", "model"])
def test_an_entry_exchanged_at_its_deletion_is_kept(env, tmp_path, monkeypatch, capsys, entry):
    """#3963: the check came first and the deletion went by the name, so it took what was there."""
    path, moved, done = env.root / entry, tmp_path / "moved", []

    def then():
        done.append(_exchange_at_the_last_step(monkeypatch, path, moved))

    removed = _purged_as_named(env, monkeypatch, then)
    assert run(env, "setup", "--half", "0", "--peer", "p") == 1
    said = capsys.readouterr().out
    assert removed == [1] and CHANGED in said
    assert env.engine.loaded_half is None
    if sys.platform == "win32":
        assert done == [["refused"]] and not (env.root / "model").exists()
        return
    assert done == [["exchanged"]] and moved.exists()
    if path.suffix:
        assert path.read_bytes() == b"mine" and list(path.parent.iterdir()) == [path]
    else:
        assert path.is_dir() and not list(path.iterdir())
    _only_empty_private_folders(env.root, said)


@pytest.mark.skipif(sys.platform == "win32", reason="nobody can exchange an entry that is open")
@pytest.mark.parametrize("entry", ["model/half0/w.bin", "model/half0"])
def test_an_exchanged_entry_whose_name_is_taken_again_is_kept_and_named(
    env, tmp_path, monkeypatch, capsys, entry
):
    """#3963: putting it back may not replace anything either; the setup says where it is."""
    path, moved = env.root / entry, tmp_path / "moved"
    _purged_as_named(
        env,
        monkeypatch,
        lambda: _exchange_at_the_last_step(monkeypatch, path, moved, again=True),
    )
    assert run(env, "setup", "--half", "0", "--peer", "p") == 1
    [kept] = (env.root / "model").rglob(".setup-*/.*.old")
    out = capsys.readouterr().out
    assert f"{path} was exchanged" in out and f"now at {kept}" in out
    if path.suffix:
        assert (kept.read_bytes(), path.read_bytes()) == (b"mine", b"mine too")
    else:
        assert kept.is_dir() and path.is_dir()


def test_nobody_else_can_exchange_the_file_that_is_being_downloaded(env, capsys):
    """#3963: until it is whole it lies in a folder that only the setup's account can open."""
    opened, parts = env.source.open, []

    def looked(name):
        for part in env.root.rglob("*.part"):
            parts.append(part)
            if os.name == "posix":
                assert part.parent.stat().st_mode & 0o777 == 0o700
                assert not list((env.root / "model/half0").glob("*.part"))
        yield from opened(name)

    env.source.open = looked
    assert run(env, "setup", "--half", "0", "--peer", "p") == 0
    assert len(parts) == 2 and len(model_files(env)) == 2
    _only_empty_private_folders(env.root, capsys.readouterr().out)


@pytest.mark.skipif(sys.platform == "win32", reason="there is no private folder")
@pytest.mark.parametrize("when", ["after a download", "after a purge"])
def test_a_folder_put_in_place_of_the_private_one_is_kept(env, tmp_path, monkeypatch, capsys, when):
    """#3963: the private folder went by its name, and an empty folder of others with it."""
    moved, mine, removed = tmp_path / "moved", [], []

    def hooked(real):
        def call(entry, *args, **options):
            named = Path(entry).name.startswith(".setup-")
            if named and not mine and (after or when == "after a download"):
                [path] = (env.root / "model").rglob(Path(entry).name)
                mine.append((path, 0))
                path.rename(moved)
                path.mkdir()
                mine[0] = (path, path.stat().st_ino)
            return real(entry, *args, **options)

        return call

    after: list[int] = []
    if when == "after a purge":
        removed = _purged_as_named(env, monkeypatch, lambda: after.append(1))
    with monkeypatch.context() as patch:
        for name in ("rename", "rmdir"):
            patch.setattr(os, name, hooked(getattr(os, name)))
        assert run(env, "setup", "--half", "0", "--peer", "p") == (1 if removed or after else 0)
    said = capsys.readouterr().out
    for path, number in mine:
        assert path.is_dir() and path.stat().st_ino == number
    assert mine or when == "after a download"  # there it is not even tried
    left = list(env.root.rglob(".setup-*"))
    assert mine or (len(left) == 1 and f"{left[0]} stays" in said and not list(left[0].iterdir()))


@pytest.mark.skipif(sys.platform == "win32", reason="there is no private folder")
def test_a_purge_that_also_took_the_private_folder_leaves_no_late_file(env, monkeypatch, capsys):
    """#3866: the file got its name after the purge had read its folder, and could not be deleted."""

    def gone():
        for path in env.root.rglob(".setup-*"):
            path.rmdir()

    removed = _purged_as_named(env, monkeypatch, gone)
    assert run(env, "setup", "--half", "0", "--peer", "p") == 1
    assert removed == [1] and not (env.root / "model").exists()
    _only_empty_private_folders(env.root, capsys.readouterr().out)


def test_a_file_exchanged_between_its_last_byte_and_its_name_is_not_stored(
    env, way, tmp_path, monkeypatch, capsys
):
    """#3963: the writer was closed, and the rename took whatever had the private name by then."""
    require, moved, done = ModelStore.require_intact, tmp_path / "moved", []

    def exchanged(store):
        require(store)
        for part in [] if done else list(env.root.rglob(".w.bin.*.part")):
            if way == "by name" and sys.platform != "win32" and ByHandle.is_open(part):
                done.append("refused")  # as Windows does it
                continue
            try:
                part.rename(moved)
            except PermissionError:
                done.append("refused")
                continue
            part.write_bytes(b"mine")
            done.append("exchanged")

    monkeypatch.setattr(ModelStore, "require_intact", exchanged)
    code = run(env, "setup", "--half", "0", "--peer", "p")
    stored = env.root / "model/half0/w.bin"
    if way == "by name":
        assert (code, done) == (0, ["refused"]) and not moved.exists()
        assert stored.read_bytes() == env.source.blobs["half0/w.bin"]
        return
    assert (code, done) == (1, ["exchanged"]) and CHANGED in capsys.readouterr().out
    assert not stored.exists() and moved.read_bytes() == env.source.blobs["half0/w.bin"]
    [mine] = env.root.rglob("*.part")
    assert mine.read_bytes() == b"mine" and env.engine.loaded_half is None


def test_a_model_folder_exchanged_during_its_purge_is_kept(env, tmp_path, monkeypatch, capsys):
    """#3963: the last deletion of a purge went by the name."""
    assert run(env, "setup", "--half", "0", "--peer", "p") == 0
    model, moved = env.root / "model", tmp_path / "moved"
    with monkeypatch.context() as patch:
        done = _exchange_at_the_last_step(patch, model, moved)
        code = run(env, "remove", "--purge")
    if sys.platform == "win32":
        assert (code, done) == (0, ["refused"]) and not model.exists()
        return
    assert done == ["exchanged"] and model.is_dir() and not list(moved.iterdir())
    assert code == 1 and str(model) in capsys.readouterr().out


# ---- a purge that cannot tell the setups of it (#3963, #3866) ----------------------------------

RECORD = "model-purges"


def _named(path: Path, said: str) -> bool:
    """Whether the user is told `path`; an error of the system doubles the backslashes of Windows."""
    return str(path) in said or str(path).replace("\\", "\\\\") in said


def _whole_setup(env) -> dict[str, bytes]:
    """A setup after a purge, so that the record is there too."""
    assert run(env, "remove", "--purge") == 0 and (env.root / RECORD).is_file()
    assert run(env, "setup", "--half", "0", "--peer", "p") == 0
    env.source.served.clear()
    return _behind(env.root / "model")


@pytest.mark.parametrize("kind", ["a file", "an empty file", "a second name", "a link", "a folder"])
def test_a_purge_leaves_what_is_not_its_record_and_deletes_nothing(env, tmp_path, capsys, kind):
    """#3963: it added its number to any file of that name, and it deleted the model all the same."""
    whole, record = _whole_setup(env), env.root / RECORD
    mine = tmp_path / "mine"
    text = {"a file": b"mine", "an empty file": b""}.get(kind, record.read_bytes())
    mine.write_bytes(text)
    record.unlink(missing_ok=True)
    if kind == "a folder":
        record.mkdir()
    elif kind == "a second name":
        record.hardlink_to(mine)
    elif kind == "a link":
        try:
            record.symlink_to(mine)
        except OSError:
            pytest.skip("this account may not make symbolic links")
    else:
        record.write_bytes(text)
    capsys.readouterr()
    assert run(env, "remove", "--purge") == 1
    said = capsys.readouterr().out
    assert "Nothing was removed" in said and _named(record, said)
    assert _behind(env.root / "model") == whole and mine.read_bytes() == text
    assert record.is_dir() if kind == "a folder" else record.read_bytes() == text
    assert env.engine.loaded_half == 0 and AdvisorState.read(env.root).installed
    assert run(env, "remove") == 0  # without the purge it needs no record


def _purge_without_room(env, monkeypatch) -> int:
    """`remove --purge` on a full disk: the record can neither be made nor added to."""
    record, no_room = env.root / RECORD, OSError(errno.ENOSPC, "No space left on device")
    write, os_open, create = os.write, os.open, known_folder.KnownFolder.create

    def written(fd, data):
        if record.exists() and os.path.samestat(os.fstat(fd), record.stat()):
            raise no_room
        return write(fd, data)

    def opened(path, flags, *args, **options):
        if flags & os.O_CREAT and Path(path).name == RECORD and not record.exists():
            raise no_room
        return os_open(path, flags, *args, **options)

    def made(folder, name):
        if name == RECORD:
            raise no_room
        return create(folder, name)

    with monkeypatch.context() as patch:
        patch.setattr(os, "write", written)
        patch.setattr(os, "open", opened)
        patch.setattr(known_folder.KnownFolder, "create", made)
        return run(env, "remove", "--purge")


@pytest.fixture(params=["there", "missing"])
def stored(env, request) -> dict[str, bytes]:
    """A whole setup, with and without the record of an earlier purge."""
    whole = _whole_setup(env)
    if request.param == "missing":
        (env.root / RECORD).unlink()
    return whole


def test_a_purge_that_cannot_write_its_record_deletes_nothing(env, stored, monkeypatch, capsys):
    """#3963: the model went, and nobody had been told."""
    assert _purge_without_room(env, monkeypatch) == 1
    said = capsys.readouterr().out
    assert "Nothing was removed" in said and "No space left" in said
    assert _named(env.root / RECORD, said)  # the system's error has no path (#3963)
    assert _behind(env.root / "model") == stored
    assert env.engine.loaded_half == 0 and AdvisorState.read(env.root).installed


def test_a_setup_beside_a_purge_that_cannot_write_its_record_ends_well(
    env, stored, monkeypatch, capsys
):
    """#3866: the setup was not told and went on, and the model went all the same."""
    (env.root / "model/half0/w.bin").unlink()
    opened, removed = env.source.open, []

    def during(name):
        data = b"".join(opened(name))
        yield data[:1]
        removed.append(_purge_without_room(env, monkeypatch))
        yield data[1:]

    env.source.open = during
    assert run(env, "setup", "--half", "0", "--peer", "p") == 0
    said = capsys.readouterr().out
    assert removed == [1] and "Nothing was removed" in said and _named(env.root / RECORD, said)
    assert _behind(env.root / "model") == stored
    assert env.engine.loaded_half == 0 and AdvisorState.read(env.root).installed


def test_a_record_exchanged_as_it_is_written_ends_the_purge(env, tmp_path, monkeypatch, capsys):
    """#3963: the number went to a file that no setup reads, so nobody was told."""
    whole, record = _whole_setup(env), env.root / RECORD
    write, done = os.write, []

    def written(fd, data):
        if not done and os.path.samestat(os.fstat(fd), record.stat()):
            done.append(True)
            try:
                record.rename(tmp_path / "moved")
            except PermissionError:
                pytest.skip("Windows lets nobody move a file that is open")
            record.write_bytes(b"mine")
        return write(fd, data)

    with monkeypatch.context() as patch:
        patch.setattr(os, "write", written)
        assert run(env, "remove", "--purge") == 1
    assert done and "Nothing was removed" in capsys.readouterr().out
    assert _behind(env.root / "model") == whole and record.read_bytes() == b"mine"


def test_a_record_that_fails_after_the_removal_began_keeps_the_model(env, monkeypatch, capsys):
    """#3963: the second notice comes right before the deletion, and without it nothing goes."""
    whole, turn = _whole_setup(env), AdvisorState.forget_setup

    def forgotten(state):
        (env.root / RECORD).unlink(missing_ok=True)
        (env.root / RECORD).write_bytes(b"mine")
        turn(state)

    monkeypatch.setattr(AdvisorState, "forget_setup", forgotten)
    assert run(env, "remove", "--purge") == 1
    assert "the model was kept" in capsys.readouterr().out
    assert _behind(env.root / "model") == whole and (env.root / RECORD).read_bytes() == b"mine"


def test_a_setup_does_not_begin_while_no_purge_could_tell_it(env, capsys):
    """#3963: a file that is not the record is not read as one, nor changed."""
    env.root.mkdir()
    (env.root / RECORD).write_bytes(b"mine")
    assert run(env, "setup", "--half", "0", "--peer", "p") == 1
    assert "not the Advisor's record" in capsys.readouterr().out and env.source.served == []
    assert (env.root / RECORD).read_bytes() == b"mine" and env.engine.loaded_half is None


# ---- only a real folder goes, every refusal names its path, and what stays is told (#3963) -------


def _put(kind: str, path: Path, tmp_path: Path) -> Callable[[], bool]:
    """Puts something that is no folder at `path`; the answer tells whether it is as it was."""
    mine = tmp_path / "mine"
    if kind == "a file":
        path.write_bytes(b"mine")
        return lambda: path.is_file() and path.read_bytes() == b"mine"
    if kind == "a link to a file":
        mine.write_bytes(b"mine")
    try:
        path.symlink_to(mine)
    except OSError:
        pytest.skip("this account may not make symbolic links")
    return lambda: path.is_symlink() and mine.exists() == (kind == "a link to a file")


NO_FOLDER = ["a file", "a link to a file", "a link to nothing"]


@pytest.mark.usefixtures("way")
@pytest.mark.parametrize("kind", NO_FOLDER)
def test_a_purge_keeps_what_is_no_folder_and_names_it(env, tmp_path, capsys, kind):
    """#3963: on Windows a file that had the model folder's name was deleted with it."""
    env.root.mkdir()
    model = env.root / "model"
    kept = _put(kind, model, tmp_path)
    assert run(env, "remove", "--purge") == 1
    said = capsys.readouterr().out
    assert kept() and f"{model} is not a folder of its own" in said
    assert "the model was deleted" not in said


@pytest.mark.parametrize("kind", NO_FOLDER)
def test_a_purge_asks_the_entry_that_it_opened(env, way, tmp_path, monkeypatch, capsys, kind):
    """#3963: the folder is exchanged after every look at its name, right before it is opened."""
    assert run(env, "setup", "--half", "0", "--peer", "p") == 0
    model, moved, kept = env.root / "model", tmp_path / "moved", []

    def exchanged(real):
        def call(path, *args, **options):
            if Path(path).name == "model" and not kept:
                model.rename(moved)
                kept.append(_put(kind, model, tmp_path))
            return real(path, *args, **options)

        return call

    owner, name = (os, "open") if way == "held open" else (windows_entry, "take")
    with monkeypatch.context() as patch:
        patch.setattr(owner, name, exchanged(getattr(owner, name)))
        assert run(env, "remove", "--purge") == 1
    [as_it_was] = kept
    assert as_it_was() and f"{model} is not a folder of its own" in capsys.readouterr().out
    assert len([path for path in moved.rglob("*") if path.is_file()]) == 2


@pytest.mark.usefixtures("way")
def test_a_file_in_place_of_a_folder_of_the_model_is_never_taken_for_one(env, capsys):
    """#3963: on Windows it was known as a folder, and an ended setup deletes its folders."""
    model = env.root / "model"
    model.mkdir(parents=True)
    (model / "half0").write_bytes(b"mine")
    with pytest.raises(NotADirectoryError):
        known_folder.KnownFolder(model / "half0")
    assert run(env, "setup", "--half", "0", "--peer", "p") == 1
    assert _named(model / "half0", capsys.readouterr().out)
    assert (model / "half0").read_bytes() == b"mine" and env.engine.loaded_half is None


@pytest.mark.usefixtures("way")
def test_a_folder_that_a_file_replaced_is_not_deleted_as_that_folder(env):
    """#3963: the number alone does not show a folder; a system gives it to the next entry."""
    env.root.mkdir()
    outer = known_folder.KnownFolder(env.root)
    inner = outer.subfolder("half0")
    (env.root / "half0").rmdir()
    (env.root / "half0").write_bytes(b"mine")
    status = (env.root / "half0").stat()
    inner.numbers = status.st_dev, status.st_ino
    outer.delete_folder(inner)
    inner.close()
    outer.close()
    assert (env.root / "half0").read_bytes() == b"mine"


def test_a_setup_that_cannot_read_the_record_names_it(env, monkeypatch, capsys):
    """#3963: a read error of the system has no path either."""
    _whole_setup(env)
    record, read = env.root / RECORD, os.read

    def broken(fd, size):
        if os.path.samestat(os.fstat(fd), record.stat()):
            raise OSError(errno.EIO, "Input/output error")
        return read(fd, size)

    capsys.readouterr()
    with monkeypatch.context() as patch:
        patch.setattr(os, "read", broken)
        assert run(env, "setup", "--half", "0", "--peer", "p") == 1
    said = capsys.readouterr().out
    assert "Input/output error" in said and _named(record, said)


@pytest.mark.usefixtures("way")
def test_a_full_disk_during_a_download_names_the_file(env, monkeypatch, capsys):
    """#3963: a write error of the system has no path, and an entry of a held folder only a name."""

    class Full(io.BytesIO):
        def write(self, data):
            raise OSError(errno.ENOSPC, "No space left on device")

    writer = own_file.OwnFile.writer

    def full(own):
        writer(own).close()
        return Full()

    monkeypatch.setattr(own_file.OwnFile, "writer", full)
    assert run(env, "setup", "--half", "0", "--peer", "p") == 1
    said = capsys.readouterr().out
    assert "No space left" in said and _named(env.root / "model/half0/w.bin", said)
    assert model_files(env) == []


def _what_is_there(env) -> set[str]:
    """Every entry of the Advisor's folder, and in the model folder all that is not the model's."""
    model = env.root / "model"
    there = {path.name for path in env.root.iterdir()}
    return there | {f"model/{path.name}" for path in model.glob(".*")}


def test_setup_and_removal_name_everything_that_stays(env, way, capsys):
    """#3963: a purge left its record without a word. This is the complete set, step by step."""
    always = {"link.lock", "state.json"}
    linked = {"link.key", "link.peers", "link.bind"}
    own = {".setup-private"} if way == "held open" else set()  # Windows needs none
    purged = always | own | {RECORD}
    whole = {"model"} | {f"model/{name}" for name in own}
    setup, remove = ("setup", "--half", "0", "--peer", "p"), ("remove",)
    for step, stays in (
        (setup, always | linked | whole),
        (remove, always | whole),
        ((*remove, "--purge"), purged),
        ((*remove, "--purge"), purged),
        (setup, purged | linked | whole),
        ((*remove, "--purge"), purged),
    ):
        capsys.readouterr()
        assert run(env, *step) == 0
        assert _what_is_there(env) == stays, step
        [line] = [
            line for line in capsys.readouterr().out.splitlines() if f" in {env.root}: " in line
        ]
        named = {
            each.split(" (")[0] for each in line.split(f" in {env.root}: ")[1][:-1].split(", ")
        }
        assert named == stays, step
        assert (RECORD in stays) == ("tells a setup that still runs" in line)
    assert not (env.root / RECORD).is_dir() and not list(env.root.glob(".setup-*/*"))


def _closed(folder: Path, closes: list[tuple[str, str]]) -> None:
    """The system refuses to list `folder` from now on, until the test ends."""
    if sys.platform == "win32":
        closes.append((str(folder), "/deny"))
        REAL_RUN(["icacls.exe", str(folder), "/deny", "*S-1-1-0:(RD)"], check=True)
        try:
            list(folder.iterdir())
        except OSError:
            return  # refused, as the test needs
        # measured on an elevated session: the deny does not stop the listing there
        pytest.skip("this account may list a folder after a deny, as an elevated one does")
    elif os.geteuid() == 0:
        pytest.skip("the administrator may list every folder")
    else:
        closes.append((str(folder), ""))
        folder.chmod(0o300)  # what is in it can still be reached by its name


@pytest.fixture
def closes() -> Iterator[list[tuple[str, str]]]:
    folders: list[tuple[str, str]] = []
    yield folders
    for folder, denied in folders:
        if denied:
            REAL_RUN(["icacls.exe", folder, "/remove:d", "*S-1-1-0"], check=True)
        else:
            Path(folder).chmod(0o700)


UNLISTED = "its contents could not be read"
REFUSED = UNLISTED + ": {why}"
WHAT_STAYS = {  # what lies at the name, and what the user reads in brackets behind it
    "an empty folder of the setup": "empty; the next setup uses it again",
    "an empty folder that others can change": "empty",
    "a folder with something in it": "not empty",
    "a file": "a file",
    "a link": "a link",
    "a folder that nobody may list": REFUSED,
}


@pytest.mark.parametrize(
    "place", [".setup-private", ".setup-notes", "model/.setup-private", "model/.setup-notes"]
)
@pytest.mark.parametrize("what", list(WHAT_STAYS))
def test_what_stays_is_told_as_it_was_read(env, tmp_path, capsys, closes, what, place):
    """#3963: a file, a link and a folder that nobody may list were all said to be empty."""
    entry = env.root / place
    entry.parent.mkdir(parents=True)
    if what in ("a file", "a link"):
        if what == "a file":
            entry.write_bytes(b"mine")
        else:
            (tmp_path / "mine").mkdir()
            link_or_copy(entry, tmp_path / "mine")
    else:
        entry.mkdir(mode=0o700)
    if what == "an empty folder that others can change":
        entry.chmod(0o777)
    if what in ("a folder with something in it", "a folder that nobody may list"):
        (entry / "mine").write_bytes(b"mine")
    if what == "a folder that nobody may list":
        _closed(entry, closes)
    told = WHAT_STAYS[what].format(why=os.strerror(errno.EACCES))
    if what == "an empty folder of the setup" and (entry.name != PRIVATE or not known_folder.PINS):
        told = "empty"  # no setup uses this one again
    assert run(env, "remove") == 0
    there = {place: f" ({told})", "link.lock": "", "state.json": ""}
    if place.startswith("model/"):
        there["model"] = ""
    line = f"What stays in {env.root}: {', '.join(each + there[each] for each in sorted(there))}."
    out = capsys.readouterr().out
    if sys.platform == "win32":  # the system says it in the user's language
        assert line.split(": Perm")[0] in out
    else:
        assert line in out.splitlines()


@pytest.mark.parametrize("which", ["the root", "the model folder"])
@pytest.mark.parametrize("command", ["remove", "setup"])
def test_a_folder_that_cannot_be_listed_is_named(env, monkeypatch, capsys, closes, which, command):
    """#3963: the folder that nobody could list was left out, as if nothing stayed in it."""
    assert run(env, "setup", "--half", "0", "--peer", "p") == 0
    folder = env.root if which == "the root" else env.root / "model"
    say = AdvisorService._say_what_stays

    def closed_then(service):
        _closed(folder, closes)
        say(service)

    monkeypatch.setattr(AdvisorService, "_say_what_stays", closed_then)
    capsys.readouterr()
    again = ("setup", "--half", "0", "--peer", "p") if command == "setup" else (command,)
    assert run(env, *again) == 0
    last = capsys.readouterr().out.splitlines()[-1]
    why = os.strerror(errno.EACCES)
    if which == "the root":
        told = f"What stays in {folder} is not known: its contents could not be read: "
        assert last.startswith(told)
        assert sys.platform == "win32" or last == f"{told}{why}."
    else:
        assert last.startswith(f"What stays in {env.root}: ")
        assert "model (its contents could not be read: " in last
        assert sys.platform == "win32" or f"model ({REFUSED.format(why=why)})" in last


@pytest.mark.parametrize("command", ["remove", "remove --purge"])
def test_an_entry_that_nobody_may_look_at_ends_no_report(env, capsys, closes, command):
    """#3963: a folder may be listed and yet refuse every look at what is in it."""
    if sys.platform == "win32":
        pytest.skip("Windows tells of an entry to whoever may list its folder")
    if os.geteuid() == 0:
        pytest.skip("the administrator may look at every entry")
    model = env.root / "model"
    for folder in (model / ".setup-notes", model / ".setup-private", env.root / ".setup-notes"):
        folder.mkdir(parents=True, mode=0o700)
        (folder / "mine").write_bytes(b"mine")
    closes.append((str(model), ""))
    model.chmod(0o600)
    assert run(env, *command.split()) == (1 if "--purge" in command else 0)
    [line] = [line for line in capsys.readouterr().out.splitlines() if f" in {env.root}: " in line]
    why = f"it could not be read: {os.strerror(errno.EACCES)}"
    assert f"model/.setup-notes ({why}), model/.setup-private ({why})" in line
    assert ", .setup-notes (not empty)" in line or ": .setup-notes (not empty)" in line
    assert "state.json" in line


READS = {  # each read of the report: which one of which entry, and what is told when it fails
    "a look at an entry": ("lstat", ".setup-notes", 1, "it could not be read"),
    "the list of an entry": ("iterdir", ".setup-notes", 1, UNLISTED),
    "the second look at an entry": ("lstat", ".setup-notes", 2, UNLISTED),
    "a look at an entry of the model": ("lstat", "model/.setup-notes", 1, "it could not be read"),
    "the list of an entry of the model": ("iterdir", "model/.setup-notes", 1, UNLISTED),
    "a look at the model": ("lstat", "model", 1, "it could not be read"),
    "the list of the model": ("iterdir", "model", 1, UNLISTED),
    "the list of the root": ("iterdir", ".", 1, UNLISTED),
}
FAILURES = {
    "it vanished": FileNotFoundError(errno.ENOENT, "gone"),
    "it is refused": PermissionError(errno.EACCES, "refused"),
    "it cannot be read": OSError(errno.EIO, "a broken disk"),
    "the system gives no words": OSError("an odd one"),
}


@pytest.mark.parametrize("case", [(r, f) for r in READS for f in FAILURES], ids=", ".join)
def test_no_failed_read_of_one_entry_ends_the_report(env, monkeypatch, capsys, case):
    """#3963: every read of the report, and every way in which it can fail."""
    (method, name, turn, told), error = READS[case[0]], FAILURES[case[1]]
    for folder in (".setup-notes", ".setup-other", "model/.setup-notes", "model/.setup-other"):
        (env.root / folder).mkdir(parents=True)
    target, calls = env.root / name, []
    real, lines = getattr(Path, method), WhatStays.lines

    def fails(path):
        if path == target:
            calls.append(path)
            if len(calls) == turn:
                raise error
        return real(path)

    def told_while_it_fails(report):
        with monkeypatch.context() as patch:
            patch.setattr(Path, method, fails)
            return lines(report)

    monkeypatch.setattr(WhatStays, "lines", told_while_it_fails)
    assert run(env, "remove") == 0
    assert len(calls) >= turn
    out = capsys.readouterr().out
    why = f"{told}: {error.strerror or error}"
    vanished = isinstance(error, FileNotFoundError)
    if name == ".":
        assert ("What stays in" not in out) if vanished else (f"is not known: {why}." in out)
        return
    # With the space before it: ".setup-notes" is a part of "model/.setup-notes" too.
    assert (f" {name} (" not in out) if vanished else (f" {name} ({why})" in out)
    for other in (".setup-notes", ".setup-other", "model/.setup-notes", "model/.setup-other"):
        if other != name and not other.startswith(f"{name}/"):
            assert f" {other} (empty)" in out
    assert "state.json" in out


OTHER_READS = ("the record of the purges", "the list behind a link", "the gate of this profile")


@pytest.mark.parametrize("case", [(r, f) for r in OTHER_READS for f in FAILURES], ids=", ".join)
def test_no_other_failed_read_ends_the_report(tmp_path, monkeypatch, case):
    """#3963: the three reads that the folders of a set-up box do not all have."""
    read, error = case[0], FAILURES[case[1]]
    root, behind, gate = tmp_path / "advisor", tmp_path / "behind", Path.home() / GATE_REL
    for folder in (root / ".setup-other", behind / ".setup-notes"):
        folder.mkdir(parents=True)
    link_or_copy(root / "model", behind)
    (root / "model-purges").write_text("{}")
    owner, name, path = {
        "the record of the purges": (PurgeRecord, "read", None),
        "the list behind a link": (Path, "iterdir", root / "model"),
        "the gate of this profile": (Path, "lstat", gate),
    }[read]
    real, calls = getattr(owner, name), []

    def fails(self):
        if path is None or self == path:
            calls.append(self)
            raise error
        return real(self)

    monkeypatch.setattr(owner, name, fails)
    lines = WhatStays(root, root / "model", lambda: tmp_path / "none").lines()
    assert calls and ".setup-other (empty)" in lines[0]
    why, vanished = error.strerror or error, isinstance(error, FileNotFoundError)
    unread = f"it could not be read: {why}"
    if read == "the record of the purges":
        assert (
            ("model-purges" not in lines[0])
            if vanished
            else (f"model-purges ({unread})" in lines[0])
        )
    elif read == "the list behind a link":
        assert f"model (a link{'' if vanished else f'; {UNLISTED}: {why}'})" in lines[0]
    else:
        assert lines[1:] == ([] if vanished else [f"What stays in {gate} is not known: {unread}."])


@pytest.mark.parametrize("failure", list(FAILURES))
def test_a_box_whose_folder_is_not_known_ends_no_report(
    env, windows_scm, windows_setup, monkeypatch, capsys, failure
):
    """#3963: the system may not say where the folder of the box is; the profile's is told."""
    assert run(env, *windows_setup) == 0
    say = AdvisorService._say_what_stays

    def nowhere():
        raise FAILURES[failure]

    def unknown_then(service):
        with monkeypatch.context() as patch:
            patch.setattr(WindowsServiceManager, "machine_path", staticmethod(nowhere))
            say(service)

    monkeypatch.setattr(AdvisorService, "_say_what_stays", unknown_then)
    capsys.readouterr()
    assert run(env, "remove") == 0
    out = capsys.readouterr().out
    why = FAILURES[failure].strerror or FAILURES[failure]
    assert f"What stays in the Advisor's folder of this box is not known: {why}." in out
    assert f"What stays in {env.root}: " in out


@pytest.mark.skipif(sys.platform != "linux", reason="only Linux takes such a name")
def test_a_name_that_no_terminal_can_show_ends_no_report(env, monkeypatch):
    """#3963: the name is told with its odd characters written out, and adds no line."""
    env.root.mkdir()
    for name in (b"odd\xff", b"two\nlines"):
        Path(os.fsdecode(os.fsencode(env.root) + b"/" + name)).touch()
    said = io.TextIOWrapper(io.BytesIO(), encoding="utf-8")
    monkeypatch.setattr(sys, "stdout", said)
    assert AdvisorService(env, lambda line: print(line)).remove() == 0
    said.flush()
    [line] = [
        line for line in said.buffer.getvalue().decode().splitlines() if f" in {env.root}: " in line
    ]
    assert "odd\\udcff" in line and "two\\nlines" in line and "state.json" in line


def test_the_folder_of_the_box_that_cannot_be_listed_is_named(
    env, windows_scm, windows_setup, monkeypatch, capsys, closes
):
    """#3963: the same for the folder that every profile of the Windows box shares."""
    machine, say = WindowsServiceManager.machine_path(), AdvisorService._say_what_stays

    def closed_then(service):
        _closed(machine, closes)
        say(service)

    monkeypatch.setattr(AdvisorService, "_say_what_stays", closed_then)
    assert run(env, *windows_setup) == 0
    told = f"What stays in {machine} is not known: its contents could not be read: "
    assert told in capsys.readouterr().out


@pytest.mark.parametrize("kind", ["another's file", "a file that nobody may read"])
def test_a_removal_does_not_take_another_file_for_the_record_of_the_purges(env, capsys, kind):
    """#3963: whatever had the record's name was told to be the record."""
    record = env.root / RECORD
    if kind == "another's file":
        env.root.mkdir()
        record.write_bytes(b"mine")
        told = "not the Advisor's record of the purges"
    else:
        if sys.platform == "win32" or os.geteuid() == 0:
            pytest.skip("this account may read every file of its own")
        assert run(env, "remove", "--purge") == 0
        record.chmod(0)
        told = f"it could not be read: {os.strerror(errno.EACCES)}"
    capsys.readouterr()
    assert run(env, "remove") == 0
    assert f"{RECORD} ({told})" in capsys.readouterr().out


def test_the_private_folder_that_a_clean_up_leaves_is_only_called_empty_when_it_is(env, tmp_path):
    """#3963: the same words, said where a clean-up ends."""
    if not known_folder.PINS:
        pytest.skip("Windows needs no such folder")
    said = []
    for name in ("empty", "mine"):
        folder = tmp_path / name
        folder.mkdir()
        inside = os.open(folder, os.O_RDONLY)
        place = PrivatePlace(folder, inside)
        if name == "mine":
            (place.path / "mine").touch()
        said.append(place.close())
        os.close(inside)
    assert "stays there, empty; the next setup uses it again." in said[0]
    assert "stays there, not empty." in said[1]


def test_a_setup_that_a_purge_ended_names_what_stays(env, monkeypatch, capsys):
    removed = _purged_as_named(env, monkeypatch, lambda: None)
    assert run(env, "setup", "--half", "0", "--peer", "p") == 1
    assert removed == [1]
    last = capsys.readouterr().out.splitlines()[-1]
    assert f" in {env.root}: " in last
    assert all(name in last for name in _what_is_there(env))


def test_a_refusal_before_the_first_change_names_nothing(env, capsys):
    env.probe.reading = LinkReading(250.0, 9000.0)
    assert run(env, "setup", "--half", "0", "--peer", "p") == 1
    assert f" in {env.root}: " not in capsys.readouterr().out


def test_a_windows_removal_also_names_the_folder_of_the_box(
    env, windows_scm, windows_setup, capsys
):
    """#3963: the folder that every profile of the box shares stays too."""
    machine = WindowsServiceManager.machine_path()
    (machine / "stage.lock").touch()
    for step, there in (
        (windows_setup, "link, pair, run, stage.lock"),
        (("remove", "--purge"), "stage.lock"),
    ):
        capsys.readouterr()
        assert run(env, *step) == 0
        assert f" in {machine}: {there}." in capsys.readouterr().out
        assert ", ".join(sorted(path.name for path in machine.iterdir())) == there


def test_a_file_stored_by_others_during_the_download_is_not_replaced(env, capsys):
    """#3963: the setup never saw it, so it may not take its place."""
    opened, path = env.source.open, env.root / "model/half0/w.bin"

    def stored(name):
        yield from opened(name)
        if name == "half0/w.bin":
            path.write_bytes(b"mine")

    env.source.open = stored
    assert run(env, "setup", "--half", "0", "--peer", "p") == 1
    assert CHANGED in capsys.readouterr().out and env.engine.loaded_half is None
    assert _behind(env.root / "model") == {"half0/w.bin": b"mine"}


def test_a_setup_ended_as_it_replaces_a_damaged_file_puts_it_back(
    env, linked_model, tmp_path, monkeypatch, capsys
):
    """#3963: behind a link everything is as it was, also when the new file had its name already."""
    theirs = tmp_path / "theirs"
    (theirs / "half0/w.bin").write_bytes(b"damaged")
    before = _behind(theirs)
    removed = _purged_as_named(env, monkeypatch, lambda: None)
    code = run(env, "setup", "--half", "0", "--peer", "p")
    if not _junctions_followed():
        _refused_behind_the_link(env, capsys, code, removed, behind=before)
        return
    assert code == 1 and removed == [1] and CHANGED in capsys.readouterr().out
    assert _behind(theirs) == before and not list(theirs.rglob(".setup-*.old"))


def test_a_damaged_file_is_replaced_and_nothing_of_it_is_left(env):
    assert run(env, "setup", "--half", "0", "--peer", "p") == 0
    whole = _behind(env.root / "model")
    (env.root / "model/half0/w.bin").write_bytes(b"damaged")
    assert run(env, "setup", "--half", "0", "--peer", "p") == 0
    assert _behind(env.root / "model") == whole


@pytest.mark.parametrize("running", [False, True], ids=["before", "while a setup reads"])
def test_a_purge_keeps_the_files_that_only_look_like_its_markers(env, monkeypatch, running):
    """#3963: a name proves nothing, so no file of the Advisor's folder goes by its name."""
    look = env.root / ".setup-running.notes.tmp"
    env.root.mkdir()
    if running:
        ModelStore(env.root, pinned()).fetch(env.source, 0)
        env.source.served.clear()

    def change(purge):
        look.write_bytes(b"mine")
        purge()

    if running:
        assert len(_cancelled(env, monkeypatch, change)) == 1
    else:
        change(lambda: run(env, "remove", "--purge"))
    assert look.read_bytes() == b"mine"


def test_a_file_that_took_the_name_of_a_setups_record_is_kept(env, capsys):
    """#3963: the setup ended well and deleted the file, as it had its marker's name."""
    assert run(env, "remove", "--purge") == 0
    manifest, kept = env.source.manifest, []

    def replaced():
        if not kept:
            for path in list(env.root.iterdir()):
                if path.name.startswith((".setup-running.", "model-purges")):
                    path.rename(path.with_name(f"moved-{len(kept)}"))
                    path.write_bytes(b"mine")
                    kept.append(path)
        return manifest()

    env.source.manifest = replaced
    assert run(env, "setup", "--half", "0", "--peer", "p") == 1
    assert kept and all(path.read_bytes() == b"mine" for path in kept)
    assert CHANGED in capsys.readouterr().out and env.engine.loaded_half is None


def _exchanger(env) -> Callable[[], None]:
    """Puts another folder where the linked model folder is, once."""
    link = env.root / "model"

    def exchange():
        if not (link / "empty/exchanged").exists():
            _unlink(link)
            _other_folder(link)
            (link / "empty/exchanged").mkdir()

    return exchange


def _before(owner, name: str, monkeypatch, exchange: Callable[[], None]) -> None:
    real = getattr(owner, name)

    def call(*args, **options):
        exchange()
        return real(*args, **options)

    wrapped = staticmethod(call) if owner is SetupSnapshot else call
    monkeypatch.setattr(owner, name, wrapped)


@pytest.mark.parametrize("earlier", [False, True], ids=["first setup", "earlier setup"])
@pytest.mark.parametrize(
    "step", ["the key", "the engine's name", "its stop", "the pairing files", "the services"]
)
def test_a_model_folder_exchanged_at_any_step_before_the_start_is_not_loaded(
    env, linked_model, monkeypatch, capsys, step, earlier
):
    """#4052: the folder was checked once, and every later step took it for that one."""
    if earlier:
        followed = _junctions_followed()
        assert run(env, "setup", "--half", "0", "--peer", "p") == (0 if followed else 1)
    owner, name = {
        "the key": (env.keys, "private_key"),
        "the engine's name": (env.engine, "identity"),
        "its stop": (env.engine, "unload"),
        "the pairing files": (SetupSnapshot, "write_private"),
        "the services": (AdvisorServeOnly, "turn_off"),
    }[step]
    loads: list[int] = []
    load = env.engine.load
    monkeypatch.setattr(env.engine, "load", lambda *args: loads.append(args[1]) or load(*args))
    _before(owner, name, monkeypatch, _exchanger(env))
    capsys.readouterr()
    code = run(env, "setup", "--half", "0", "--peer", "p")
    if not _junctions_followed():
        _refused_behind_the_link(env, capsys, code, loads)
        return
    assert code == 1 and (env.root / "model/empty/exchanged").is_dir()
    assert f"Advisor setup failed: {CHANGED}" in capsys.readouterr().out
    assert loads == [] and _behind(env.root.parent / "theirs") == linked_model


def test_a_model_folder_exchanged_during_the_load_ends_the_setup(
    env, linked_model, monkeypatch, capsys
):
    """#4052: what the engine read then was not verified, so it does not go on running."""
    _before(env.engine, "load", monkeypatch, _exchanger(env))
    code = run(env, "setup", "--half", "0", "--peer", "p")
    if not _junctions_followed():
        _refused_behind_the_link(env, capsys, code)
        return
    assert code == 1 and f"Advisor setup failed: {CHANGED}" in capsys.readouterr().out
    assert env.engine.loaded_half is None and not AdvisorState.read(env.root).installed


def test_a_model_folder_exchanged_while_an_earlier_setup_is_put_back_is_not_left_loaded(
    env, linked_model, monkeypatch, capsys
):
    """#4052: the way back of a failed setup loads the files that the earlier one had verified."""
    if not _junctions_followed():
        pytest.skip("this system does not go through the link that the test makes")
    assert run(env, "setup", "--half", "0", "--peer", "p") == 0
    loads, load = [], env.engine.load

    def failing_then_exchanged(*args):
        loads.append(args[1])
        if len(loads) == 1:
            raise RuntimeError("the engine did not start")
        load(*args)
        _exchanger(env)()  # what it read was not what was verified

    monkeypatch.setattr(env.engine, "load", failing_then_exchanged)
    capsys.readouterr()
    assert run(env, "setup", "--half", "0", "--peer", "p") == 1
    said = capsys.readouterr().out
    assert len(loads) == 2 and "Not everything could be put back" in said and CHANGED in said
    assert env.engine.loaded_half is None  # no engine goes on running on files nobody verified


def _is_step(env, step: str, args: list[str]) -> bool:
    """Whether `args` runs `step`; of the grants only the one on the model folder counts."""
    models = {str(env.root / "model"), str((env.root / "model").resolve())}
    models.add(str((env.root.parent / "theirs").resolve()))
    return step in args and (step != "SetNamedSecurityInfoW" or args[1] in models)


@pytest.mark.usefixtures("linked_model")
def test_a_model_folder_the_system_will_not_look_at_is_told_as_a_refused_fetch(
    env, windows_scm, windows_setup, monkeypatch, capsys
):
    """#4052: the first look at an exchanged folder (WinError 448) has its own sentence."""
    model = env.root / "model"
    real = Path.resolve

    def resolve(self, *args, **kwargs):
        if self == model:
            error = OSError(UNTRUSTED_MOUNT_POINT, "The path cannot be traversed", str(model))
            raise error
        return real(self, *args, **kwargs)

    monkeypatch.setattr(Path, "resolve", resolve)
    code = run(env, *windows_setup)
    said = capsys.readouterr().out
    assert code == 1 and "❌ The model could not be fetched: " in said
    assert "Nothing was switched." in said and f"What stays in {env.root}: " in said
    assert env.engine.loaded_half is None and env.source.served == []
    assert not windows_scm.grants and windows_scm.image is None
    assert not AdvisorState.read(env.root).installed


@pytest.mark.usefixtures("linked_model")
@pytest.mark.parametrize(
    "step",
    ["the first look", "the pairing files", "create", "SetNamedSecurityInfoW", "the last look"],
)
def test_a_model_folder_exchanged_before_a_windows_stage_starts_is_not_loaded(
    env, windows_scm, windows_setup, monkeypatch, capsys, step
):
    """#4052: the same refusal at every step up to the start of the service."""
    exchange, unchanged, asked = _exchanger(env), AdvisorService._unchanged, []

    def checked(service):
        asked.append(unchanged(service))
        return asked[-1]

    def observe(args):
        granted = any(_is_step(env, "SetNamedSecurityInfoW", each) for each in windows_scm.commands)
        if _is_step(env, step, args) or (asked and step == "the first look") or granted:
            exchange()

    if step == "the pairing files":
        _before(SetupSnapshot, "write_private", monkeypatch, exchange)
    monkeypatch.setattr(AdvisorService, "_unchanged", checked)
    windows_scm.observe = observe
    code = run(env, *windows_setup)
    if not _junctions_followed():
        _refused_behind_the_link(env, capsys, code, scm=windows_scm)
        return
    assert code == 1
    # Neither the account nor the registration may get the folder that took the place (#4052).
    verified = str((env.root.parent / "theirs").resolve())
    assert windows_scm.grants <= {verified}
    assert windows_scm.image is None or verified in windows_scm.image
    given = step not in ("the first look", "the pairing files")
    assert (bool(windows_scm.grants), windows_scm.image is not None) == (given, given)
    assert (env.root / "model/empty/exchanged").is_dir()
    assert f"Advisor setup failed: {CHANGED}" in capsys.readouterr().out
    assert not windows_scm.running
    assert not any("Start-Service" in args[-1] for args in windows_scm.commands)
    assert not AdvisorState.read(env.root).installed


def _swapped(weight: Path) -> bool:
    """Puts another file of the same size in the place of `weight`; False where Windows holds it."""
    other = weight.with_name("other")
    other.write_bytes(bytes(len(weight.read_bytes())))
    try:
        other.replace(weight)
    except PermissionError:
        return False
    return True


def _starts(scm) -> list[str]:
    """The starts and stops of the service, in their order."""
    verbs = ("Start-Service", "Stop-Service")
    return [verb for args in scm.commands for verb in verbs if verb in args[-1]]


@pytest.mark.usefixtures("linked_model")
@pytest.mark.parametrize(
    "case",
    [(what, when) for what in ("the folder", "a file") for when in ("at the start", "in the load")],
    ids=", ".join,
)
def test_a_model_exchanged_while_a_windows_stage_starts_ends_the_setup(
    env, windows_scm, windows_setup, monkeypatch, capsys, case
):
    """#4052: the last look came before the start, and the service read the files after it."""
    (what, when), done = case, []
    exchange = _exchanger(env)
    weight = env.root.parent / "theirs/half0/w.bin"

    def exchanged():
        if not done:
            if what == "the folder":
                exchange()
            done.append("exchanged" if what == "the folder" or _swapped(weight) else "refused")

    def command(args, **options):
        answer = windows_scm.run(args, **options)
        if when == "at the start" and "Start-Service" in args[-1]:
            exchanged()
        return answer

    def loads(_):
        exchanged()
        windows_scm.tell("up")

    monkeypatch.setattr(subprocess, "run", command)
    if when == "in the load":
        windows_scm.says = "loading"
        monkeypatch.setattr(windows_stage_load, "sleep", loads)
    code = run(env, *windows_setup)
    if not _junctions_followed():
        _refused_behind_the_link(env, capsys, code, done, scm=windows_scm)
        return
    said = capsys.readouterr().out
    if done == ["refused"]:
        assert sys.platform == "win32" and code == 0 and windows_scm.running
        return
    assert (code, done) == (1, ["exchanged"])
    assert f"Advisor setup failed: {CHANGED}" in said and str(env.root / "model") in said
    assert _starts(windows_scm)[-2:] == ["Start-Service", "Stop-Service"]
    assert "The stage was not started" not in said and "stopped again" in said
    assert not windows_scm.running and not AdvisorState.read(env.root).installed


@pytest.mark.parametrize("half", [0, 1])
def test_windows_setup_ends_well_only_once_the_stage_has_loaded(
    env, windows_scm, monkeypatch, capsys, half
):
    """#4052: the service manager says "running" minutes before the model is read."""
    said = ["starting", "loading", "loading", "loaded" if half == 0 else "listening"]
    slept: list[float] = []

    def sleep(seconds):
        slept.append(seconds)
        windows_scm.tell(said[len(slept)])

    windows_scm.says = said[0]
    monkeypatch.setattr(windows_stage_load, "sleep", sleep)
    assert run(env, "setup", "--half", str(half), "--peer", "stage-peer") == 0
    assert len(slept) == 3 and AdvisorState.read(env.root).installed and windows_scm.running
    assert "has loaded its half" in capsys.readouterr().out


AWAY = "stage-peer was not found on the network"


@pytest.mark.parametrize(
    "last",
    [("loading", ""), ("down", AWAY), ("stopped", "the engine ended with exit code 75"), ("", "")],
    ids=lambda last: last[0] or "nothing",
)
def test_windows_setup_whose_stage_does_not_load_fails_and_stops_it(
    env, windows_scm, windows_setup, monkeypatch, capsys, last
):
    """#4052: also when an earlier run of the service left word that it serves."""
    says, why = last
    assert run(env, *windows_setup) == 0
    windows_scm.running = False  # it was killed, so its last word is still "up"
    tell = windows_scm.tell
    monkeypatch.setattr(windows_scm, "tell", lambda *_: says and tell(says, why))
    monkeypatch.setattr(windows_stage_load, "LOAD_WAIT_S", 0.2)
    monkeypatch.setattr(windows_stage_load, "AWAY_WAIT_S", 0.1)
    monkeypatch.setattr(windows_stage_load, "LOOK_EVERY_S", 0.01)
    capsys.readouterr()
    assert run(env, *windows_setup) == 1
    out = capsys.readouterr().out
    assert "did not load the model" in out and why in out and "without advice" in out
    assert "so it was stopped" not in out  # that is told only once it has stopped
    _nothing_is_set_up(env, windows_scm, capsys)


def _fail_first_windows_stage_load(env, windows_box, windows_setup, monkeypatch):
    assert windows_box.image is None
    windows_box.says = "loading"
    monkeypatch.setattr(windows_stage_load, "LOAD_WAIT_S", 0.0)
    monkeypatch.setattr(windows_stage_load, "LOOK_EVERY_S", 0.01)
    assert run(env, *windows_setup) == 1
    assert windows_box.image is not None and not windows_box.running
    assert not AdvisorState.read(env.root).installed


def test_failed_first_windows_setup_explains_retained_registration(
    env, windows_box, windows_setup, monkeypatch, capsys
):
    _fail_first_windows_stage_load(env, windows_box, windows_setup, monkeypatch)
    said = capsys.readouterr().out
    assert "did not load the model" in said
    assert not _admits_a_server()
    assert "ragon-admin advisor remove" in capsys.readouterr().out
    assert (
        "register" in said.lower()
        and re.search(r"setup again|retry|rerun", said, re.IGNORECASE)
        and "ragon-admin advisor remove" in said
    ), f"Missing retry and removal instructions for the retained registration:\n{said}"


def _says_that_nobody_knows_the_registration(said: str) -> None:
    assert "could not be confirmed whether the stage is still registered" in said
    assert "Run the setup again" in said and "ragon-admin advisor remove" in said
    assert "stays registered on this box" not in said and "No stage is registered" not in said


def test_a_windows_setup_whose_last_look_fails_gives_both_ways_on(
    env, windows_box, windows_setup, monkeypatch, capsys
):
    """#6078: the stage was stopped and stays registered, and then the service manager is silent."""
    stop = WindowsServiceManager.stop

    def stop_then_silence(manager):
        stop(manager)
        silent = Mock(side_effect=OSError("the service manager does not answer"))
        monkeypatch.setattr(WindowsServiceManager, "configuration", silent)

    monkeypatch.setattr(WindowsServiceManager, "stop", stop_then_silence)
    _fail_first_windows_stage_load(env, windows_box, windows_setup, monkeypatch)
    _says_that_nobody_knows_the_registration(capsys.readouterr().out)


def test_second_windows_setup_reuses_registration_after_first_load_fails(
    env, windows_box, windows_setup, monkeypatch
):
    _fail_first_windows_stage_load(env, windows_box, windows_setup, monkeypatch)
    registered = windows_box.image
    windows_box.commands.clear()
    windows_box.says = None
    assert run(env, *windows_setup) == 0
    assert windows_box.image == registered and windows_box.running
    assert AdvisorState.read(env.root).installed


def test_a_windows_stage_that_does_not_stop_is_told_beside_the_reason(
    env, windows_scm, windows_setup, monkeypatch, capsys
):
    """#4052: the user hears both, and nothing says that the Advisor is set up."""
    windows_scm.says, windows_scm.fail = "loading", "Stop-Service"
    monkeypatch.setattr(windows_stage_load, "LOAD_WAIT_S", 0.0)
    monkeypatch.setattr(windows_stage_load, "LOOK_EVERY_S", 0.01)
    assert run(env, *windows_setup) == 1
    said = capsys.readouterr().out
    assert "did not load the model" in said and "The stage still runs" in said
    assert "Advisor is set up" not in said and not AdvisorState.read(env.root).installed


def test_an_interrupted_windows_setup_leaves_no_stage_that_nobody_checked(
    env, windows_scm, windows_setup, monkeypatch, capsys
):
    def interrupted(_):
        raise KeyboardInterrupt

    windows_scm.says = "loading"
    monkeypatch.setattr(windows_stage_load, "sleep", interrupted)
    with pytest.raises(KeyboardInterrupt):
        run(env, *windows_setup)
    assert "Advisor setup failed: it was interrupted" in _nothing_is_set_up(
        env, windows_scm, capsys
    )


def test_a_windows_stage_that_runs_on_a_damaged_file_starts_again_with_the_repaired_one(
    env, windows_scm, windows_setup
):
    """#4052: setup fetched the file anew, and the service went on with what it had read."""
    assert run(env, *windows_setup) == 0
    (env.root / "model/half0/w.bin").write_bytes(b"damaged")
    windows_scm.commands.clear()
    assert run(env, *windows_setup) == 0
    assert _starts(windows_scm) == ["Stop-Service", "Start-Service"] and windows_scm.running


UNFINISHED = "The setup of this stage did not finish"


def _nothing_is_set_up(env, scm, capsys, *, code: int = 1) -> str:
    """What every failed start leaves: the registration, no running stage, and these answers."""
    said = capsys.readouterr().out
    assert not AdvisorState.read(env.root).installed
    assert not scm.running and scm.image is not None
    assert "Advisor is set up" not in said and "The stage has loaded" not in said
    assert run(env, "status") == code
    status = capsys.readouterr().out
    assert UNFINISHED in status and "stage program is missing" not in status
    assert run(env, "start") == 1 and not scm.running
    assert "Set up the Windows Advisor stage first." in capsys.readouterr().out
    return said


STARTS = {  # how the start ends, and what the user reads of it
    "refused": "Could not start Windows service RagonAdvisor (exit 1)",
    "accepted and then failed": "Could not start Windows service RagonAdvisor (exit 1)",
    "accepted without an answer": "Could not start Windows service RagonAdvisor",
    "accepted and then interrupted": "it was interrupted",
}


@pytest.mark.parametrize(
    "case", [(how, when) for how in STARTS for when in ("first", "again")], ids=", ".join
)
def test_a_windows_start_that_did_not_end_well_leaves_nothing_set_up(
    env, windows_scm, windows_setup, monkeypatch, capsys, case
):
    """#4052: the stage could run on, recorded as set up, though nobody saw it load the model."""
    how, when = case
    if when == "again":
        assert run(env, *windows_setup) == 0
        assert run(env, "stop") == 0
    recorded = []

    def command(args, **options):
        if "Start-Service" not in args[-1]:
            return windows_scm.run(args, **options)
        recorded.append(AdvisorState.read(env.root).installed)  # all that a power cut leaves
        if how != "refused":
            windows_scm.run(args, **options)
        if how == "accepted without an answer":
            raise subprocess.TimeoutExpired(args, 30)
        if how == "accepted and then interrupted":
            raise KeyboardInterrupt
        raise subprocess.CalledProcessError(1, args)

    capsys.readouterr()
    monkeypatch.setattr(subprocess, "run", command)
    if how == "accepted and then interrupted":
        with pytest.raises(KeyboardInterrupt):
            run(env, *windows_setup)
    else:
        assert run(env, *windows_setup) == 1
    monkeypatch.setattr(subprocess, "run", windows_scm.run)
    assert recorded == [False]
    said = _nothing_is_set_up(env, windows_scm, capsys)
    assert f"Advisor setup failed: {STARTS[how]}" in said and "without advice" in said
    assert "The stage is stopped again." in said and "It stays registered on this box" in said
    assert "nothing is set up" not in said
    assert run(env, *windows_setup) == 0 and run(env, "status") == 0


def test_a_failed_windows_start_leaves_the_stage_of_another_setup_alone(
    env, windows_scm, windows_setup, monkeypatch, capsys
):
    """#4052: only this setup's own stage is stopped after it."""

    def command(args, **options):
        answer = windows_scm.run(args, **options)
        if "Start-Service" in args[-1]:
            windows_scm.name = f"Ragon Advisor stage {'b' * 32}"
            raise subprocess.CalledProcessError(1, args)
        return answer

    monkeypatch.setattr(subprocess, "run", command)
    assert run(env, *windows_setup) == 1
    assert windows_scm.running and _starts(windows_scm) == ["Start-Service"]
    assert not AdvisorState.read(env.root).installed
    said = capsys.readouterr().out
    assert "set up from another profile, so it was left as it is" in said
    assert "stopped again" not in said


def _snapshot_with_replaced_journal(root: Path) -> tuple[SetupSnapshot, Path, bytes]:
    saved = AdvisorState(installed=True, half=0, previous_target="graphical.target")
    saved.write(root)
    snapshot = SetupSnapshot.take(root, None)
    journal = root / "state.json"
    replace(saved, previous_target="multi-user.target").write(root)
    return snapshot, journal, journal.read_bytes()


def test_snapshot_restore_keeps_existing_journal_on_write_failure(tmp_path, monkeypatch):
    snapshot, journal, before = _snapshot_with_replaced_journal(tmp_path)
    fdopen = os.fdopen

    @contextlib.contextmanager
    def short_write(fd, mode, **kwargs):
        with fdopen(fd, mode, **kwargs) as handle:

            def write(data):
                handle.write(data[: len(data) // 2])
                raise OSError(errno.ENOSPC, "injected short write")

            yield SimpleNamespace(write=write)

    with monkeypatch.context() as patched:
        patched.setattr(os, "fdopen", short_write)
        with pytest.raises(OSError, match="injected short write"):
            snapshot.restore_files(snapshot.state)

    assert journal.read_bytes() == before, "A failed restore replaced the complete journal"


def test_a_replacement_that_cannot_be_created_leaves_the_file_as_it_was(tmp_path, monkeypatch):
    """#6082: a folder that takes no new file any more, which is no reason to lose the old one."""
    path = tmp_path / "state.json"
    path.write_bytes(b"old")
    refused = Mock(side_effect=PermissionError(errno.EACCES, "read-only"))
    with monkeypatch.context() as patched:
        patched.setattr(os, "open", refused)
        with pytest.raises(PermissionError):
            SetupSnapshot.write_private(path, b"new")
    assert path.read_bytes() == b"old" and list(tmp_path.iterdir()) == [path]


@pytest.mark.parametrize("cut", range(len(LINK_FILES) + 1))
def test_a_restore_that_is_cut_off_leaves_each_file_whole(tmp_path, monkeypatch, cut):
    """#6082: each file is the saved one or the later one, wherever the interruption comes."""
    names = (*LINK_FILES, "state.json")
    AdvisorState(installed=True, half=0).write(tmp_path)
    for name in LINK_FILES:
        (tmp_path / name).write_bytes(b"saved")
    snapshot = SetupSnapshot.take(tmp_path, None)
    for name in names:
        (tmp_path / name).write_bytes(b"later")
    fdopen, begun = os.fdopen, []

    @contextlib.contextmanager
    def cut_off(fd, mode, **kwargs):
        with fdopen(fd, mode, **kwargs) as handle:
            begun.append(fd)
            if len(begun) == cut + 1:
                handle.write(b"half")
                raise KeyboardInterrupt
            yield handle

    with monkeypatch.context() as patched:
        patched.setattr(os, "fdopen", cut_off)
        with pytest.raises(KeyboardInterrupt):
            snapshot.restore_files(snapshot.state)
    kept = [(tmp_path / name).read_bytes() for name in names]
    assert kept == [snapshot.files[name] for name in names[:cut]] + [b"later"] * (len(names) - cut)
    assert sorted(path.name for path in tmp_path.iterdir()) == sorted(names)


KILLED_WRITE = """
import os, sys
from pathlib import Path
from dreamference.advisor.setup_snapshot import SetupSnapshot
Path.replace = lambda *_: os._exit(9)
SetupSnapshot.write_private(Path(sys.argv[1]), b"new")
"""


def _killed_before_the_replacement(path: Path) -> Path:
    """Ends a program that writes `path` with no clean-up; what it leaves beside the old file."""
    old = path.read_bytes() if path.exists() else None
    top = Path(__file__).resolve().parent.parent
    # Not `run`, which is the service manager's in the Windows tests.
    with subprocess.Popen([sys.executable, "-c", KILLED_WRITE, str(path)], cwd=top) as writer:
        assert writer.wait(60) == 9
    assert (path.read_bytes() if path.exists() else None) == old
    staged = path.with_name(f".{path.name}.tmp")
    assert staged.read_bytes() == b"new"
    return staged


@pytest.mark.parametrize("name", [*LINK_FILES, "state.json"])
def test_a_removal_deletes_what_a_killed_write_left(env, name):
    """#6082: no later write replaces it then, and it can be a copy of the link's key."""
    assert run(env, "setup", "--half", "0", "--peer", "p") == 0
    other = env.root / ".other.tmp"
    other.touch()
    staged = _killed_before_the_replacement(env.root / name)
    assert run(env, "remove") == 0
    assert not staged.exists() and not (env.root / "link.key").exists()
    assert other.exists()  # not a file of this writer


def test_a_rollback_deletes_what_a_killed_write_left(tmp_path):
    """#6082: also beside a file that the setup before did not have."""
    AdvisorState().write(tmp_path)
    snapshot = SetupSnapshot.take(tmp_path, None)
    for name in (*LINK_FILES, "state.json"):
        _killed_before_the_replacement(tmp_path / name)
    snapshot.restore_files(AdvisorState(services_off=["one"]))
    assert [path.name for path in tmp_path.iterdir()] == ["state.json"]


def test_a_windows_removal_with_the_preview_off_deletes_what_a_killed_write_left(env, windows_scm):
    """#6082: the first setup can be killed at its first file, before anything is on record."""
    env.windows_pair_enabled = False
    env.root.mkdir(parents=True, exist_ok=True)
    staged = _killed_before_the_replacement(env.root / "link.key")
    assert run(env, "remove") == 0
    assert not staged.exists()


def test_a_private_file_has_no_wider_permissions_before_it_is_in_place(tmp_path, monkeypatch):
    """#6082: neither the file beside it nor an older, wider one gives its mode to the new one."""
    path, modes, replace_file = tmp_path / "link.key", [], Path.replace
    path.write_bytes(b"old")
    path.chmod(0o644)

    def published(self, target):
        modes.append(self.stat().st_mode & 0o777)
        return replace_file(self, target)

    monkeypatch.setattr(Path, "replace", published)
    SetupSnapshot.write_private(path, b"new")
    assert path.read_bytes() == b"new" and len(modes) == 1
    if os.name == "posix":
        assert modes == [0o600] and path.stat().st_mode & 0o777 == 0o600


def test_snapshot_restore_success_publishes_saved_journal_with_private_permissions(tmp_path):
    snapshot, journal, before = _snapshot_with_replaced_journal(tmp_path)
    snapshot.restore_files(snapshot.state)
    assert journal.read_bytes() == snapshot.files[journal.name] != before
    if os.name == "posix":
        assert journal.stat().st_mode & 0o777 == 0o600


def test_a_stage_that_a_setup_stopped_is_not_set_up_while_nothing_has_loaded_again(
    env, windows_scm, windows_setup, monkeypatch, capsys
):
    """#4052: the setup stopped the running stage, failed before the start, and left it on record."""
    assert run(env, *windows_setup) == 0
    env.keys.peer_key = "ssh-ed25519 AAAAnewpeer"

    def full(*_):
        raise OSError(errno.ENOSPC, os.strerror(errno.ENOSPC), "link.key")

    monkeypatch.setattr(SetupSnapshot, "write_private", staticmethod(full))
    capsys.readouterr()
    assert run(env, *windows_setup) == 1
    _nothing_is_set_up(env, windows_scm, capsys)


CHANGES = ("nothing", "the peer's key", "this box's key", "a damaged file")


def _change(env, what: str) -> None:
    if what == "the peer's key":
        env.keys.peer_key = "ssh-ed25519 AAAAnewpeer"
    elif what == "this box's key":
        env.keys.path.write_text("PRIVATE-NEW")
        env.keys.own_public = lambda: "ssh-ed25519 AAAAnewown"
    elif what == "a damaged file":
        (env.root / "model/half0/w.bin").write_bytes(b"damaged")


CHANGING = ("Start-Service", "Stop-Service", "NetFirewallRule", "SetNamedSecurityInfoW", "create")


@pytest.mark.parametrize("what", CHANGES)
def test_a_repeated_windows_setup_records_that_nothing_is_set_up_before_it_changes_anything(
    env, windows_scm, windows_setup, monkeypatch, what
):
    """#4052: `installed` is false on the disk from the first change until the load is proved."""
    assert run(env, *windows_setup) == 0
    _change(env, what)
    seen: list[tuple[str, bool]] = []

    def look(step: str) -> None:
        seen.append((step, AdvisorState.read(env.root).installed))

    def observe(args):
        if any(word in " ".join(args) for word in CHANGING):
            look(args[-1])

    opened, private = env.source.open, SetupSnapshot.write_private
    offer, stage = WindowsPairFiles.offer, WindowsPairFiles.stage
    env.source.open = lambda name: (look("download"), opened(name))[1]
    windows_scm.observe = observe
    monkeypatch.setattr(
        SetupSnapshot, "write_private", staticmethod(lambda *a: (look("write"), private(*a))[1])
    )
    monkeypatch.setattr(
        WindowsPairFiles, "offer", lambda *a, **k: (look("offer"), offer(*a, **k))[1]
    )
    monkeypatch.setattr(WindowsPairFiles, "stage", lambda *a: (look("stage"), stage(*a))[1])
    assert run(env, *windows_setup) == 0
    steps = {step for step, _ in seen}
    assert {"write", "offer", "stage"} <= steps and ("download" in steps) == ("file" in what)
    assert [step for step, installed in seen if installed] == []
    assert AdvisorState.read(env.root).installed and run(env, "status") == 0


STEPS = {  # each step of a setup over an existing one; how often it is passed before it fails
    "the record": (AdvisorState, "write", 0),
    "the stop": (WindowsServiceManager, "stop", 0),
    "the link files": (SetupSnapshot, "write_private", 0),
    "the new record": (AdvisorState, "write", 1),
    "the grant": (WindowsServiceManager, "grant_model_access", 0),
    "the service's files": (WindowsPairFiles, "stage", 0),
    "the start": (WindowsServiceManager, "start", 0),
    "the load": (WindowsPairFiles, "health", 0),
    "the look whether it runs": (WindowsServiceManager, "running_start", 1),
    "the last record": (AdvisorState, "write", 3),
}
ENDS = ("failed before", "took effect without an answer", "interrupted")


@pytest.mark.parametrize("case", [(s, e) for s in STEPS for e in ENDS], ids=", ".join)
def test_a_windows_setup_over_another_one_that_ends_at_any_step(
    env, windows_scm, windows_setup, monkeypatch, capsys, case
):
    """#4052: what is on the disk afterwards, that no start believes it, and that a new setup heals."""
    (owner, name, passes), end = STEPS[case[0]], case[1]
    assert run(env, *windows_setup) == 0
    _change(env, "the peer's key")
    kind, real = owner.__dict__[name], getattr(owner, name)
    calls: list[str] = []

    def step(*args, **options):
        calls.append(name)
        ends = len(calls) == passes + 1
        if ends and end == "failed before":
            raise OSError(errno.EIO, "no answer")
        answer = real(*args, **options)
        if ends:
            raise KeyboardInterrupt if end == "interrupted" else OSError(errno.EIO, "no answer")
        return answer

    capsys.readouterr()
    with monkeypatch.context() as patch:
        patch.setattr(owner, name, staticmethod(step) if isinstance(kind, staticmethod) else step)
        if end == "interrupted":
            with pytest.raises(KeyboardInterrupt):
                run(env, *windows_setup)
        else:
            assert run(env, *windows_setup) == 1
    said = capsys.readouterr().out
    assert len(calls) > passes and "Advisor is set up" not in said
    untouched = case == ("the record", "failed before")
    assert AdvisorState.read(env.root).installed is untouched
    assert windows_scm.running is (case[0] == "the record")  # nothing was changed yet
    assert (UNFINISHED in said) is (case == ("the record", "took effect without an answer"))
    assert ("It stays registered on this box" in said) is (case[0] != "the record")
    if not untouched:
        starts = windows_scm.starts
        assert run(env, "start") == 1 and windows_scm.starts == starts
        assert run(env, "status") == 1 and UNFINISHED in capsys.readouterr().out
    windows_scm.commands.clear()
    assert run(env, *windows_setup) == 0
    # A stage that runs on is never taken over by a setup that did not see it load.
    stop = ["Stop-Service"] if case[0] == "the record" else _starts(windows_scm)[:-1]
    assert _starts(windows_scm) == [*stop, "Start-Service"]
    assert AdvisorState.read(env.root).installed and run(env, "status") == 0


@pytest.mark.parametrize(
    "case", [(s, e) for s in ("the offer", "the download") for e in ENDS], ids=", ".join
)
def test_a_windows_setup_that_ends_in_its_first_change_leaves_none_set_up(
    env, windows_scm, windows_setup, monkeypatch, capsys, case
):
    """#4052: these two steps come before the stage is touched, so it runs on, and is not believed."""
    step, end = case
    assert run(env, *windows_setup) == 0
    _change(env, "this box's key" if step == "the offer" else "a damaged file")
    owner, name = (WindowsPairFiles, "offer") if step == "the offer" else (env.source, "open")
    real = getattr(owner, name)

    def ends(*args, **options):
        if end != "failed before":
            list(real(*args, **options) or ())  # the download gives its bytes one part at a time
        raise KeyboardInterrupt if end == "interrupted" else OSError(errno.EIO, "no answer")

    capsys.readouterr()
    with monkeypatch.context() as patch:
        patch.setattr(owner, name, ends)
        if end == "interrupted":
            with pytest.raises(KeyboardInterrupt):
                run(env, *windows_setup)
        else:
            assert run(env, *windows_setup) == 1
            assert UNFINISHED in capsys.readouterr().out
    assert windows_scm.running and not AdvisorState.read(env.root).installed
    assert run(env, "status") == 1 and UNFINISHED in capsys.readouterr().out
    assert run(env, "start") == 1
    windows_scm.commands.clear()
    assert run(env, *windows_setup) == 0
    assert _starts(windows_scm) == ["Stop-Service", "Start-Service"]
    assert AdvisorState.read(env.root).installed and run(env, "status") == 0


def test_a_windows_stage_that_does_not_stop_for_a_new_setup_is_not_set_up(
    env, windows_scm, windows_setup, capsys
):
    """#4052: it runs on with the old keys, and nothing on the disk calls that a setup."""
    assert run(env, *windows_setup) == 0
    _change(env, "the peer's key")
    windows_scm.fail = "Stop-Service"
    capsys.readouterr()
    assert run(env, *windows_setup) == 1
    said = capsys.readouterr().out
    assert "Could not stop" in said and "The stage still runs" in said
    assert windows_scm.running and not AdvisorState.read(env.root).installed
    assert run(env, "restart") == 1 and run(env, "status") == 1


@pytest.mark.parametrize("fails", ["the download", "the peer", "nothing"])
def test_a_stage_that_read_a_damaged_file_is_not_taken_over_by_a_later_setup(
    env, windows_scm, windows_setup, monkeypatch, capsys, fails
):
    """#4052: the first setup repaired the file and ended; the second found all files whole."""
    assert run(env, *windows_setup) == 0
    _change(env, "a damaged file")
    opened = env.source.open

    def cut(name):
        raise OSError(errno.EIO, "no answer")

    if fails == "the download":
        env.source.open = cut
    env.keys.fail = fails == "the peer"
    capsys.readouterr()
    assert run(env, *windows_setup) == (0 if fails == "nothing" else 1)
    if fails != "nothing":
        assert UNFINISHED in capsys.readouterr().out
        assert not AdvisorState.read(env.root).installed and run(env, "start") == 1
        env.source.open, env.keys.fail = opened, False
        windows_scm.commands.clear()
        assert run(env, *windows_setup) == 0
    assert _starts(windows_scm)[-2:] == ["Stop-Service", "Start-Service"]


@pytest.mark.parametrize("fails", ["the link", "the peer"])
def test_a_windows_setup_that_ends_before_its_first_change_keeps_the_earlier_one(
    env, windows_scm, windows_setup, fails
):
    """#4052: nothing was changed, so what is set up still is."""
    assert run(env, *windows_setup) == 0
    before = _contents(env.root)
    if fails == "the link":
        env.probe.reading = LinkReading(250.0, 9000.0)
    env.keys.fail = fails == "the peer"
    windows_scm.commands.clear()
    assert run(env, *windows_setup) == 1
    assert _contents(env.root) == before and _starts(windows_scm) == []
    assert AdvisorState.read(env.root).installed and run(env, "status") == 0


def test_a_last_report_of_the_ended_start_does_not_certify_the_next_one(
    env, windows_scm, windows_setup, monkeypatch, capsys
):
    """#4052: the old start said "up" after setup had looked, ended, and the next one only runs."""
    assert run(env, *windows_setup) == 0
    old = windows_scm.start

    def command(args, **options):
        if "Start-Service" in args[-1]:
            windows_scm.tell("up")
            windows_scm.speaks = False
            windows_scm.begin()
        return windows_scm.run(args, **options)

    monkeypatch.setattr(subprocess, "run", command)
    _short_waits(monkeypatch)
    capsys.readouterr()
    assert run(env, *windows_setup) == 1
    assert json.loads(_report().read_text())["start"] == old != windows_scm.start
    assert "did not load the model" in _nothing_is_set_up(env, windows_scm, capsys)


@pytest.mark.parametrize("last", ["up", "stopped"])
def test_setup_waits_for_the_next_start_whatever_the_ended_one_said_last(
    env, windows_scm, windows_setup, monkeypatch, last
):
    """#4052: "stopped" of the old one ends the wait as little as "up" of it does."""
    assert run(env, *windows_setup) == 0
    slept = []

    def command(args, **options):
        if "Start-Service" in args[-1]:
            windows_scm.tell(last)
            windows_scm.speaks = False
            windows_scm.begin()
        return windows_scm.run(args, **options)

    def sleep(_):
        slept.append(AdvisorState.read(env.root).installed)
        windows_scm.tell("loaded" if len(slept) == 2 else "loading")

    monkeypatch.setattr(subprocess, "run", command)
    monkeypatch.setattr(windows_stage_load, "sleep", sleep)
    assert run(env, *windows_setup) == 0
    assert slept == [False, False] and AdvisorState.read(env.root).installed


def test_a_windows_stage_that_goes_on_serving_is_proved_by_its_own_report(
    env, windows_scm, windows_setup, monkeypatch
):
    """Nothing changed, so the same start runs on, and setup has nothing to wait for."""
    assert run(env, *windows_setup) == 0
    old, slept = windows_scm.start, []
    monkeypatch.setattr(windows_stage_load, "sleep", slept.append)
    assert run(env, *windows_setup) == 0
    assert windows_scm.start == old and slept == [] and AdvisorState.read(env.root).installed


def test_windows_status_says_that_it_runs_to_who_may_not_see_when_it_started(
    env, windows_scm, windows_setup, monkeypatch, capsys
):
    """#4052: the system refuses the time of the start; that is no reason to call the service gone."""
    assert run(env, *windows_setup) == 0
    asked = []

    def command(args, **options):
        done = windows_scm.run(args, **options)
        if "Win32_Service" in args[-1]:
            asked.append(args[-1])
            done.stdout = done.stdout.split(" ")[0] + " -\r\n"
        return done

    monkeypatch.setattr(subprocess, "run", command)
    capsys.readouterr()
    assert run(env, "status") == 1
    said = capsys.readouterr().out
    assert "Windows service: running." in said and "Stage 0 on this box: not known" in said
    assert asked and all("try {" in script and "catch {" in script for script in asked)


def test_a_windows_stage_that_ends_after_a_good_report_is_not_set_up(
    env, windows_scm, windows_setup, monkeypatch, capsys
):
    """#4052: a service that was killed leaves "up" there, and that is believed for ten seconds."""

    def command(args, **options):
        answer = windows_scm.run(args, **options)
        if "Start-Service" in args[-1]:
            windows_scm.running = False
        return answer

    monkeypatch.setattr(subprocess, "run", command)
    assert run(env, *windows_setup) == 1
    said = _nothing_is_set_up(env, windows_scm, capsys)
    assert "did not load the model" in said  # a report of a start nobody saw run proves nothing


def _short_waits(monkeypatch) -> None:
    monkeypatch.setattr(windows_stage_load, "LOAD_WAIT_S", 0.2)
    monkeypatch.setattr(windows_stage_load, "AWAY_WAIT_S", 0.1)


def test_the_windows_stage_state_and_its_reason_come_from_one_report(
    env, windows_scm, windows_setup, monkeypatch, capsys
):
    """#4052: "down" of one report and the empty reason of the next were taken for a loaded stage."""
    turns = iter([("starting", "")])
    read = Path.read_text

    def renewed(path, *args, **options):
        text = read(path, *args, **options)
        if path == _report() and '"down"' in text and (turn := next(turns, None)):
            path.write_text(windows_scm.report(*turn))
        return text

    real = windows_scm.tell
    monkeypatch.setattr(windows_scm, "tell", lambda *_: real("down", AWAY))
    monkeypatch.setattr(Path, "read_text", renewed)
    _short_waits(monkeypatch)
    assert run(env, *windows_setup) == 1
    assert next(turns, None) is None
    assert "did not load the model" in _nothing_is_set_up(env, windows_scm, capsys)


def _torn(scm) -> str:
    """A shorter report written over a longer one that is not cut yet."""
    old, new = scm.report("down", AWAY), scm.report("loaded")
    return new + old[len(new) :]


NO_REPORTS = {  # a file that proves no load, although it says "loaded"
    "half written": _torn,
    "cut off": lambda scm: scm.report("loaded")[:-9],
    "without its time": lambda scm: scm.report("loaded", at=None),
    "without its reason": lambda scm: scm.report("loaded", why=None),
    "without its program": lambda scm: scm.report("loaded", build=None),
    "without its start": lambda scm: scm.report("loaded", start=None),
    "of another start with the same number": lambda scm: scm.report("loaded", start="4000 1"),
    "old": lambda scm: scm.report("loaded", at=scm.clock - 60_000),
    "of the other half": lambda scm: scm.report("loaded", half=1),
    "of another program": lambda scm: scm.report("loaded", build="0" * 64),
    "of another model": lambda scm: scm.report("loaded", manifest="0" * 64),
    "no object": lambda scm: "[]",
}


@pytest.mark.parametrize("kind", list(NO_REPORTS))
def test_a_windows_report_that_is_not_whole_new_and_this_stages_proves_no_load(
    env, windows_scm, windows_setup, monkeypatch, capsys, kind
):
    """#4052: setup looks again until its time is over, and then says that there was none."""
    monkeypatch.setattr(
        windows_scm, "tell", lambda *_: _report().write_text(NO_REPORTS[kind](windows_scm))
    )
    _short_waits(monkeypatch)
    assert run(env, *windows_setup) == 1
    said = _nothing_is_set_up(env, windows_scm, capsys)
    assert "did not load the model" in said


def test_a_half_written_windows_report_is_read_again(env, windows_scm, windows_setup, monkeypatch):
    monkeypatch.setattr(windows_scm, "says", "loading")
    texts = [_torn, lambda scm: scm.report("loaded")]
    monkeypatch.setattr(
        windows_stage_load,
        "sleep",
        lambda _: _report().write_text(texts.pop(0)(windows_scm)),
    )
    assert run(env, *windows_setup) == 0 and not texts
    assert AdvisorState.read(env.root).installed


def test_the_report_of_a_windows_stage_that_ended_before_the_start_proves_no_load(
    env, windows_scm, windows_setup, monkeypatch, capsys
):
    """#4052: the stage ran when setup looked, ended, and was started anew over its old report."""
    assert run(env, *windows_setup) == 0
    first = windows_scm.start

    def command(args, **options):
        if "Start-Service" in args[-1]:
            windows_scm.running = False
        return windows_scm.run(args, **options)

    capsys.readouterr()
    monkeypatch.setattr(windows_scm, "tell", lambda *_: None)
    monkeypatch.setattr(subprocess, "run", command)
    _short_waits(monkeypatch)
    assert run(env, *windows_setup) == 1
    assert windows_scm.start != first
    assert "did not load the model" in _nothing_is_set_up(env, windows_scm, capsys)


def test_the_node_writes_every_field_of_the_report_that_setup_reads():
    source = Path(__file__).parents[1] / "ragon-rs/supervisor/src/advisor_stage.rs"
    if not source.is_file():
        pytest.skip("a release has no sources")
    tell = source.read_text("utf-8").split("fn tell(")[1].split("to_json()")[0]
    for name in ("half", "state", "why", "build", "manifest", "split", "start", "at"):
        assert f'"{name}"' in tell
    # Written front to back over the old text: a new start is never read before an old state.
    assert tell.index('"state"') < tell.index('"start"')


def test_the_node_says_in_these_words_that_the_peer_is_away():
    """Setup tells by them that stage 0 has not started its engine yet."""
    source = Path(__file__).parents[1] / "ragon-rs/supervisor/src/advisor_stage.rs"
    if not source.is_file():
        pytest.skip("a release has no sources")
    assert f'"{{}} {windows_stage_load.AWAY}"' in source.read_text("utf-8")


@pytest.mark.skipif(sys.platform != "win32", reason="only Windows can hold a folder in its place")
@pytest.mark.parametrize("step", ["create", "SetNamedSecurityInfoW"])
def test_windows_refuses_to_exchange_the_folder_while_the_account_gets_it(
    env, windows_scm, windows_setup, tmp_path, monkeypatch, step
):
    """#4052: the tools take a path, so the folder may not leave it while they run."""
    model, refused = env.root / "model", []

    def observe(args):
        if _is_step(env, step, args):
            for folder in (model, env.root):
                with pytest.raises(PermissionError):
                    folder.rename(tmp_path / "moved")
                refused.append(folder)

    windows_scm.observe = observe
    assert run(env, *windows_setup) == 0
    assert refused == [model, env.root] and windows_scm.grants == {str(model.resolve())}


# ---- whose stage is registered or runs here (tracker #603) ------------------------------------

OLD_FIELDS = ("installed", "half", "peer", "link", "previous_target")
PEER_TAG = NodeServe.key_tag("ssh-ed25519 AAAApeer")
FINISH = "run `ragon-admin advisor remove` on this node"


def _let_in(*keys: str) -> Path:
    """Lets the paired `keys` in on this box; returns its authorized_keys."""
    auth = NodeServe.authorized_keys()
    auth.parent.mkdir(parents=True, exist_ok=True)
    lines = [
        NodePairing.authorized_line(key, f"{SERVE_JOB} {NodeServe.key_tag(key)}") for key in keys
    ]
    auth.write_text("\n".join(lines) + "\n")
    return auth


def _as_the_last_release_wrote_it(root: Path) -> None:
    """Its record had five fields, and it kept no key of the peer."""
    path = root / "state.json"
    data = json.loads(path.read_text())
    path.write_text(json.dumps({name: data[name] for name in OLD_FIELDS}))
    (root / "link.peers").unlink()


@pytest.fixture
def other_profile(env, windows_pair, windows_setup, tmp_path):
    """The service was removed from another profile and set up from there with another node."""
    env.root = tmp_path / "Other Profile"
    env.peer_id = lambda peer: "b" * 32
    assert run(env, "remove") == 0
    setup = ("setup", "--half", "1", "--peer", "second-peer")
    assert run(env, *setup) == 0 and run(env, "status") == 0
    env.root = Path.home() / STATE_REL
    return env.windows_service.configuration()


@pytest.mark.parametrize("command", ["status", "start", "stop", "restart"])
def test_another_profiles_windows_stage_is_neither_reported_nor_controlled(
    env, windows_scm, other_profile, command, capsys
):
    windows_scm.commands.clear()
    capsys.readouterr()
    assert run(env, command) == 1
    out = capsys.readouterr().out
    assert "was set up from another profile, so it was left as it is" in out
    assert "peer stage-peer" not in out and out.count("\n") == 1
    assert windows_scm.running and env.windows_service.configuration() == other_profile
    assert not any("-Service -InputObject" in argv[-1] for argv in windows_scm.commands)


@pytest.mark.parametrize("request_line", ["outgoing", "unpair"])
def test_a_removal_leaves_another_profiles_windows_stage(
    env, windows_scm, other_profile, request_line, monkeypatch, capsys
):
    auth = _let_in("ssh-ed25519 AAAApeer")
    if request_line == "outgoing":
        monkeypatch.setattr(
            NodePairing, "run", lambda *a, **k: subprocess.CompletedProcess([], 0, "", "")
        )
        assert NodePairing.remove("stage-peer")
        assert not NodePairing.record_path("a" * 32).exists()
    else:
        assert NodeServe.serve(request_line, PEER_TAG) == 0
        assert PEER_TAG not in auth.read_text()
    assert "is another profile's and was left as it is" in capsys.readouterr().err
    assert windows_scm.running and env.windows_service.configuration() == other_profile
    assert AdvisorState.read(env.root) == AdvisorState()


def _wipe(monkeypatch, tag: str) -> tuple[int, list[str]]:
    """Asks for a wipe with a valid token; returns the answer and what would have been deleted."""
    token, wiped = NodeServe.issue_wipe_token(tag), []
    monkeypatch.setattr(sys, "stdin", io.StringIO(token + "\n"))
    monkeypatch.setattr(
        NodeRemove, "wipe_here", lambda keep=(): bool(keep and wiped.append("data")) or True
    )
    answer = NodeServe.serve("wipe", tag)
    assert NodeServe.consume_wipe_token(tag, token, spend=False) == (answer != 0)
    return answer, wiped


def test_a_wipe_refuses_while_another_setups_stage_is_registered(
    env, windows_scm, other_profile, monkeypatch, capsys
):
    """Two profiles may share the model's folder, and the wipe deletes it."""
    auth = _let_in("ssh-ed25519 AAAApeer")
    assert _wipe(monkeypatch, PEER_TAG) == (1, [])
    assert "run `ragon-admin advisor remove` on this node first" in "".join(capsys.readouterr())
    assert windows_scm.running and PEER_TAG in auth.read_text()


NO_PROOF = {
    "older setup": lambda env, scm: setattr(scm, "name", "Ragon Advisor stage"),
    "no display name": lambda env, scm: setattr(scm, "name", ""),
    "damaged id": lambda env, scm: setattr(scm, "name", scm.name[:-1]),
    "more than the id": lambda env, scm: setattr(scm, "name", scm.name + " 2"),
    "a space before": lambda env, scm: setattr(scm, "name", " " + scm.name),
    "a space after": lambda env, scm: setattr(scm, "name", scm.name + " "),
    "a line after": lambda env, scm: setattr(scm, "name", scm.name + "\n"),
    "no record": lambda env, scm: (env.root / "state.json").unlink(),
    "damaged record": lambda env, scm: (env.root / "state.json").write_text("{"),
    "older record": lambda env, scm: _as_the_last_release_wrote_it(env.root),
}


@pytest.mark.usefixtures("windows_pair")
@pytest.mark.parametrize("missing", NO_PROOF)
def test_without_proof_no_command_acts_on_the_stage_or_ends_a_pairing(
    env, windows_scm, ask, missing, monkeypatch, capsys
):
    """Half, peer, folder and program are all this profile's own; they prove nothing."""
    NO_PROOF[missing](env, windows_scm)
    NodePairing._save({"name": "bystander", "node": "b" * 32, "old_way": False})
    auth = _let_in("ssh-ed25519 AAAApeer")
    asked = []
    monkeypatch.setattr(NodePairing, "run", lambda *a, **k: asked.append(a))
    for command in ("status", "start", "stop", "restart", "setup"):
        assert not ask(command)
        assert "has no matching record in this profile" in capsys.readouterr().out
    for name in ("stage-peer", "bystander"):
        assert not NodePairing.remove(name)
        assert "run `ragon-admin advisor remove` on this node" in capsys.readouterr().out
    assert NodeServe.serve("unpair", PEER_TAG) == 1
    assert _wipe(monkeypatch, PEER_TAG) == (1, [])
    assert asked == [] and windows_scm.running and PEER_TAG in auth.read_text()
    assert len(NodePairing.paired()) == 2
    assert run(env, "remove") == 0
    assert NodeServe.serve("unpair", PEER_TAG) == 0
    peer = {"name": "stage-peer", "node": "a" * 32, "old_way": False}
    assert NodePairing.forget(peer, ask_node=False) == ""


def test_the_name_of_a_removed_peer_does_not_pass_its_stage_on(env, windows_scm, windows_pair):
    """Another node took the name that the setup was given; only the recorded id counts."""
    NodePairing._save({**windows_pair, "name": "new name"})
    other = {"name": "stage-peer", "node": "b" * 32, "old_way": False}
    NodePairing._save(other)
    assert NodePairing.forget(other, ask_node=False) == ""
    assert run(env, "status") == 0
    assert NodePairing.forget({**windows_pair, "name": "new name"}, ask_node=False) == ""
    assert windows_scm.image is None


def test_a_repeated_setup_keeps_its_id_and_refuses_another_node_of_the_same_name(
    env, windows_scm, windows_pair, windows_setup, capsys
):
    name = windows_scm.name
    assert run(env, *windows_setup) == 0 and windows_scm.name == name
    before = _contents(env.root)
    env.peer_id = lambda peer: "b" * 32
    capsys.readouterr()
    assert run(env, *windows_setup) == 1
    assert "Remove the current Advisor stage before changing" in capsys.readouterr().out
    assert _contents(env.root) == before and windows_scm.running


def test_profiles_that_share_the_model_folder_do_not_share_the_stage(
    env, windows_scm, windows_pair, windows_setup, tmp_path
):
    """Every registered field is equal: half, peer's name, model folder and program."""
    first, second = env.root, tmp_path / "Second Profile"
    image = windows_scm.image
    second.mkdir()
    (second / "model").symlink_to(first / "model", target_is_directory=True)
    env.root = second
    assert run(env, "remove") == 0 and run(env, *windows_setup) == 0
    assert windows_scm.image == image
    env.root = first
    assert run(env, "status") == 1 and run(env, "stop") == 1
    assert NodePairing.forget(windows_pair, ask_node=False) == ""
    env.root = second
    assert run(env, "status") == 0


@pytest.mark.parametrize("changes", [1, 2])
def test_status_does_not_join_two_registrations(
    env, windows_scm, windows_setup, changes, monkeypatch, capsys
):
    """The id was read of one service and its health of the next."""
    assert run(env, *windows_setup) == 0
    running_start, left = WindowsServiceManager.running_start, [changes]

    def replaced(manager):
        if left[0]:
            left[0] -= 1
            windows_scm.name = "Ragon Advisor stage " + str(left[0]) * 32
            if changes == 2:  # this profile's again, and yet another one
                state = AdvisorState.read(env.root)
                state.setup_id = str(left[0]) * 32
                state.write(env.root)
        return running_start(manager)

    monkeypatch.setattr(WindowsServiceManager, "running_start", replaced)
    capsys.readouterr()
    assert run(env, "status") == 1
    out = capsys.readouterr().out
    assert left == [0] and "Windows service" not in out
    assert ("replaced meanwhile" if changes == 2 else "from another profile") in out


CONTENDER = """
import sys, time
from pathlib import Path
from dreamference.advisor.link_authorization import LinkAuthorization
from dreamference.advisor.windows_service_manager import WindowsServiceManager
WindowsServiceManager.machine_folder = staticmethod(lambda: Path(sys.argv[2]))
with LinkAuthorization.lock(Path(sys.argv[1]), installing=True):
    print("held", flush=True)
    sys.stdin.readline()
"""


@pytest.fixture
def ask(env, windows_setup, monkeypatch):
    """Runs one of the commands that change the stage; returns whether it succeeded."""

    def ask(command: str) -> bool:
        if command == "forget":
            return NodePairing.remove("stage-peer")
        if command == "unpair":
            return NodeServe.serve("unpair", PEER_TAG) == 0
        if command == "leave":
            return _leave(monkeypatch) == 0
        if command == "wipe":
            return _wipe(monkeypatch, PEER_TAG) == (0, ["data"])
        return run(env, *(windows_setup if command == "setup" else (command,))) == 0

    return ask


@pytest.fixture
def box_is_held(windows_pair, windows_scm, tmp_path, monkeypatch):
    """A process of another profile holds the box until the returned function is called."""
    monkeypatch.setattr(link_authorization, "BOX_WAIT_S", 0.2)
    monkeypatch.setattr(NodePairing, "run", lambda *a, **k: pytest.fail("asked the other box"))
    machine = WindowsServiceManager.machine_folder()
    monkeypatch.setattr(subprocess, "run", REAL_RUN)
    other = subprocess.Popen(
        [sys.executable, "-c", CONTENDER, str(tmp_path / "Other Profile"), str(machine)],
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
        text=True,
        cwd=Path(__file__).parent.parent,
    )
    assert other.stdout.readline() == "held\n"
    monkeypatch.setattr(subprocess, "run", windows_scm.run)

    def release() -> None:
        if other.poll() is None:
            other.communicate("\n", timeout=30)

    yield release
    release()


@pytest.mark.parametrize(
    "command", ["start", "stop", "restart", "remove", "setup", "forget", "unpair", "leave", "wipe"]
)
def test_a_change_from_another_profile_keeps_every_command_out(
    env, windows_scm, box_is_held, ask, command, capsys
):
    """Nothing is compared or changed while another process holds the box."""
    auth = _let_in("ssh-ed25519 AAAApeer")
    before, name = _contents(env.root), windows_scm.name
    capsys.readouterr()
    assert not ask(command)
    assert "Another command is changing the Advisor stage" in "".join(capsys.readouterr())
    assert (_contents(env.root), windows_scm.name) == (before, name) and windows_scm.running
    assert PEER_TAG in auth.read_text() and NodePairing.record_path("a" * 32).exists()
    assert run(env, "status") == 0  # reads only, and waits for nobody
    box_is_held()
    assert run(env, "restart") == 0


def _replace(env, windows_setup, root: Path) -> None:
    """Another profile removes the stage of this box and sets up its own."""
    first, env.root = env.root, root
    assert run(env, "remove") == 0 and run(env, *windows_setup) == 0
    env.root = first


def test_a_stage_that_replaced_the_stopped_one_is_not_deregistered(
    env, windows_scm, windows_pair, windows_setup, tmp_path, monkeypatch
):
    """The id is read again right before the deletion; an administrator needs no lock for theirs."""
    stop, stopped = OwnStage.stop, []

    def replaced(stage):
        ran = stop(stage)
        stopped.append(1)
        if len(stopped) == 2:  # once before the node is asked, once before the deletion
            _replace(env, windows_setup, tmp_path / "Second Profile")
        return ran

    monkeypatch.setattr(OwnStage, "stop", replaced)
    assert NodePairing.forget(windows_pair, ask_node=False) == ""
    assert len(stopped) == 2 and windows_scm.running
    env.root = tmp_path / "Second Profile"
    assert run(env, "status") == 0


def test_setup_leaves_a_stage_that_another_profile_registers_during_the_download(
    env, windows_scm, windows_setup, tmp_path, monkeypatch, capsys
):
    fetch, fetched = AdvisorService._fetch, []

    def overtaken(service, *arguments):
        if not fetched:
            fetched.append(1)
            _replace(env, windows_setup, tmp_path / "Second Profile")
        return fetch(service, *arguments)

    monkeypatch.setattr(AdvisorService, "_fetch", overtaken)
    assert run(env, *windows_setup) == 1
    assert "The registered Windows Advisor stage" in capsys.readouterr().out
    env.root = tmp_path / "Second Profile"
    assert run(env, "status") == 0


def test_remove_leaves_a_stage_that_another_profile_registers_meanwhile(
    env, windows_scm, windows_setup, tmp_path, monkeypatch
):
    """None was registered when it asked, so it took no lock of the box."""
    exists, asked = WindowsServiceManager.exists, []
    first, second = env.root, tmp_path / "Second Profile"

    def registered_after_the_first_look(manager):
        if asked:
            return exists(manager)
        asked.append(1)
        env.root = second
        assert run(env, *windows_setup) == 0
        env.root = first
        return False

    monkeypatch.setattr(WindowsServiceManager, "exists", registered_after_the_first_look)
    assert run(env, "remove") == 0
    env.root = second
    assert run(env, "status") == 0


@pytest.mark.parametrize("registered", [False, True])
def test_a_user_who_is_no_administrator_is_refused_only_while_a_stage_is_registered(
    env, windows_scm, windows_pair, registered, monkeypatch, capsys
):
    env.windows_pair_enabled = False
    if not registered:
        assert run(env, "remove") == 0

    def denied():
        raise PermissionError("access is denied")

    monkeypatch.setattr(WindowsServiceManager, "machine_folder", staticmethod(denied))
    lock = WindowsServiceManager.machine_path() / link_authorization.BOX_LOCK_NAME
    lock.chmod(0)  # nor is the file in it theirs to open
    asked = []
    monkeypatch.setattr(
        NodePairing,
        "run",
        lambda *a, **k: asked.append(a) or subprocess.CompletedProcess([], 0, "", ""),
    )
    auth = _let_in("ssh-ed25519 AAAApeer")
    capsys.readouterr()
    assert NodePairing.remove("stage-peer") == (not registered)
    assert NodeServe.serve("unpair", PEER_TAG) == int(registered)
    said = capsys.readouterr()
    assert ("as an administrator" in said.out) == registered == ("as an administrator" in said.err)
    assert len(asked) == (not registered) and (PEER_TAG in auth.read_text()) == registered
    assert windows_scm.running == registered
    assert run(env, "status") == (0 if registered else 3)


@pytest.mark.parametrize(
    "names", [("stage-peer",), ("renamed since",), ("stage-peer", "stage-peer")]
)
def test_an_older_setup_whose_peer_is_not_one_paired_node_keeps_the_pairing(
    env, windows_scm, windows_pair, names, monkeypatch, capsys
):
    """The name is all that the older record has, and a name proves nothing."""
    _as_the_last_release_wrote_it(env.root)
    for name, node in zip(names, ("a" * 32, "b" * 32), strict=False):
        NodePairing._save({"name": name, "node": node, "old_way": False})
    asked = []
    monkeypatch.setattr(
        NodePairing,
        "run",
        lambda *a, **k: asked.append(a) or subprocess.CompletedProcess([], 0, "", ""),
    )
    assert not NodePairing.remove("a" * 32)
    out = capsys.readouterr().out
    assert "ragon-admin advisor remove" in out and out.count("\n") == 1
    assert windows_scm.running and NodePairing.record_path("a" * 32).exists()
    assert asked == []  # so the other node keeps the pairing too
    assert run(env, "remove") == 0  # what the sentence says
    assert NodePairing.remove("a" * 32) and len(asked) == 1


def test_an_incoming_unpair_of_an_older_setup_tells_how_to_finish(
    env, windows_scm, windows_pair, monkeypatch, capsys
):
    """No key of the peer was kept, so nothing ties the asking key to the stage's peer."""
    _as_the_last_release_wrote_it(env.root)
    auth = _let_in("ssh-ed25519 AAAApeer")
    assert NodeServe.unauthorize(f"probe-{PEER_TAG}") is False  # a pairing in progress goes on
    NodeServe.issue_wipe_token(PEER_TAG)
    before = _contents(Path.home())
    assert not NodeServe.revoke_push(PEER_TAG)
    assert _contents(Path.home()) == before
    capsys.readouterr()
    assert NodeServe.serve("unpair", PEER_TAG) == 1
    said = capsys.readouterr().err
    assert "run `ragon-admin advisor remove` on this node, then unpair again" in said
    assert "retry" not in said and said.count("\n") == 1
    assert windows_scm.running and PEER_TAG in auth.read_text()
    # The person sits at the other box: its unpair shows them the sentence.
    monkeypatch.setattr(
        NodePairing, "run", lambda *a, **k: subprocess.CompletedProcess([], 1, "", said)
    )
    far = {"name": "stage box", "node": "c" * 32, "old_way": False}
    NodePairing._save(far)
    capsys.readouterr()
    (env.root / "state.json").rename(env.root / "kept")
    image, windows_scm.image = windows_scm.image, None  # the other box has no stage of its own
    assert not NodePairing.remove("stage box")
    assert said.strip() in capsys.readouterr().out
    windows_scm.image = image
    (env.root / "kept").rename(env.root / "state.json")
    assert run(env, "remove") == 0
    assert NodeServe.serve("unpair", PEER_TAG) == 0
    assert PEER_TAG not in auth.read_text()


def test_a_wipe_stops_this_profiles_stage_whichever_node_asks(
    env, windows_scm, windows_pair, monkeypatch
):
    """The wipe deletes the record and the model, so nothing could find the stage afterwards."""
    key = "ssh-ed25519 AAAAother"
    _let_in("ssh-ed25519 AAAApeer", key)
    (env.root / "link.peers").unlink()  # nor does it need to know the peer
    assert _wipe(monkeypatch, NodeServe.key_tag(key)) == (0, ["data"])
    assert windows_scm.image is None


@pytest.fixture
def cluster(env, windows_pair, monkeypatch):
    """This box is the primary of a cluster; returns what a removal revoked or told the node."""
    done = []
    monkeypatch.setattr(NodeCertificate, "is_primary", lambda: True)
    monkeypatch.setattr(NodeCertificate, "revoke", lambda node: done.append("certificate"))
    monkeypatch.setattr(NodeRemove, "_revoke", lambda node, store: (done.append("keys") or [], []))
    monkeypatch.setattr(NodeRemove, "_spread", lambda removal: [])
    monkeypatch.setattr(NodeRemove, "_confirm_wipe", lambda *a: done.append(_where("wipe")))
    monkeypatch.setattr(
        RemovedNodes, "tell", lambda removal: done.append(_where("told")) or (True, "")
    )
    return done


def test_a_primary_stops_the_stage_of_the_node_it_removes(env, windows_scm, cluster):
    """The node leaves the cluster on a path of its own, which does not go through `forget`."""
    NodePairing._save({"name": "bystander", "node": "b" * 32, "old_way": False})
    assert NodeRemove.remove("bystander", None)["removed"]
    assert windows_scm.running and AdvisorState.read(env.root).peer == "stage-peer"
    assert NodeRemove.remove("stage-peer", None)["removed"]
    assert windows_scm.image is None and not windows_scm.running
    assert AdvisorState.read(env.root) == AdvisorState()
    assert not NodePairing.record_path("a" * 32).exists()


def test_a_primary_leaves_another_profiles_stage(env, windows_scm, cluster, other_profile, capsys):
    assert NodeRemove.remove("stage-peer", None)["removed"]
    assert "is another profile's and was left as it is" in capsys.readouterr().err
    assert windows_scm.running and env.windows_service.configuration() == other_profile


@pytest.mark.parametrize("wipe", [False, True])
def test_a_primary_revokes_nothing_while_it_is_not_known_whose_stage_runs(
    env, windows_scm, cluster, wipe
):
    _as_the_last_release_wrote_it(env.root)
    NodePairing._save({"name": "renamed since", "node": "a" * 32, "old_way": False})
    result = NodeRemove.remove("renamed since", None, wipe=wipe)
    assert not result["removed"] and "ragon-admin advisor remove" in result["message"]
    assert cluster == [] and RemovedNodes.all() == []
    assert windows_scm.running and NodePairing.record_path("a" * 32).exists()
    assert run(env, "remove") == 0
    assert NodeRemove.remove("renamed since", None, wipe=wipe)["removed"]


def test_a_primary_whose_stage_does_not_stop_keeps_the_pairing_for_a_retry(
    env, windows_scm, cluster, monkeypatch
):
    def refuse(*arguments):
        raise RuntimeError("busy")

    with monkeypatch.context() as stuck:
        stuck.setattr(WindowsServiceManager, "uninstall", refuse)
        result = NodeRemove.remove("stage-peer", None)
    assert not result["removed"] and "retry removal" in result["message"]
    assert "told" not in cluster and NodePairing.record_path("a" * 32).exists()
    assert NodeRemove.remove("stage-peer", None)["removed"]
    assert not windows_scm.running and cluster[-1] == "told"


def _leave(monkeypatch) -> int:
    """This node's primary, whose request is signed, removes it from the cluster."""
    monkeypatch.setattr(NodeLeave, "_check", lambda sent, pin: None)
    monkeypatch.setattr(sys, "stdin", io.StringIO("{}\n"))
    return NodeServe.serve("cluster-leave", PEER_TAG)


def test_a_node_that_leaves_its_cluster_stops_its_own_stage(
    env, windows_scm, windows_pair, monkeypatch, capsys
):
    auth = _let_in("ssh-ed25519 AAAApeer")

    def refuse(*arguments):
        raise RuntimeError("busy")

    with monkeypatch.context() as stuck:
        stuck.setattr(WindowsServiceManager, "uninstall", refuse)
        assert _leave(stuck) == 1
    assert "Could not stop the advisor stage: busy" in capsys.readouterr().err
    assert windows_scm.image is not None and PEER_TAG in auth.read_text()
    assert not windows_scm.running
    assert _leave(monkeypatch) == 0
    assert windows_scm.image is None and PEER_TAG not in auth.read_text()


def test_a_node_that_leaves_its_cluster_says_whose_model_access_stays(
    env, windows_scm, windows_pair, monkeypatch, capsys
):
    model = str((env.root / "model").resolve())
    windows_scm.access[model].append(windows_scm.READS)  # somebody else's
    assert windows_scm.grants
    assert _leave(monkeypatch) == 0
    assert windows_scm.access[model] == [windows_scm.READS]
    said = capsys.readouterr().err
    assert STAYS in said and model in said


@pytest.fixture
def member(windows_pair, monkeypatch):
    """This node belongs to the cluster of its paired primary; returns what it still holds of it."""
    auth = _let_in("ssh-ed25519 AAAApeer")
    token = NodeServe.issue_wipe_token(PEER_TAG)
    NodeSettings.set_pinned_primary(windows_pair["node"])
    NodeSettings.set_pairing("the pairing")
    monkeypatch.setattr(AccountsMigrate, "advertise", lambda: None)
    monkeypatch.setattr(AccountsMigrate, "follow_role", lambda: None)
    files = NodeLeave.files(windows_pair["node"])
    for path in files:
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text("a secret")
    with NodeAdminRuntime.pin_lock() as pin:
        pin.write_text("-----BEGIN PUBLIC KEY-----\n")

    def held() -> dict[str, bool]:
        return {
            "key": PEER_TAG in auth.read_text(),
            "wipe token": NodeServe.consume_wipe_token(PEER_TAG, token, spend=False),
            "pin": pin.exists(),
            "pairing id": NodeSettings.pairing() == "the pairing",
            **{path.name: path.exists() for path in files},
        }

    assert all(held().values())
    return held


@pytest.mark.parametrize("request_line", ["cluster-leave", "revoke-push", "unpair", "certificate"])
def test_a_stage_that_does_not_stop_leaves_all_that_a_repeat_needs(
    env, windows_scm, member, request_line, monkeypatch, capsys
):
    monkeypatch.setattr(NodeCertificateReceiver, "_authorised", lambda sent: ("", ""))

    def ask() -> bool:
        if request_line == "cluster-leave":
            return _leave(monkeypatch) == 0
        if request_line == "revoke-push":
            return NodeServe.revoke_push(PEER_TAG)
        monkeypatch.setattr(sys, "stdin", io.StringIO("{}\n"))
        operation = "certificate-install" if request_line == "certificate" else request_line
        return NodeServe.serve(operation, PEER_TAG) == 0

    record = _contents(env.root)
    windows_scm.fail = "Stop-Service"
    assert not ask()
    assert "Could not stop the advisor stage" in capsys.readouterr().err
    assert all(member().values()), member()
    assert windows_scm.running and _contents(env.root) == record
    windows_scm.fail = None
    assert ask()
    assert not windows_scm.running
    gone = {name for name, here in member().items() if not here}
    if request_line == "certificate":  # it ends no pairing: the setup and the key stay
        assert "node.pem" in gone and "key" not in gone and windows_scm.image is not None
        return
    assert "key" in gone and windows_scm.image is None
    if request_line != "unpair":
        assert "wipe token" in gone
    if request_line == "cluster-leave":
        assert gone == set(member())


def test_an_end_that_fails_halfway_says_how_to_finish_it(
    env, windows_scm, member, monkeypatch, capsys
):
    unlink = Path.unlink

    def refused(path, missing_ok=False):
        if path.name == "link.peers":
            raise OSError("in use")
        unlink(path, missing_ok=missing_ok)

    with monkeypatch.context() as context:
        context.setattr(Path, "unlink", refused)
        assert NodeServe.serve("unpair", PEER_TAG) == 1
    assert windows_scm.image is None and member()["key"]
    assert FINISH in capsys.readouterr().err
    left = _contents(env.root)
    assert NodeServe.serve("unpair", PEER_TAG) == 0  # the pairing goes, and leaves it alone
    assert not member()["key"] and _contents(env.root) == left
    assert FINISH in capsys.readouterr().err
    assert run(env, "remove") == 0 and not (env.root / "link.peers").exists()


def test_a_primary_stops_its_stage_before_it_revokes_anything(env, windows_scm, cluster):
    windows_scm.fail = "Stop-Service"
    result = NodeRemove.remove("stage-peer", None)
    assert not result["removed"] and "Could not stop the advisor stage" in result["message"]
    assert cluster == [] and RemovedNodes.all() == [] and windows_scm.running
    windows_scm.fail = None
    assert NodeRemove.remove("stage-peer", None)["removed"]
    assert cluster == ["certificate", "keys", "told"] and windows_scm.image is None


def test_a_node_that_cannot_tell_whose_stage_runs_stays_in_its_cluster(
    env, windows_scm, windows_pair, monkeypatch, capsys
):
    _as_the_last_release_wrote_it(env.root)
    auth = _let_in("ssh-ed25519 AAAApeer")
    secret = NodeLeave.files("")[0]
    secret.parent.mkdir(parents=True, exist_ok=True)
    secret.write_text("a key")
    with NodeAdminRuntime.pin_lock() as pin:
        pin.write_text("-----BEGIN PUBLIC KEY-----\n")
    before = auth.read_bytes()
    capsys.readouterr()
    assert _leave(monkeypatch) == 1
    said = capsys.readouterr().err
    assert "run `ragon-admin advisor remove` on it" in said and len(said) < MAX_REASON
    assert secret.exists() and pin.exists() and auth.read_bytes() == before
    assert windows_scm.running


@pytest.mark.parametrize("program", [HOST, ENGINE])
def test_windows_setup_refuses_a_node_without_the_program_before_it_writes_or_fetches(
    env, windows_scm, windows_setup, tmp_path, program, capsys
):
    assert run(env, *windows_setup) == 0
    windows_scm.image, windows_scm.running = None, False  # deleted outside Ragon
    _node_program(program).unlink()
    env.source.served.clear()
    before = _contents(tmp_path)
    setup = ("setup", "--half", "1", "--peer", "second-peer")
    assert run(env, *setup) == 1
    assert f"{Path(program).name}, which the native Ragon node" in capsys.readouterr().out
    assert _contents(tmp_path) == before and env.source.served == []


def _contents(folder: Path) -> dict[Path, bytes]:
    return {path: _read(path) for path in folder.rglob("*") if path.is_file()}


def _read(path: Path) -> bytes:
    """The file's bytes, also of an empty lock file that is held.

    A lock is mandatory on Windows: nothing else reads the file while it is held, though its size
    can still be asked. Only of an empty one does the size tell the content, so any other is an error.
    """
    try:
        return path.read_bytes()
    except PermissionError:
        if sys.platform != "win32" or path.suffix != ".lock" or path.stat().st_size:
            raise
        return b""


# ---- one interval for every change, and no other box asked in it (tracker #603) ---------------


def _taken(path: Path) -> bool:
    """Whether anybody holds this lock, any thread of this process included."""
    if not path.is_file():
        return False
    with path.open("a+b") as handle:
        try:
            FileLock.lock(handle, wait=False)
        except BlockingIOError:
            return True
        FileLock.unlock(handle)
    return False


class Watch:
    """Notes each request to another box and each local deletion, and whether a lock was held."""

    token = ""  # lets the peer wipe this node

    def __init__(self, env, monkeypatch, scm=None) -> None:
        self.env, self.scm = env, scm
        self.asked: list[tuple[str, bool]] = []
        self.deleted: list[tuple[str, bool]] = []
        self.on_ask: Callable[[], None] | None = None
        self.on_delete: Callable[[], None] | None = None
        self.on = False
        env.probe, env.keys = SshLinkProbe(), SshLinkKeys()
        if scm is None:  # a Linux box: it has no service manager, whatever system runs the test
            monkeypatch.setattr(WindowsServiceManager, "here", staticmethod(lambda: False))
        key = NodePairing.key_path()
        key.parent.mkdir(mode=0o700, parents=True, exist_ok=True)
        key.write_text("PRIVATE-OWN")
        key.with_name(f"{key.name}.pub").write_text(f"{OWN_PUBLIC} a comment")
        monkeypatch.setattr(SshLinkProbe, "_connect_s", lambda *_: self._ask("connect") or 0.001)
        monkeypatch.setattr(NodePairing, "_pinned_host_keys", lambda *_: ["ssh-ed25519 AAAAhost"])
        monkeypatch.setattr(SshReply, "read", self._reply)
        monkeypatch.setattr(subprocess, "run", self._run)
        for name in ("open", "manifest"):
            monkeypatch.setattr(env.source, name, self._download(getattr(env.source, name)))
        unlink, rename, rmtree = Path.unlink, Path.replace, shutil.rmtree
        monkeypatch.setattr(
            Path,
            "unlink",
            lambda path, missing_ok=False: self._gone(path) or unlink(path, missing_ok),
        )
        monkeypatch.setattr(
            Path, "replace", lambda path, target: self._rewritten(target) or rename(path, target)
        )
        monkeypatch.setattr(
            shutil, "rmtree", lambda path, **k: self._gone(path) or rmtree(path, **k)
        )

    def held(self) -> bool:
        """With a stage registered, or while its lock is held, only the lock of the box counts."""
        if _taken(WindowsServiceManager.machine_folder() / "stage.lock") if self.scm else False:
            return True
        return not (self.scm and self.scm.image) and _taken(self.env.root / "link.lock")

    def _ask(self, what: str) -> None:
        if self.on:
            locks = {self.env.root / "link.lock", *NodePairing.nodes_dir().glob(".*.lock")}
            locks -= {*NodePairing.nodes_dir().glob(".*.member.lock")}  # held while a node is asked
            self.asked.append((what, self.held() or any(map(_taken, locks))))
            then, self.on_ask = self.on_ask, None
            if then:
                then()

    def _reply(self, argv, *, limit, timeout, keep=False):
        assert argv[0] == "ssh"
        self._ask(argv[-1].split()[0])
        return (0, b"ssh-ed25519 AAAApeer\n") if keep else (limit, b"")

    def _run(self, args, **options):
        if args[0] == "docker":
            return subprocess.CompletedProcess(args, 0, "", "")  # no model server runs
        if args[0] != "ssh":
            return self.scm.run(args, **options)
        self._ask(args[-1].split()[0])
        return subprocess.CompletedProcess(args, 0, "", "")

    def _download(self, real):
        return lambda *arguments: self._ask("download") or real(*arguments)

    def _rewritten(self, target) -> None:
        if Path(target).name in ("authorized_keys", "wipe-tokens", "state.json"):
            self._gone(target)

    def _gone(self, path) -> None:
        path = Path(path)
        ours = path.is_relative_to(Path.home()) or path.is_relative_to(self.env.root)
        if not (self.on and path.exists() and ours) or path.name.endswith((".tmp", ".part")):
            return
        node = "a" * 32
        after = not (self.scm and self.scm.image) and not NodePairing.record_path(node).exists()
        if after and node in path.name:
            return  # what a primary keeps of a removal goes when the node, asked last, has left
        self.deleted.append((path.name, self.held()))
        then, self.on_delete = self.on_delete, None
        if then:
            then()


PEER_RECORD = {
    "name": "stage-peer",
    "node": "a" * 32,
    "user": "u",
    "address": "localhost",
    "address_fixed": True,
    "old_way": False,
}


@pytest.fixture
def watch(env, windows_scm, windows_setup, member, monkeypatch, tmp_path_factory):
    """A Windows box with a stage, whose peer is paired both ways and may be removed by it."""
    # The wipe below is real.
    assert Path.home().is_relative_to(tmp_path_factory.getbasetemp())
    NodePairing._save({**PEER_RECORD, "wipe_token": "token"})
    NodePairing._save({**PEER_RECORD, "name": "bystander", "node": "b" * 32, "old_way": False})
    monkeypatch.setattr(NodeCertificateReceiver, "_authorised", lambda sent: ("", ""))
    monkeypatch.setattr(NodeCertificate, "signed", lambda *_: "signed")
    monkeypatch.setattr(
        NodeCertificate, "ensure", lambda record: NodePairing.run(record, "new-list").stderr
    )
    owners = Path.home() / ".ragon/web/owners"
    owners.mkdir(parents=True)
    (owners / "automation.json").write_text(json.dumps({"node_id": "a" * 32}))
    monkeypatch.setenv("CODEX_HOME", str(Path.home() / ".ragon"))
    monkeypatch.setattr(Watch, "token", NodeServe.issue_wipe_token(PEER_TAG))
    seen = Watch(env, monkeypatch, windows_scm)
    for name in ("revoke_service_key", "revoke_forgejo_client"):
        monkeypatch.setattr(
            NodeRemove, name, lambda *_, what=name: seen.deleted.append((what, seen.held()))
        )
    monkeypatch.setattr(
        NodeCertificate, "revoke", lambda node: seen.deleted.append(("revoke", seen.held()))
    )
    return seen


def _served(monkeypatch, request_line: str, body: str = "{}") -> bool:
    monkeypatch.setattr(sys, "stdin", io.StringIO(body + "\n"))
    return NodeServe.serve(request_line, PEER_TAG) == 0


def _removes(monkeypatch, *, primary: bool, **how: bool) -> bool:
    monkeypatch.setattr(NodeCertificate, "is_primary", lambda: primary)
    return NodeRemove.remove("stage-peer", None, **how)["removed"]


SETUP_ASKS = {"connect", "advisor-probe", "advisor-key", "download"}
# Each path: how it is asked for, what it asks of other boxes, and some of what it deletes here.
ENDS = {
    "node unpair": (lambda m: NodePairing.remove("stage-peer"), {"unpair"}, {"link.peers"}),
    "unpair": (lambda m: _served(m, "unpair"), set(), {"authorized_keys", "link.peers"}),
    "revoke-push": (
        lambda m: NodeServe.revoke_push(PEER_TAG),
        set(),
        {"authorized_keys", "wipe-tokens"},
    ),
    "cluster-leave": (lambda m: _leave(m) == 0, set(), {"node.pem", "authorized_keys"}),
    "certificate": (lambda m: _served(m, "certificate-install"), set(), {"node.pem"}),
    "wipe": (
        lambda m: _served(m, "wipe", Watch.token),
        set(),
        {"authorized_keys", "dreamference"},
    ),
    "primary": (
        lambda m: _removes(m, primary=True),
        {"new-list", "cluster-leave"},
        {"revoke", "revoke_service_key", "automation.json", f"{'a' * 32}.json"},
    ),
    "primary, wipe": (
        lambda m: _removes(m, primary=True, wipe=True),
        {"wipe", "new-list"},
        {"revoke", "revoke_service_key", "automation.json", f"{'a' * 32}.json"},
    ),
    "primary, local only": (
        lambda m: _removes(m, primary=True, local_only=True),
        {"new-list"},
        {"revoke", "revoke_service_key", "automation.json", f"{'a' * 32}.json"},
    ),
    "no primary": (
        lambda m: _removes(m, primary=False),
        {"unpair"},
        {"revoke_service_key", "automation.json", f"{'a' * 32}.json"},
    ),
}


@pytest.mark.parametrize("path", ENDS)
def test_a_removal_deletes_only_under_the_lock_and_asks_only_without_it(watch, path, monkeypatch):
    request, asks, deletes = ENDS[path]
    watch.on = True
    assert request(monkeypatch)
    assert {what for what, _ in watch.asked} == asks
    assert not [what for what, held in watch.asked if held], "asked while the lock was held"
    assert deletes <= {name for name, _ in watch.deleted}
    assert not [name for name, held in watch.deleted if not held], "deleted without the lock"
    assert not watch.scm.running


@pytest.mark.parametrize(
    "path", ["set up", "repair", "start", "stop", "restart", "remove", "remove --purge"]
)
def test_an_advisor_command_changes_only_under_the_lock_and_asks_only_without_it(
    env, watch, windows_setup, path
):
    asks: set[str] = set()
    if path == "set up":
        assert run(env, "remove", "--purge") == 0
    if path in ("set up", "repair"):
        asks = SETUP_ASKS
    watch.on = True
    assert run(env, *(windows_setup if asks else path.split())) == 0
    assert {what for what, _ in watch.asked} == asks
    assert not [what for what, held in watch.asked if held], "asked while the lock was held"
    assert bool(watch.deleted) == (path not in ("start", "stop", "restart"))
    assert not [name for name, held in watch.deleted if not held], "changed without the lock"


def test_a_linux_setup_asks_its_peer_only_without_the_lock(env, monkeypatch):
    _let_in("ssh-ed25519 AAAApeer")  # what tells that this node answers the Advisor
    key = Path.home() / "key"
    key.write_text("key")
    NodePairing._save(PEER_RECORD)
    env.peer_id = lambda peer: "a" * 32
    monkeypatch.setattr(SshLinkKeys, "private_key", lambda self: key)
    seen = Watch(env, monkeypatch)
    seen.on = True
    setup = ("setup", "--half", "0", "--peer", "stage-peer")
    assert run(env, *setup) == 0 and run(env, *setup) == 0
    assert {what for what, _ in seen.asked} == SETUP_ASKS
    assert not [what for what, held in seen.asked if held]
    assert seen.deleted and all(held for _, held in seen.deleted)
    seen.on_ask = lambda: setattr(env, "peer_id", lambda peer: "b" * 32)
    before = _contents(env.root)
    assert run(env, *setup) == 1  # another node has the name since
    assert _contents(env.root) == before


@pytest.mark.parametrize("path", ENDS)
def test_nobody_sets_up_or_starts_a_stage_while_a_removal_deletes(
    env, watch, windows_setup, tmp_path, path, monkeypatch
):
    """While this node deletes, another profile sets up and this profile starts its stage."""
    other = replace(env, root=tmp_path / "Second Profile", probe=FakeProbe(), keys=NoSsh())
    other.source = FakeSource()
    codes: dict[str, int] = {}
    monkeypatch.setattr(link_authorization, "BOX_WAIT_S", 0.2)

    def meanwhile(name: str, target, *argv: str) -> threading.Thread:
        thread = threading.Thread(target=lambda: codes.update({name: run(target, *argv)}))
        thread.start()
        return thread

    threads = []

    def both() -> None:
        threads.append(meanwhile("set up", other, *windows_setup))
        threads.append(meanwhile("start", env, "start"))
        threads[0].join(30)
        threads[1].join(0.5)
        codes["then"] = watch.scm.running

    revoke = NodeCertificate.revoke
    monkeypatch.setattr(NodeCertificate, "revoke", lambda node: (both(), revoke(node)))
    wipe = NodeRemove.wipe_here
    monkeypatch.setattr(
        NodeRemove, "wipe_here", lambda keep=(): (keep and both(), wipe(keep=keep))[1]
    )
    if path != "wipe" and not path.startswith("primary"):
        watch.on_delete = both
    watch.on = True
    assert ENDS[path][0](monkeypatch)
    for thread in threads:
        thread.join(30)
    assert codes["set up"] == 1 and codes["then"] is False
    if path != "certificate":  # that one keeps the setup, which may start again afterwards
        assert watch.scm.image is None and not watch.scm.running
        # This one asks the node after its first deletions. It lets a start in while it asks, and
        # stops that stage before the rest.
        assert path == "no primary" or codes["start"] == 1


class NoSsh:
    """The keys of a pair whose peer is not asked."""

    def own_public(self) -> str:
        return OWN_PUBLIC

    def peer_public(self, peer: str) -> str:
        return "ssh-ed25519 AAAAother"


@pytest.mark.parametrize("registered", [False, True])
@pytest.mark.parametrize("refusal", ["denied", "busy"])
def test_windows_setup_asks_nobody_before_it_may_change_the_stage(
    watch, windows_setup, registered, refusal, monkeypatch, capsys
):
    env = watch.env
    if not registered:
        assert run(env, "remove") == 0

    def denied():
        raise PermissionError("access is denied")

    machine = WindowsServiceManager.machine_folder()
    before = _contents(env.root)
    watch.on = True
    capsys.readouterr()
    with (machine / "stage.lock").open("a+b") as other:
        if refusal == "busy":
            monkeypatch.setattr(link_authorization, "BOX_WAIT_S", 0.2)
            FileLock.lock(other)
        else:
            monkeypatch.setattr(WindowsServiceManager, "machine_folder", staticmethod(denied))
            watch.held = lambda: False
        assert run(env, *windows_setup) == 1
    said = "as an administrator" if refusal == "denied" else "Another command is changing"
    assert said in capsys.readouterr().out
    assert watch.asked == [] and _contents(env.root) == before


@pytest.mark.parametrize("registered", [False, True])
@pytest.mark.parametrize("change", ["unpaired", "another node"])
def test_windows_setup_checks_the_pairing_again_after_the_download(
    env, watch, windows_setup, registered, change, capsys
):
    if not registered:
        assert run(env, "remove") == 0

    def unpaired(peer):
        raise RuntimeError("stage-peer is not paired")

    changed = unpaired if change == "unpaired" else lambda peer: "b" * 32
    watch.on, watch.on_ask = True, lambda: setattr(env, "peer_id", changed)
    before, image = _contents(env.root), watch.scm.image
    assert run(env, *windows_setup) == 1
    assert watch.asked and _contents(env.root) == before and watch.scm.image == image


@pytest.mark.parametrize("path", ["node unpair", "no primary", "primary, wipe"])
def test_a_node_paired_again_while_it_was_asked_keeps_its_new_pairing(
    env, watch, path, monkeypatch, capsys
):
    new = {
        **PEER_RECORD,
        "pairing": "the new one",
        "membership": "the new one",
        "wipe_token": "new",
    }
    watch.on, watch.on_ask = True, lambda: NodePairing._save(new)
    assert not ENDS[path][0](monkeypatch)
    assert json.loads(NodePairing.record_path("a" * 32).read_text()) == new
    assert watch.scm.image is not None and AdvisorState.read(env.root).installed
    if path == "node unpair":
        assert "Could not finish local cleanup for stage-peer" in capsys.readouterr().out


@needs_proc
@pytest.mark.parametrize("registered", [False, True])
def test_a_windows_wipe_holds_no_file_open_that_it_deletes(env, watch, registered, monkeypatch):
    """Windows deletes no open file, and the lock of the profile lies in the wiped folder."""
    if not registered:
        assert run(env, "remove") == 0
    folders = [Path.home() / folder.removeprefix("~/") for folder in DATA_FOLDERS]
    left, wipe = [], NodeRemove.wipe_here

    def wiped(keep=()) -> bool:
        for each in Path("/proc/self/fd").iterdir():
            with contextlib.suppress(OSError):
                target = each.readlink()
                left.extend(target for folder in folders if target.is_relative_to(folder))
        left.extend([] if watch.held() else ["no lock"])
        return wipe(keep=keep)

    monkeypatch.setattr(NodeRemove, "wipe_here", wiped)
    assert ENDS["wipe"][0](monkeypatch)
    assert left == [] and not any(folder.exists() for folder in folders)


def test_a_wipe_that_failed_after_the_stage_ended_can_be_asked_again(watch, monkeypatch):
    """#1317 with #603: the stage is gone at the second request, and the lock is held for both."""
    program = Path.home() / ".local/share/dreamference/venv"
    program.mkdir(parents=True, exist_ok=True)
    monkeypatch.setattr(sys, "prefix", str(program))
    data = Path.home() / ".cache/dreamference/hub"
    data.mkdir(parents=True)
    with monkeypatch.context() as context:
        context.setattr(shutil, "rmtree", lambda *_, **__: None)
        assert not ENDS["wipe"][0](monkeypatch)
    assert watch.scm.image is None and data.is_dir() and program.is_dir()
    assert PEER_TAG in NodeServe.authorized_keys().read_text()
    assert ENDS["wipe"][0](monkeypatch)
    assert PEER_TAG not in NodeServe.authorized_keys().read_text()
    assert not any((Path.home() / each.removeprefix("~/")).exists() for each in DATA_FOLDERS)


def test_removing_an_unrelated_pairing_tells_of_another_profiles_stage(
    env, windows_scm, other_profile, capsys
):
    record = {"name": "unrelated", "node": "c" * 32, "old_way": False}
    NodePairing._save(record)
    capsys.readouterr()
    assert NodePairing.forget(record, ask_node=False) == ""
    assert "is another profile's and was left as it is" in capsys.readouterr().err
    assert windows_scm.running and AdvisorState.read(env.root).peer == "stage-peer"


# ---- what holds until the last step of a removal, and what a cut-off one leaves (tracker #603) --

OTHER_KEY = "ssh-ed25519 AAAAother"
OTHER_TAG = NodeServe.key_tag(OTHER_KEY)
NODE_LOCK = f".{'a' * 32}.lock"
OF_THE_PAIRING = ["node unpair", "no primary", "primary", "primary, wipe", "primary, local only"]
COMMANDS = ["set up", "repair", "start", "stop", "restart", "remove", "remove --purge"]


@pytest.mark.parametrize("path", OF_THE_PAIRING)
def test_a_new_pairing_is_saved_only_after_the_removal_of_the_old_one(
    env, watch, path, monkeypatch
):
    """Else the stage and its link files go, and the check then finds the pairing of somebody new."""
    new = {
        **PEER_RECORD,
        "pairing": "the new one",
        "membership": "the new one",
        "wipe_token": "new",
    }
    end, seen, threads = LinkAuthorization._end, [], []

    def publish_meanwhile(root, removed, recorded, *, wipe):
        thread = threading.Thread(target=lambda: NodePairing.publish(new))
        thread.start()
        thread.join(0.3)
        threads.append(thread)
        seen.append(NodePairing.stored(PEER_RECORD["node"]) == new)
        end(root, removed, recorded, wipe=wipe)

    monkeypatch.setattr(LinkAuthorization, "_end", publish_meanwhile)
    assert ENDS[path][0](monkeypatch)
    for thread in threads:
        thread.join(30)
    assert seen == [False], "a new pairing was saved while the old one's stage ended"
    assert watch.scm.image is None and AdvisorState.read(env.root) == AdvisorState()
    assert NodePairing.stored(PEER_RECORD["node"]) == new


def test_a_detach_holds_the_pairing_when_its_stage_ends(watch, monkeypatch):
    removal, held = NodePairing.stored(PEER_RECORD["node"]), []
    monkeypatch.setattr(RemovedNodes, "_stored", lambda _: removal)
    monkeypatch.setattr(
        LinkAuthorization,
        "_end",
        lambda *_, **__: held.append(_taken(NodePairing.nodes_dir() / NODE_LOCK)),
    )
    RemovedNodes.detach(removal)
    assert held == [True]


def test_a_removal_that_another_pairing_overtook_says_so(watch, monkeypatch):
    """Else it says that another command holds the lock, and is repeated for nothing."""
    removal = NodePairing.stored(PEER_RECORD["node"])
    monkeypatch.setattr(RemovedNodes, "_stored", lambda _: None)
    with pytest.raises(OSError, match="paired again meanwhile"):
        RemovedNodes.detach(removal)
    NodePairing.publish(
        {**PEER_RECORD, "pairing": "the new one", "membership": "the new one", "wipe_token": "new"}
    )
    with pytest.raises(OSError, match="paired again"), NodePairing.stage_stopped(removal):
        pass


@pytest.mark.parametrize("path", [*ENDS, *COMMANDS])
def test_every_path_takes_its_locks_in_the_same_order(env, watch, windows_setup, path, monkeypatch):
    """From the lock of the pin to that of the pairing: two paths never wait for each other."""
    if path == "set up":
        assert run(env, "remove") == 0
    with NodeAdminRuntime.pin_lock() as pin:
        order = [pin.with_suffix(".lock"), NodePairing.nodes_dir() / f".{'a' * 32}.member.lock"]
    order += [NodePairing.known_hosts().with_suffix(".lock")]
    order += [WindowsServiceManager.machine_folder() / "stage.lock"]
    order += [Path.home() / ".ssh" / ".ragon-advisor.lock"]
    order += [env.root / "link.lock", *(NodePairing.nodes_dir() / f".{n * 32}.lock" for n in "ab")]
    lock, unlock, held = FileLock.lock, FileLock.unlock, threading.local()
    wrong, taken = [], []

    def noted(handle, wait=True):
        lock(handle, wait)  # who only looks whether a lock is free is refused here
        name, mine = Path(handle.name), held.__dict__.setdefault("handles", [])
        if name in order:
            taken.append(name.name)
            later = order[order.index(name) + 1 :]
            kept = [Path(each.name) for each in mine if not each.closed]
            wrong.extend((name.name, each.name) for each in kept if each in later)
        mine.append(handle)

    def released(handle):
        unlock(handle)
        held.handles.remove(handle)

    monkeypatch.setattr(FileLock, "unlock", released)
    monkeypatch.setattr(FileLock, "lock", noted)
    if path in ENDS:
        assert ENDS[path][0](monkeypatch)
    else:
        assert run(env, *(windows_setup if path in ("set up", "repair") else path.split())) == 0
    assert {"stage.lock", ".ragon-advisor.lock", "link.lock"} <= set(taken)
    assert (NODE_LOCK in taken) == (path in OF_THE_PAIRING)
    assert wrong == [], "a lock was taken while a later one was held"


@needs_proc
def test_who_waits_for_the_box_has_no_file_of_the_profile_open(env, watch, monkeypatch):
    """The wipe that holds the box deletes that folder, and Windows deletes no open file."""
    monkeypatch.setattr(link_authorization, "BOX_WAIT_S", 0.0)
    take, found = LinkAuthorization._take, []

    def look(handle, wait_s):
        if Path(handle.name).name == "stage.lock":
            found.append([path for path in _open_files() if path.is_relative_to(env.root)])
        take(handle, wait_s)

    monkeypatch.setattr(LinkAuthorization, "_take", staticmethod(look))
    with (WindowsServiceManager.machine_folder() / "stage.lock").open("a+b") as other:
        FileLock.lock(other)
        assert run(env, "start") == 1
    assert found == [[]]


def test_a_stage_registered_while_a_removal_waits_is_changed_only_under_the_lock_of_the_box(
    env, windows_scm, windows_setup, monkeypatch
):
    take = LinkAuthorization._take

    def registered_meanwhile(handle, wait_s):
        if windows_scm.image is None and Path(handle.name).name == "link.lock":
            windows_scm.image, windows_scm.name = r'"C:\stage.exe" --stage 0', "Ragon Advisor stage"
        take(handle, wait_s)

    monkeypatch.setattr(LinkAuthorization, "_take", staticmethod(registered_meanwhile))
    with LinkAuthorization.lock(env.root) as registered_when_asked:
        assert not registered_when_asked and _taken(
            WindowsServiceManager.machine_folder() / "stage.lock"
        )
        assert _taken(env.root / "link.lock")


def test_a_command_waits_for_a_wipe_that_has_deregistered_the_stage(env, windows_scm, monkeypatch):
    monkeypatch.setattr(link_authorization, "BOX_WAIT_S", 0.2)
    with (WindowsServiceManager.machine_folder() / "stage.lock").open("a+b") as wipe:
        FileLock.lock(wipe)  # the wipe holds the box, and no stage is registered any more
        try:
            with pytest.raises(StageStopError), LinkAuthorization.lock(env.root):
                pass
        finally:
            FileLock.unlock(wipe)


@pytest.mark.parametrize("command", ["remove", "stop", "unpair"])
@pytest.mark.parametrize("administrators", ["both", "the wipe", "the command", "none"])
@pytest.mark.parametrize("registered", [False, True])
def test_a_command_beside_a_wipe_opens_nothing_in_the_wiped_folder(
    env, watch, command, administrators, registered, monkeypatch
):
    """#2990, #3711: it opened the lock file that the wipe was to delete, with rights or without."""
    wipe_may = administrators in ("both", "the wipe")
    command_may = administrators in ("both", "the command")
    if registered and not wipe_may:
        pytest.skip("who is no administrator cannot wipe while a stage is registered")
    if not registered:
        assert run(env, "remove") == 0
    monkeypatch.setattr(link_authorization, "BOX_WAIT_S", 0.2)
    machine, wiper = WindowsServiceManager.machine_folder(), threading.current_thread()
    wipe, codes, opened, real = NodeRemove.wipe_here, [], [], LinkAuthorization._take

    def folder():
        if not (wipe_may if threading.current_thread() is wiper else command_may):
            raise PermissionError(errno.EACCES, "access is denied")
        return machine

    def noted(handle, wait_s):
        opened.append(Path(handle.name))
        real(handle, wait_s)

    def asked() -> None:
        if command != "unpair":
            codes.append(run(env, command))
            return
        try:
            with NodeServe.stage_ended(PEER_TAG):
                codes.append(0)
        except StageStopError:
            codes.append(1)

    def wiped(keep=()) -> bool:
        done = wipe(keep=keep)
        with monkeypatch.context() as context:
            context.setattr(LinkAuthorization, "_take", staticmethod(noted))
            beside = threading.Thread(target=asked)
            beside.start()
            beside.join(30)
        return done

    monkeypatch.setattr(WindowsServiceManager, "machine_folder", staticmethod(folder))
    monkeypatch.setattr(NodeRemove, "wipe_here", wiped)
    assert ENDS["wipe"][0](monkeypatch)
    folders = [Path.home() / each.removeprefix("~/") for each in DATA_FOLDERS]
    assert codes == [1, 1] and opened
    assert not [path for path in opened for each in folders if path.is_relative_to(each)]
    assert not env.root.exists()


@pytest.mark.skipif(
    os.name == "nt",
    reason="Windows deletes no file that is open, and the waiter keeps the lock's file open",
)
def test_who_waited_for_a_lock_file_that_a_wipe_deleted_takes_the_new_one(tmp_path, monkeypatch):
    opened, entered, leave = (threading.Event() for _ in range(3))
    path = tmp_path / "link.lock"
    take = LinkAuthorization._take

    def observe_open(handle, wait_s):
        if threading.current_thread() is thread and os.path.samestat(
            os.fstat(handle.fileno()), old
        ):
            opened.set()
        take(handle, wait_s)

    def waits() -> None:
        with LinkAuthorization.lock(tmp_path):
            entered.set()
            leave.wait(30)

    thread = threading.Thread(target=waits)
    try:
        with LinkAuthorization.lock(tmp_path):
            old = path.stat()
            monkeypatch.setattr(LinkAuthorization, "_take", staticmethod(observe_open))
            thread.start()
            assert opened.wait(30), "the waiter did not open the original lock file"
            path.unlink()
        assert entered.wait(30) and _taken(path)
    finally:
        leave.set()
        if thread.ident is not None:
            thread.join(30)


def _open_files() -> list[Path]:
    """The files that this process has open."""
    found = []
    for each in Path("/proc/self/fd").iterdir():
        with contextlib.suppress(OSError):
            found.append(each.readlink())
    return found


def test_a_pairing_that_the_node_does_not_confirm_ends_the_stage_of_the_earlier_one(
    env, windows_scm, windows_pair
):
    NodePairing._drop_unconfirmed({"name": "bystander", "node": "b" * 32, "old_way": False})
    assert windows_scm.running
    windows_scm.fail = "Stop-Service"
    NodePairing._drop_unconfirmed(windows_pair)
    assert windows_scm.running and NodePairing.record_path(windows_pair["node"]).exists()
    windows_scm.fail = None
    NodePairing._drop_unconfirmed(windows_pair)
    assert windows_scm.image is None and not NodePairing.record_path(windows_pair["node"]).exists()


@pytest.mark.parametrize("meanwhile", ["paired again", "removal open", "removal opened"])
def test_a_failed_confirmation_leaves_what_is_not_its_own(
    env, windows_scm, windows_pair, meanwhile, monkeypatch, capsys
):
    """#1450: the rollback took the record and the stage of whichever pairing was there by then."""
    attempt = {
        **windows_pair,
        "pairing": "the attempt",
        "membership": "the attempt",
        "wipe_token": "first",
    }
    kept = {**windows_pair, "pairing": "another", "membership": "another", "wipe_token": "second"}
    removal = NodePairing.removal_path(windows_pair["node"])
    removal.parent.mkdir(parents=True, exist_ok=True)
    if meanwhile == "removal opened":  # of the attempt itself, saved before its key was sent
        NodePairing.record_path(windows_pair["node"]).unlink()
        NodePairing._publish_provisional(attempt)
    if meanwhile == "removal open":  # so the attempt is not saved, and the older record stays
        NodePairing._save(kept)
        removal.write_text("{}")

    def no_answer(*_, **__):
        if meanwhile == "paired again":
            NodePairing.publish(kept)
        if meanwhile == "removal opened":
            removal.write_text("{}")
        return subprocess.CompletedProcess([], 255, "", "")

    monkeypatch.setattr(NodePairing, "_prepare_certificate", lambda *_: None)
    monkeypatch.setattr(NodePairing, "run", no_answer)
    before = _contents(env.root)
    assert not NodePairing._confirm_pairing(attempt, "host")
    stored = NodePairing.stored(windows_pair["node"])
    expected = attempt if meanwhile == "removal opened" else kept
    assert stored["wipe_token"] == expected["wipe_token"]
    assert windows_scm.running and _contents(env.root) == before
    said = "paired again meanwhile" if meanwhile == "paired again" else "removal of stage-peer"
    assert said in "".join(capsys.readouterr())


def test_an_end_that_an_older_release_left_is_finished_by_no_pairing(
    env, windows_scm, windows_pair, monkeypatch
):
    """The peer's name is no proof: it may have been paired again."""
    _let_in("ssh-ed25519 AAAApeer")
    windows_scm.image, windows_scm.running = None, False
    state = AdvisorState.read(env.root)
    state.half = None
    state.write(env.root)
    before = _contents(env.root)
    done = subprocess.CompletedProcess([], 0, "", "")
    monkeypatch.setattr(NodePairing, "run", lambda *_, **__: done)
    assert NodeServe.serve("unpair", PEER_TAG) == 0
    assert NodePairing.remove("stage-peer")
    assert _contents(env.root) == before
    assert run(env, "remove") == 0 and not (env.root / "link.key").exists()


class CutOff(BaseException):
    """The process is gone: nothing after this changes a file or the service manager."""


@pytest.mark.parametrize("asker", ["the same node, paired again", "another node"])
def test_a_pairing_leaves_alone_what_a_cut_off_end_left_here(
    env, windows_scm, windows_pair, asker, monkeypatch, capsys
):
    """#1448: the stage was deregistered and nothing written yet, so the record still named the node."""
    done = subprocess.CompletedProcess([], 0, "", "")
    monkeypatch.setattr(NodePairing, "run", lambda *_, **__: done)
    _cut_off_after_the_deregistration(monkeypatch, lambda: NodePairing.remove("stage-peer"))
    assert windows_scm.image is None
    later = {
        **windows_pair,
        "pairing": "a later one",
        "membership": "a later one",
        "wipe_token": "later",
    }
    if asker == "another node":
        later = {**later, "name": "bystander", "node": "b" * 32, "old_way": False}
    NodePairing.publish(later)  # nothing holds up a new pairing
    left = _contents(env.root)
    capsys.readouterr()
    assert NodePairing.remove(later["name"]) and NodePairing.stored(later["node"]) is None
    assert _contents(env.root) == left
    assert FINISH in capsys.readouterr().err
    assert run(env, "status") == 3 and FINISH in capsys.readouterr().out
    assert run(env, "remove") == 0 and not (env.root / "link.peers").exists()
    assert run(env, "status") == 3 and FINISH not in capsys.readouterr().out


def test_an_approved_pairing_leaves_alone_what_a_cut_off_end_left_here(
    env, windows_scm, windows_pair, monkeypatch, capsys
):
    """#1449: an approved pairing uses the same key again and gets no wipe token to tell it by."""
    auth = _let_in("ssh-ed25519 AAAApeer")
    _cut_off_after_the_deregistration(monkeypatch, lambda: NodeServe.serve("unpair", PEER_TAG))
    assert windows_scm.image is None
    _let_in("ssh-ed25519 AAAApeer")
    left = _contents(env.root)
    capsys.readouterr()
    assert NodeServe.serve("unpair", PEER_TAG) == 0 and PEER_TAG not in auth.read_text()
    assert _contents(env.root) == left
    assert FINISH in capsys.readouterr().err
    assert run(env, "remove") == 0 and not (env.root / "link.peers").exists()


FULL = "No space left on device"


def _full(*_, **__):
    raise OSError(errno.ENOSPC, FULL)


@pytest.mark.parametrize(
    ("error", "said"),
    [
        (OSError(errno.ENOSPC, FULL), FULL),
        (PermissionError(errno.EACCES, "Permission denied"), "Permission denied"),
        (BlockingIOError(errno.EWOULDBLOCK, "held"), link_authorization.BUSY),
        # What Windows answers after it waited 10 seconds for a lock.
        (OSError(errno.EDEADLK, "Resource deadlock avoided"), link_authorization.BUSY),
    ],
)
@pytest.mark.parametrize("wait_s", [None, 0.0])
def test_only_a_lock_that_is_held_is_said_to_be_held(error, said, wait_s, monkeypatch, tmp_path):
    """#1454: every failure to take a lock was put down to another command."""

    @contextlib.contextmanager
    def pairing():
        raise error
        yield

    def refuse(*_, **__):
        raise error

    with pytest.raises(StageStopError) as first, LinkAuthorization.or_busy(pairing()):
        pytest.fail("the lock was not taken")
    monkeypatch.setattr(FileLock, "lock", refuse)
    with (tmp_path / "lock").open("a+b") as handle, pytest.raises(StageStopError) as second:
        LinkAuthorization._take(handle, wait_s)
    for refusal in (first, second):
        assert said in str(refusal.value)
        assert (said == link_authorization.BUSY) == (link_authorization.BUSY in str(refusal.value))


def test_a_wait_for_the_box_ends_at_once_when_the_disk_is_full(monkeypatch, tmp_path):
    """#1454: it tried again for a minute before it answered."""
    monkeypatch.setattr(FileLock, "lock", _full)
    monkeypatch.setattr(link_authorization.time, "sleep", lambda _: pytest.fail("it waits"))
    with (tmp_path / "lock").open("a+b") as handle, pytest.raises(StageStopError, match=FULL):
        LinkAuthorization._take(handle, 60.0)


def test_a_full_disk_is_not_taken_for_a_missing_right(windows_pair, monkeypatch):
    """#1454: the lock file of the Windows box could not be made."""
    monkeypatch.setattr(WindowsServiceManager, "machine_folder", staticmethod(_full))
    with pytest.raises(StageStopError, match=FULL):
        LinkAuthorization._box(needed=True)


def _sharing_violation() -> OSError:
    """What Windows raises for a file that another program keeps to itself: no missing right."""
    error = PermissionError(errno.EACCES, "in use by another process")
    error.winerror = 32
    return error


@pytest.mark.parametrize(
    "error",
    [
        OSError(errno.ENOSPC, FULL),
        OSError(errno.EIO, "Input/output error"),
        OSError(errno.EMFILE, "Too many open files"),
        _sharing_violation(),
    ],
    ids=["full", "input/output", "too many files", "in use"],
)
def test_only_a_missing_right_lets_a_command_go_on_without_the_lock_of_the_box(
    windows_scm, error, monkeypatch
):
    """#2990: whatever else fails, a wipe may hold the box."""

    def fails():
        raise error

    monkeypatch.setattr(WindowsServiceManager, "machine_path", staticmethod(fails))
    with pytest.raises(StageStopError, match="Could not take the lock"):
        LinkAuthorization._box(needed=False)


def test_unpair_on_a_full_disk_names_the_disk(windows_pair, monkeypatch, capsys):
    """#1454: nothing else runs here, and a person was told to wait for another command."""
    path = NodePairing.record_path(windows_pair["node"]).with_name(f".{windows_pair['node']}.lock")
    path.unlink(missing_ok=True)
    real = io.open

    def opened(file, *args, **kwargs):
        return _full() if file == path else real(file, *args, **kwargs)

    monkeypatch.setattr(io, "open", opened)
    done = subprocess.CompletedProcess([], 0, "", "")
    monkeypatch.setattr(NodePairing, "run", lambda *_, **__: done)
    assert not NodePairing.remove("stage-peer")
    said = "".join(capsys.readouterr())
    assert FULL in said and "Another command" not in said


@pytest.fixture
def closed(monkeypatch):
    """Paths whose files cannot be opened. `chmod(0)` leaves a file readable on Windows."""
    paths, real, unlink, replace_path = set(), io.open, Path.unlink, Path.replace

    def opened(file, *args, **kwargs):
        if file in paths:
            raise PermissionError(errno.EACCES, "Permission denied", str(file))
        return real(file, *args, **kwargs)

    def unlinked(path, missing_ok=False):
        paths.discard(path)
        return unlink(path, missing_ok=missing_ok)

    def replaced(src, target):
        paths.discard(Path(target))
        return replace_path(src, target)

    monkeypatch.setattr(io, "open", opened)
    monkeypatch.setattr(Path, "unlink", unlinked)
    monkeypatch.setattr(Path, "replace", replaced)
    return paths


def _unreadable(path: Path, closed: set[Path]) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text("stale")
    if os.name == "posix":
        path.chmod(0)
    if os.name != "posix" or os.access(path, os.R_OK):
        closed.add(path)


@pytest.fixture
def inert():
    """Only the peer file of an earlier setup is here, and its node is still paired."""
    path = Path.home() / STATE_REL / PEERS_NAME
    path.parent.mkdir(parents=True)
    path.write_text("ssh-ed25519 AAAApeer")
    _let_in("ssh-ed25519 AAAApeer")
    return path


@pytest.mark.parametrize("available", [True, False])
def test_unpair_can_leave_an_unused_peer_file_in_place(inert, closed, capsys, available):
    """#1556: whom an earlier setup was made with is asked only when a whole setup is here."""
    if not available:
        closed.add(inert)
        with pytest.raises(PermissionError):
            inert.read_bytes()
    assert NodeServe.serve("unpair", PEER_TAG) == 0, capsys.readouterr().err
    said = capsys.readouterr()
    assert said.out == "unpaired\n" and FINISH in said.err
    assert PEER_TAG not in NodeServe.authorized_keys().read_text()
    closed.clear()
    assert inert.read_text() == "ssh-ed25519 AAAApeer"


@pytest.mark.parametrize("name", [*PAIR_FILES, "state.json"])
def test_setup_replaces_an_unreadable_unused_link_file(env, closed, name):
    """#1588: a new setup replaces an earlier setup's unreadable left-over file."""
    stale = env.root / name
    _unreadable(stale, closed)
    with pytest.raises(PermissionError):
        stale.read_bytes()
    assert run(env, "setup", "--half", "0", "--peer", "p") == 0
    assert AdvisorState.read(env.root).installed
    assert (env.root / "link.key").read_text() == "PRIVATE-OWN"
    assert (env.root / PEERS_NAME).read_text() == "ssh-ed25519 AAAApeer\n"
    assert (env.root / "link.bind").read_text().strip()
    if os.name == "posix":
        assert (stale.stat().st_mode & 0o777) == 0o600


def test_a_failed_setup_clears_an_unreadable_left_over_link_file(env, closed):
    """#1588: an unused link file is not put back when a new setup fails."""
    assert run(env, "text-only", "on") == 0
    (env.root / "link.key").write_text("stale")
    _unreadable(env.root / PEERS_NAME, closed)
    _unreadable(env.root / "link.bind", closed)
    env.engine = FailingEngine()
    assert run(env, "setup", "--half", "0", "--peer", "p") == 1
    assert recorded(env) == {"state.json"}
    assert AdvisorState.read(env.root).previous_target == DESKTOP


@pytest.mark.parametrize("name", PAIR_FILES)
def test_a_failed_setup_keeps_an_installed_link_file_it_cannot_read(env, closed, capsys, name):
    """#2171: what a setup cannot record it cannot put back, so it refuses before any change."""
    assert run(env, "setup", "--half", "0", "--peer", "p") == 0
    before = {entry: (env.root / entry).read_bytes() for entry in recorded(env)}
    assert before.keys() == {*PAIR_FILES, "state.json"}
    sets = list(env.system.sets)
    env.engine = FailingEngine()
    unloads: list[bool] = []
    env.engine.unload = lambda: unloads.append(True)
    closed.add(env.root / name)
    capsys.readouterr()
    assert run(env, "setup", "--half", "0", "--peer", "p") == 1
    said = capsys.readouterr().out
    closed.clear()
    assert {entry: (env.root / entry).read_bytes() for entry in recorded(env)} == before
    assert name in said and "Nothing was switched" in said and "put back" not in said
    assert not unloads and env.system.sets == sets, "the running half was touched"


@pytest.mark.parametrize("request_line", ["revoke-push", "cluster-leave", "certificate", "wipe"])
def test_no_other_request_needs_an_unused_peer_file(
    inert, closed, request_line, monkeypatch, request
):
    monkeypatch.setattr(NodeCertificateReceiver, "_authorised", lambda sent: ("", ""))
    monkeypatch.setattr(NodeCertificateReceiver, "install", lambda *_: None)
    closed.add(inert)
    if request_line == "revoke-push":
        assert NodeServe.revoke_push(PEER_TAG)
    elif request_line == "cluster-leave":
        assert _leave(monkeypatch) == 0
    elif request_line == "certificate":
        assert _served(monkeypatch, "certificate-install")
    else:
        request.getfixturevalue("windows_scm")
        assert _wipe(monkeypatch, PEER_TAG) == (0, ["data"])
    kept = request_line == "certificate"  # it ends no pairing
    assert (PEER_TAG in NodeServe.authorized_keys().read_text()) == kept


def test_a_peer_file_that_cannot_be_read_keeps_the_pairing_of_a_registered_stage(
    env, closed, windows_scm, windows_pair, capsys
):
    auth = _let_in("ssh-ed25519 AAAApeer")
    closed.add(env.root / PEERS_NAME)
    assert NodeServe.serve("unpair", PEER_TAG) == 1
    said = capsys.readouterr().err
    assert PEERS_NAME in said and "authorized_keys" not in said
    assert windows_scm.running and PEER_TAG in auth.read_text()


def test_a_wipe_ends_a_registered_stage_whose_peer_file_cannot_be_read(
    env, closed, windows_scm, windows_pair, monkeypatch
):
    _let_in("ssh-ed25519 AAAApeer")
    closed.add(env.root / PEERS_NAME)
    assert _wipe(monkeypatch, PEER_TAG) == (0, ["data"])
    assert windows_scm.image is None


def test_a_peer_file_that_cannot_be_read_says_nothing_of_another_profiles_stage(
    env, closed, windows_scm, other_profile
):
    auth = _let_in("ssh-ed25519 AAAApeer")
    closed.add(env.root / PEERS_NAME)
    assert NodeServe.serve("unpair", PEER_TAG) == 0 and PEER_TAG not in auth.read_text()
    assert windows_scm.running and env.windows_service.configuration() == other_profile


@pytest.mark.usefixtures("cluster")
@pytest.mark.parametrize("registered", [False, True])
@pytest.mark.parametrize("path", ["node unpair", "no primary", "primary", "failed confirmation"])
def test_a_record_that_cannot_be_read_keeps_only_the_pairing_of_a_stage_that_is_here(
    env, closed, windows_scm, path, registered, monkeypatch
):
    """The paths that go by the record here and not by the peer file."""
    if not registered:
        windows_scm.image, windows_scm.running = None, False
    closed.add(env.root / "state.json")
    done = subprocess.CompletedProcess([], 0, "", "")
    monkeypatch.setattr(NodePairing, "run", lambda *_, **__: done)
    if path == "node unpair":
        NodePairing.remove("stage-peer")
    elif path == "failed confirmation":
        NodePairing._drop_unconfirmed(NodePairing.stored("a" * 32))
    else:
        _removes(monkeypatch, primary=path == "primary")
    assert (NodePairing.stored("a" * 32) is not None) == registered
    assert windows_scm.running == registered
    closed.clear()
    assert AdvisorState.read(env.root).peer == "stage-peer"


def _live_in(patch: pytest.MonkeyPatch, home: Path) -> None:
    for name in ("HOME", "USERPROFILE"):  # Windows finds a home by the second
        patch.setenv(name, str(home))


@pytest.mark.parametrize("where", ["local", "remote"])
def test_operator_sees_recovery_command_after_successful_unpair(
    tmp_path, monkeypatch, capsys, where
):
    """#1554: the person sits at this box, also when the other one has the left-over."""
    here, there = tmp_path / "primary", tmp_path / "secondary"
    _live_in(monkeypatch, here)
    record = {"name": "peer-fixture", "node": "a" * 32, "old_way": False}
    NodePairing.publish(record)
    left = (there if where == "remote" else here) / STATE_REL / PEERS_NAME
    left.parent.mkdir(parents=True)
    left.write_text("ssh-ed25519 AAAApeer")
    with monkeypatch.context() as other:
        _live_in(other, there)
        auth = _let_in("ssh-ed25519 AAAApeer")

    def request(record, operation):
        out, err = io.StringIO(), io.StringIO()
        with (
            monkeypatch.context() as other,
            contextlib.redirect_stdout(out),
            contextlib.redirect_stderr(err),
        ):
            _live_in(other, there)
            code = NodeServe.serve(operation, PEER_TAG)
        return subprocess.CompletedProcess([], code, out.getvalue(), err.getvalue())

    monkeypatch.setattr(NodePairing, "run", request)
    monkeypatch.setattr(NodeCertificate, "withdraw", lambda *_: True)
    assert NodePairing.remove("peer-fixture")
    assert left.exists() and PEER_TAG not in auth.read_text()
    assert NodePairing.stored(record["node"]) is None
    node = "peer-fixture" if where == "remote" else "this node"
    said = capsys.readouterr().err
    assert f"run `ragon-admin advisor remove` on {node} to delete them" in said
    assert said.count("ragon-admin advisor remove") == 1


@pytest.mark.parametrize("left", [False, True])
def test_of_what_a_node_says_as_it_unpairs_only_the_left_over_is_shown(
    windows_pair, windows_scm, monkeypatch, capsys, left
):
    """An older release says nothing of it; a banner of ssh is no news either."""
    noise = "\x1b[2Ja banner\n" + (f"⚠️  {LEFT_OVER}\x1b[2J\n" if left else "") + "bye\n"
    done = subprocess.CompletedProcess([], 0, "unpaired\n", noise)
    monkeypatch.setattr(NodePairing, "run", lambda *_, **__: done)
    capsys.readouterr()
    assert NodePairing.remove("stage-peer")
    shown = LEFT_OVER.replace("this node", "stage-peer")
    assert capsys.readouterr().err == (f"⚠️  {shown}\n" if left else "")


def _cut_off_after_the_deregistration(monkeypatch, request: Callable[[], object]) -> None:
    uninstall = WindowsServiceManager.uninstall

    def cut_off(manager, setup):
        uninstall(manager, setup)
        raise CutOff

    with monkeypatch.context() as context:
        context.setattr(WindowsServiceManager, "uninstall", cut_off)
        with pytest.raises(CutOff):
            request()


class Steps:
    """Ends the process after its n-th change of a file or of the service manager."""

    CHANGES = ("create", "delete", "Stop-Service", "Start-Service")

    def __init__(self, monkeypatch, home: Path) -> None:
        self.home, self.left, self.dead, self.last = home, 0, False, ""
        self.unlink, self.rename, self.rmtree = Path.unlink, Path.replace, shutil.rmtree
        self.write, self.private = Path.write_text, SetupSnapshot.write_private
        self.service = FakeWindowsSCM.run
        monkeypatch.setattr(Path, "unlink", lambda *a, **k: self._delete(*a, **k))
        monkeypatch.setattr(Path, "replace", lambda *a: self._step("write", a[1], self.rename, *a))
        monkeypatch.setattr(Path, "write_text", lambda *a, **k: self._write(*a, **k))
        monkeypatch.setattr(shutil, "rmtree", self._delete_all)
        private = staticmethod(lambda *a: self._step("write", a[0], self.private, *a))
        monkeypatch.setattr(SetupSnapshot, "write_private", private)
        monkeypatch.setattr(FakeWindowsSCM, "run", lambda *a, **k: self._service(*a, **k))

    def _step(self, name: str, path, act: Callable, *args, **options) -> object:
        if not (self.left or self.dead) or not Path(path).is_relative_to(self.home):
            return act(*args, **options)
        if self.dead:
            raise CutOff
        done = act(*args, **options)
        self.left -= 1
        if not self.left:
            self.dead, self.last = True, f"{name} {Path(path).name}"
            raise CutOff
        return done

    def _delete(self, path, missing_ok=False):
        if self.dead or path.exists() or path.is_symlink():
            return self._step("delete", path, self.unlink, path, missing_ok)
        return self.unlink(path, missing_ok)

    def _delete_all(self, path, **options):
        files = sorted(each for each in Path(path).rglob("*") if each.is_file())
        for each in files[:1]:  # cut off within the folder, too
            self._step("delete", each, self.unlink, each)
        return self._step("delete", path, self.rmtree, path, **options)

    def _write(self, path, *args, **options):
        if path.name.endswith(".tmp"):
            return self.write(path, *args, **options)
        return self._step("write", path, self.write, path, *args, **options)

    def _service(self, scm, args, **options):
        if any(word in " ".join(args) for word in self.CHANGES):
            return self._step("service", self.home, self.service, scm, args, **options)
        return self.service(scm, args, **options)

    def run(self, request: Callable[[], bool], cut_after: int) -> bool:
        """Whether the request was cut off; else it has to succeed."""
        self.left, self.dead, self.last = cut_after, False, ""
        try:
            done = request()
        except CutOff:
            done = False
        self.left, dead, self.dead = 0, self.dead, False
        assert dead or done
        return dead


class Box:
    """The files and the stage of this box, to compare and to put back."""

    def __init__(self, env, scm, saved: Path) -> None:
        self.root, self.scm, self.saved, self.home = env.root, scm, saved, Path.home()
        self.copy, self.clear = shutil.copytree, shutil.rmtree
        self.machine = WindowsServiceManager.machine_path()
        self.copy(self.home, saved / "home")
        self.copy(self.machine, saved / "machine")
        self.service = (scm.image, scm.name, scm.running)
        self.access = {path: list(entries) for path, entries in scm.access.items()}

    def restore(self) -> None:
        for folder, saved in ((self.home, "home"), (self.machine, "machine")):
            self.clear(folder)
            self.copy(self.saved / saved, folder)
        self.scm.image, self.scm.name, self.scm.running = self.service
        self.scm.access = {path: list(entries) for path, entries in self.access.items()}

    def stage(self) -> tuple[object, ...]:
        """All that another pairing's request may not change."""
        files = {
            path: data for path, data in _contents(self.root).items() if path.suffix != ".lock"
        }
        return files, self.scm.image, self.scm.running

    def files(self) -> set[str]:
        names = {
            str(each.relative_to(self.home)) for each in self.home.rglob("*") if each.is_file()
        }
        return {name for name in names if not name.endswith((".lock", ".tmp"))}

    def finished(self) -> dict[str, object]:
        """What there is of the stage, without what differs from run to run."""
        path = self.root / "state.json"
        state = json.loads(path.read_text()) if path.exists() else {}
        state = {name: state[name] for name in state if name not in ("setup_id", "link")}
        files = {name for name in self.files() if "dvisor" in name}
        return {
            "state": state,
            "files": files,
            "service": (self.scm.image is None, self.scm.running),
        }


@pytest.fixture
def box_for(env, watch, windows_setup, tmp_path, monkeypatch) -> Callable[..., tuple]:
    """Makes the box that a path starts from, and the path's request."""

    def make(path: str, system: str) -> tuple[Box, Callable[[], bool]]:
        if system == "linux":
            monkeypatch.setattr(WindowsServiceManager, "here", staticmethod(lambda: False))
            watch.scm.image, watch.scm.running = None, False
            (env.root / "link.key").write_text("key")
            (env.root / "link.bind").write_text("bind")
        if path == "set up":
            assert run(env, "remove", "--purge") == 0
        line = NodePairing.authorized_line(OTHER_KEY, f"{SERVE_JOB} {OTHER_TAG}")
        with NodeServe.authorized_keys().open("a") as auth:
            auth.write(line + "\n")
        box = Box(env, watch.scm, tmp_path / "saved")
        if path in ENDS:
            return box, lambda: ENDS[path][0](monkeypatch)
        argv = windows_setup if path in ("set up", "repair") else path.split()
        return box, lambda: run(env, *argv) == 0

    return make


def _ask_the_others() -> None:
    """The removals of pairings with other nodes, over their key and from here."""
    asks = OTHER_TAG in NodeServe.authorized_keys().read_text()
    known = NodePairing.record_path("b" * 32).exists()
    if asks:  # refused, with the key kept, while nothing proves whose the stage is
        done = NodeServe.serve("unpair", OTHER_TAG) == 0
        assert done == (OTHER_TAG not in NodeServe.authorized_keys().read_text())
    assert NodePairing.remove("bystander") == known


def _cannot_be_asked_again(path: str, box: Box) -> bool:
    """Whether the key or the record that carries a repeat is gone."""
    if path in OF_THE_PAIRING and not NodePairing.record_path("a" * 32).exists():
        assert AdvisorState.read(box.root) == AdvisorState() and box.scm.image is None
        return True  # the minute check does the rest of it
    asked = path in ENDS and path not in OF_THE_PAIRING
    return asked and PEER_TAG not in NodeServe.authorized_keys().read_text()


@pytest.mark.filterwarnings("ignore::pytest.PytestUnhandledThreadExceptionWarning")
@pytest.mark.parametrize(
    ("path", "system"),
    [*((path, "windows") for path in [*ENDS, *COMMANDS]), *((path, "linux") for path in ENDS)],
)
def test_no_pairing_touches_what_a_cut_off_request_left(
    env, box_for, path, system, monkeypatch, capsys
):
    """Cut off after each write and each delete: the rest waits for `advisor remove`."""
    box, request = box_for(path, system)
    steps = Steps(monkeypatch, box.home)
    assert not steps.run(request, 10_000)
    whole = box.finished()
    for number in range(1, 200):
        box.restore()
        if not steps.run(request, number):
            break
        print(f"cut off after {number}: {steps.last}")  # what a failure is about
        before, left = box.stage(), OwnStage(env.root).left_over()
        capsys.readouterr()
        _ask_the_others()
        assert box.stage() == before
        assert (FINISH in capsys.readouterr().err) or not left
        if left:
            later = {
                **PEER_RECORD,
                "pairing": "a later one",
                "membership": "a later one",
                "wipe_token": "later",
            }
            with NodePairing.stage_ended(later, lambda: None):
                assert box.stage() == before
        if not _cannot_be_asked_again(path, box):
            assert request()
            if left and path in ENDS and path != "wipe":
                assert box.stage() == before
            else:
                assert box.finished() == whole
        assert run(env, "remove") == 0
        assert box.scm.image is None and not OwnStage(env.root).left_over()
    assert 1 < number < 199


class NativeStage:
    """A native supervisor and stage process boundary driven by the real command."""

    def __init__(self, env, argv, platform, hold, scm):
        self.env, self.argv, self.platform, self.hold = env, argv, platform, hold
        self.running, self.busy, self.unknown = True, False, False
        self.answers = True
        self.idle_service = "stopped"
        self.actions = []
        self.failure = self.stop_failure = self.start_failure = None
        self.scm = scm
        self.original_run = subprocess.run

    def setup(self):
        return run(self.env, *self.argv)

    def remove(self):
        return run(self.env, "remove")

    def command(self, words, *args, **kwargs):
        if list(words[1:2]) != ["server"]:
            return self.original_run(words, *args, **kwargs)
        operation = words[2]
        if operation == "status":
            state = "running" if self.running else "stopped"
            service = "running" if self.running else self.idle_service
            if self.unknown:
                service = "unknown"
            supervisor = "absent" if self.unknown else state
            healthy = self.running and self.answers and not self.unknown
            probe = "ok" if healthy else "no answer"
            report = f"service_state: {service}\nsupervisor: {supervisor}\nprobe: {probe}\n"
            return subprocess.CompletedProcess(words, 0 if healthy else 3, report, "")
        self.actions.append(operation)
        if operation == "stop":
            assert AdvisorState.read(self.env.root).services_off
            if self.stop_failure:
                error, self.stop_failure = self.stop_failure, None
                raise error
            self.running = self.busy
        else:
            assert operation == "start" and AdvisorState.read(self.env.root).half is None
            assert self.scm is None or self.scm.image is None, "the stage service still exists"
            if self.start_failure:
                return subprocess.CompletedProcess(words, 1, "", self.start_failure)
            self.running = True
        return subprocess.CompletedProcess(words, 0, "", "")

    def load(self, original, *args):
        self.actions.append("stage")
        assert not self.running, "the stage loaded beside the native server"
        if self.platform == "darwin":
            assert self.hold.readlink() == self.env.root.resolve()
        if self.failure:
            raise self.failure
        return original(*args)


@pytest.fixture(params=["win32", "darwin"])
def native_stage(env, request, monkeypatch, tmp_path, _no_real_advisor_machine_folder):
    from dreamference.advisor import native_model_server

    platform = request.param
    if platform == "darwin" and sys.platform == "win32":
        pytest.skip("the hold of a Mac is a link, which Windows reads back in another form")
    scm = None
    if platform == "win32":
        scm = request.getfixturevalue("windows_scm")
        stage, method = env.windows_service, "start"
        argv = request.getfixturevalue("windows_setup")
    else:
        stage, method = env.engine, "load"
        argv = ("setup", "--half", "0", "--peer", "stage-peer", "--keep-desktop")
    node = tmp_path / "system-node"
    node.mkdir()
    native = NativeStage(env, argv, platform, tmp_path / "advisor-half", scm)
    monkeypatch.setattr(native_model_server, "MAC_NODE", node)
    monkeypatch.setattr(native_model_server, "MAC_HOLD", native.hold)
    platform_view = SimpleNamespace(platform=platform, stderr=sys.stderr)
    monkeypatch.setattr(native_model_server, "sys", platform_view)
    monkeypatch.setattr(serve_only, "sys", platform_view)
    monkeypatch.setattr(
        native_model_server.NativeModelServer,
        "_command",
        staticmethod(_no_real_advisor_machine_folder),
    )
    load = getattr(stage, method)
    monkeypatch.setattr(stage, method, lambda *args: native.load(load, *args))
    monkeypatch.setattr(subprocess, "run", native.command)
    return native


def test_native_server_and_stage_never_hold_the_model_together(native_stage):
    assert native_stage.setup() == 0
    assert native_stage.actions == ["stop", "stage"]
    assert native_stage.remove() == 0
    assert native_stage.running and native_stage.actions[-1] == "start"
    assert not native_stage.hold.is_symlink()


@pytest.mark.parametrize("wipe", [False, True], ids=["unpair", "wipe"])
def test_ending_a_native_pair_releases_its_stage_before_restoration(native_stage, wipe):
    assert native_stage.setup() == 0
    root = native_stage.env.root
    peer = AdvisorState.read(root).peer
    with LinkAuthorization.interval(
        root, peer, lambda stage: {stage.state.peer}, end=True, wipe=wipe
    ):
        pass
    assert native_stage.scm is None or native_stage.scm.image is None
    assert AdvisorState.read(root).half is None and not native_stage.hold.is_symlink()
    assert native_stage.running is not wipe
    assert native_stage.actions == (["stop", "stage"] if wipe else ["stop", "stage", "start"])


@pytest.mark.parametrize("interrupt", [False, True])
def test_native_server_returns_when_stage_load_fails(native_stage, interrupt):
    native_stage.failure = KeyboardInterrupt() if interrupt else OSError("stage did not start")
    if interrupt:
        with pytest.raises(KeyboardInterrupt):
            native_stage.setup()
    else:
        assert native_stage.setup() == 1
    assert native_stage.running and native_stage.actions == ["stop", "stage", "start"]
    assert not AdvisorState.read(native_stage.env.root).services_off


def test_native_server_returns_when_termination_cuts_off_setup(native_stage, monkeypatch):
    def terminate(*args):
        handler = signal.getsignal(signal.SIGTERM)
        assert callable(handler), "setup has no termination handler"
        handler(signal.SIGTERM, None)

    monkeypatch.setattr(native_stage, "load", terminate)
    with pytest.raises(SystemExit) as ended:
        native_stage.setup()
    assert ended.value.code == 128 + signal.SIGTERM
    assert native_stage.running and native_stage.actions == ["stop", "start"]


@pytest.mark.usefixtures("linked_model")
def test_a_model_folder_exchanged_while_the_native_server_stops_is_not_loaded(
    native_stage, monkeypatch
):
    """#4052: the stop of the other server takes time, and the folder was verified before it."""
    if not _junctions_followed():
        pytest.skip("this system does not go through the link that the test makes")
    exchange, command = _exchanger(native_stage.env), native_stage.command

    def stopping(words, *args, **options):
        done = command(words, *args, **options)
        if list(words[1:3]) == ["server", "stop"]:
            exchange()
        return done

    monkeypatch.setattr(subprocess, "run", stopping)
    assert native_stage.setup() == 1
    assert "stage" not in native_stage.actions  # nothing was loaded
    assert native_stage.running and not AdvisorState.read(native_stage.env.root).services_off


@pytest.mark.parametrize("obstacle", ["busy", "unknown"])
def test_native_stage_refuses_an_unconfirmed_stop(native_stage, obstacle):
    setattr(native_stage, obstacle, True)
    assert native_stage.setup() == 1
    assert native_stage.running and "stage" not in native_stage.actions


def test_native_server_stays_stopped_if_setup_found_it_stopped(native_stage):
    native_stage.running = False
    assert native_stage.setup() == native_stage.remove() == 0
    assert native_stage.actions == ["stage"] and not native_stage.running
    assert not native_stage.hold.is_symlink()


def test_native_server_restart_failure_survives_a_removal_retry(native_stage):
    assert native_stage.setup() == 0
    native_stage.start_failure = "restart refused"
    assert native_stage.remove() == 0
    assert not native_stage.running and AdvisorState.read(native_stage.env.root).services_off
    native_stage.start_failure = None
    assert native_stage.remove() == 0
    assert native_stage.running and not AdvisorState.read(native_stage.env.root).services_off


def test_native_server_stop_cut_off_finishes_before_restart(native_stage):
    native_stage.stop_failure = KeyboardInterrupt()
    with pytest.raises(KeyboardInterrupt):
        native_stage.setup()
    assert native_stage.actions == ["stop", "stop", "start"] and native_stage.running


def test_native_server_waits_for_a_stage_that_failed_to_unload(native_stage, monkeypatch):
    setup = native_stage
    owner, stop = (
        (setup.env.windows_service, "stop") if setup.env.windows else (setup.env.engine, "unload")
    )
    original = getattr(owner, stop)

    def cannot_stop(*args):
        if "stage" in setup.actions:
            raise OSError("stage still holds memory")
        return original(*args)

    with monkeypatch.context() as patch:
        patch.setattr(owner, stop, cannot_stop)
        setup.failure = OSError("stage did not start")
        assert setup.setup() == 1
        assert not setup.running and AdvisorState.read(setup.env.root).services_off
    assert setup.remove() == 0 and setup.running


@pytest.mark.parametrize("native_stage", ["darwin"], indirect=True)
@pytest.mark.parametrize("failure", ["two-interrupts", "timeout", "error"])
def test_mac_restores_a_server_still_stopping(native_stage, monkeypatch, capsys, failure):
    pending_reads = None
    errors = {
        "two-interrupts": [KeyboardInterrupt(), KeyboardInterrupt()],
        "timeout": [subprocess.TimeoutExpired("ragon", 90)],
        "error": [OSError("stop failed after shutdown began")],
    }[failure]

    def command(words, *args, **kwargs):
        nonlocal pending_reads
        if list(words[1:3]) == ["server", "stop"]:
            native_stage.actions.append("stop")
            pending_reads = 3
            if errors:
                raise errors.pop(0)
        if list(words[1:3]) == ["server", "status"] and pending_reads is not None:
            if pending_reads == 0:
                native_stage.running = False
                pending_reads = None
            else:
                pending_reads -= 1
        if list(words[1:3]) == ["server", "start"]:
            assert not native_stage.running, "the previous supervisor is still stopping"
        return native_stage.command(words, *args, **kwargs)

    monkeypatch.setattr(subprocess, "run", command)
    if failure == "two-interrupts":
        with pytest.raises(KeyboardInterrupt):
            native_stage.setup()
    else:
        assert native_stage.setup() == 1
    if pending_reads is not None:
        native_stage.running = False  # the accepted stop finishes after setup returned
    output = capsys.readouterr().out
    if not native_stage.running:
        assert "native-model-server" in AdvisorState.read(native_stage.env.root).services_off
        assert "Started again: the model server" not in output
        assert "advisor remove" in output
    assert native_stage.remove() == 0
    assert native_stage.running and not AdvisorState.read(native_stage.env.root).services_off


@pytest.mark.parametrize("native_stage", ["darwin"], indirect=True)
def test_mac_setup_and_status_name_the_stopped_server(native_stage, capsys):
    assert native_stage.setup() == 0
    setup = capsys.readouterr().out
    assert run(native_stage.env, "status") == 0
    status = capsys.readouterr().out
    assert not native_stage.running
    for output in (setup, status):
        off = next(
            line.lower().split("off here:", 1)[1]
            for line in output.splitlines()
            if "off here:" in line.lower()
        )
        assert "the model server" in off


@pytest.mark.parametrize("native_stage", ["darwin"], indirect=True)
def test_mac_keeps_a_pending_stop_across_removal_attempts(native_stage, monkeypatch, capsys):
    from dreamference.advisor import native_model_server

    monkeypatch.setattr(native_model_server, "STOP_WAIT_S", 0)
    native_stage.busy = True
    assert native_stage.setup() == 1
    assert native_stage.remove() == 0
    state = AdvisorState.read(native_stage.env.root)
    assert state.services_off == state.stopping == ["native-model-server"]
    assert native_stage.hold.is_symlink() and "start" not in native_stage.actions
    output = capsys.readouterr().out
    assert "Started again: the model server" not in output
    assert "ragon server stop" in output and "ragon-admin advisor remove" in output
    native_stage.running = False
    assert native_stage.remove() == 0
    state = AdvisorState.read(native_stage.env.root)
    assert not state.services_off and not state.stopping and not native_stage.hold.is_symlink()
    assert native_stage.running and native_stage.actions.count("start") == 1


@pytest.mark.parametrize("native_stage", ["darwin"], indirect=True)
@pytest.mark.parametrize("operation", ["remove", "rollback", "already started"])
def test_mac_acknowledges_a_supervisor_loading_its_model(native_stage, capsys, operation):
    native_stage.answers = False
    if operation == "rollback":
        native_stage.failure = OSError("stage load failed")
        assert native_stage.setup() == 1
    else:
        assert native_stage.setup() == 0
        if operation == "already started":
            native_stage.start_failure = "start refused"
            assert native_stage.remove() == 0
            assert "Could not start the model server" in capsys.readouterr().out
            native_stage.running = True  # another caller has since started it
        capsys.readouterr()
        assert native_stage.remove() == 0
    output = capsys.readouterr().out.lower()
    assert "model server is starting" in output and "could not start" not in output
    assert native_stage.running and native_stage.actions.count("start") == 1
    assert not AdvisorState.read(native_stage.env.root).services_off
    assert not native_stage.hold.is_symlink()
    native_stage.answers = True
    assert run(native_stage.env, "status") == 3
    assert "nobody saw it run again" not in capsys.readouterr().out


@pytest.mark.parametrize("native_stage", ["darwin"], indirect=True)
def test_mac_keeps_the_hold_if_it_cannot_record_the_stop(native_stage, monkeypatch):
    from dreamference.advisor import native_model_server

    monkeypatch.setattr(native_model_server, "STOP_WAIT_S", 0)
    native_stage.busy = True
    assert native_stage.setup() == 1
    native_stage.running = False
    write = AdvisorState.write

    def full_disk(state, root):
        if state.services_off and not state.stopping:
            raise OSError("no space to record the confirmed stop")
        write(state, root)

    with monkeypatch.context() as patch:
        patch.setattr(AdvisorState, "write", full_disk)
        assert native_stage.remove() == 0
    assert native_stage.hold.is_symlink() and "start" not in native_stage.actions
    assert AdvisorState.read(native_stage.env.root).stopping == ["native-model-server"]
    assert native_stage.remove() == 0
    assert native_stage.running and not AdvisorState.read(native_stage.env.root).services_off


@pytest.fixture(
    params=["running", "stopping", "advisor stopped", "user stopped", "reboot", "debt", "cold"]
)
def mac_lifecycle(native_stage, monkeypatch, capsys, request):
    from dreamference.advisor import native_model_server

    initial, stage = request.param, native_stage
    monkeypatch.setattr(native_model_server, "STOP_WAIT_S", 0)
    if initial in {"advisor stopped", "reboot", "debt"}:
        assert stage.setup() == 0
    if initial == "reboot":
        stage.idle_service = "waiting"
    elif initial == "debt":
        stage.start_failure = "start refused"
        assert stage.remove() == 0
        stage.start_failure = None
    elif initial == "stopping":
        stage.busy = True
        assert stage.setup() == 1
    elif initial == "user stopped":
        stage.running = False
    elif initial == "cold":
        stage.answers = False

    stage.actions.clear()
    capsys.readouterr()
    return initial, stage


@pytest.mark.parametrize("native_stage", ["darwin"], indirect=True)
def test_mac_native_status(mac_lifecycle, capsys):
    initial, stage = mac_lifecycle
    before = AdvisorState.read(stage.env.root)
    was_running = stage.running
    was_held = stage.hold.is_symlink()
    installed = initial in {"advisor stopped", "reboot"}
    assert run(stage.env, "status") == (0 if installed else 3)
    output = capsys.readouterr().out.lower()
    if installed:
        assert any(
            "the model server" in line for line in output.splitlines() if "off here:" in line
        )
    elif before.services_off:
        assert "the model server" in output and "advisor remove" in output
    else:
        assert "not set up" in output
    assert AdvisorState.read(stage.env.root) == before and not stage.actions
    assert stage.running == was_running and stage.hold.is_symlink() == was_held


@pytest.mark.parametrize("native_stage", ["darwin"], indirect=True)
def test_mac_native_setup(mac_lifecycle, capsys):
    initial, stage = mac_lifecycle
    was_running = stage.running
    assert stage.setup() == int(initial == "stopping")
    state = AdvisorState.read(stage.env.root)
    assert bool(state.services_off) == (initial != "user stopped")
    assert bool(state.stopping) == (initial == "stopping")
    assert stage.hold.is_symlink()
    if initial == "stopping":
        assert stage.running and "stage" not in stage.actions
        assert "has not stopped" in capsys.readouterr().out
    else:
        assert not stage.running and state.installed
        assert stage.actions == (["stop", "stage"] if was_running else ["stage"])
        assert "the model server" in capsys.readouterr().out.lower()


@pytest.mark.parametrize("native_stage", ["darwin"], indirect=True)
def test_mac_native_remove(mac_lifecycle, capsys):
    initial, stage = mac_lifecycle
    before = AdvisorState.read(stage.env.root)
    assert stage.remove() == 0
    output = capsys.readouterr().out.lower()
    state = AdvisorState.read(stage.env.root)
    assert "advisor removed" in output and not state.installed
    if initial == "stopping":
        assert state.services_off and state.stopping and stage.hold.is_symlink()
        assert not stage.actions and "ragon server stop" in output
    else:
        assert not state.services_off and not state.stopping and not stage.hold.is_symlink()
        assert stage.running == (initial != "user stopped")
        assert stage.actions == (["start"] if before.services_off else [])
        if before.services_off:
            assert "started again: the model server" in output


@pytest.mark.parametrize("native_stage", ["darwin"], indirect=True)
@pytest.mark.parametrize("command", ["remove", "setup"])
def test_mac_reboot_completes_an_interrupted_stop(native_stage, monkeypatch, capsys, command):
    from dreamference.advisor import native_model_server

    monkeypatch.setattr(native_model_server, "STOP_WAIT_S", 0)
    native_stage.busy = True
    assert native_stage.setup() == 1
    native_stage.running = native_stage.busy = False
    native_stage.idle_service = "waiting"
    if command == "setup":
        assert native_stage.setup() == 0
        state = AdvisorState.read(native_stage.env.root)
        assert not state.stopping and state.services_off == ["native-model-server"]
        assert state.installed and not native_stage.running and native_stage.hold.is_symlink()
    capsys.readouterr()
    assert native_stage.remove() == 0
    state = AdvisorState.read(native_stage.env.root)
    assert native_stage.running and not state.stopping and not state.services_off
    assert not native_stage.hold.is_symlink() and native_stage.actions.count("start") == 1
    assert "Started again: the model server" in capsys.readouterr().out


@pytest.mark.parametrize("native_stage", ["darwin"], indirect=True)
@pytest.mark.parametrize(
    ("service", "supervisor", "probe"),
    [("running", "absent", "no answer"), ("waiting", "stale", "ok"), ("unknown", "absent", "ok")],
)
def test_mac_restore_requires_evidence_of_a_supervisor(
    native_stage, monkeypatch, capsys, service, supervisor, probe
):
    assert native_stage.setup() == 0

    def command(words, *args, **kwargs):
        if words[1:3] == ["server", "status"] and native_stage.running:
            report = f"service_state: {service}\nsupervisor: {supervisor}\nprobe: {probe}\n"
            return subprocess.CompletedProcess(words, 3, report, "")
        return native_stage.command(words, *args, **kwargs)

    monkeypatch.setattr(subprocess, "run", command)
    assert native_stage.remove() == 0
    assert "Could not start the model server" in capsys.readouterr().out
    assert AdvisorState.read(native_stage.env.root).services_off
