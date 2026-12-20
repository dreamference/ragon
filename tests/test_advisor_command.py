"""`ragon-admin advisor {setup,status,remove,text-only}` against a stub engine and injected seams."""

import hashlib
import subprocess
from collections.abc import Iterable
from pathlib import Path

import pytest

from dreamference.advisor import (
    AdvisorEnv,
    AdvisorState,
    LinkReading,
    ManifestEntry,
    StubAdvisorEngine,
)
from dreamference.cli.advisor_command import AdvisorCommand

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


@pytest.fixture
def env(tmp_path):
    return AdvisorEnv(
        root=tmp_path / "advisor",
        engine=StubAdvisorEngine(),
        source=FakeSource(),
        system=FakeSystem(),
        probe=FakeProbe(),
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


def test_status_before_and_after_setup(env, capsys):
    assert run(env, "status") == 3
    assert "not set up" in capsys.readouterr().out
    run(env, "setup", "--half", "1", "--peer", "p")
    capsys.readouterr()
    assert run(env, "status") == 0
    out = capsys.readouterr().out
    assert "half 1" in out and "model: present" in out and "text-only: yes" in out
    env.engine.fail_health = True
    assert run(env, "status") == 1


def test_a_bad_hash_stores_nothing_and_fails_setup(tmp_path, capsys):
    env = AdvisorEnv(
        tmp_path / "a", StubAdvisorEngine(), FakeSource("half0/w.bin"), FakeSystem(), FakeProbe()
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
        tmp_path / "a", StubAdvisorEngine(), FakeSource(), FakeSystem(TEXT), FakeProbe()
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


def test_a_failed_engine_load_after_the_switch_can_still_be_undone(env, capsys):
    env.engine = FailingEngine()
    assert run(env, "setup", "--half", "0", "--peer", "p") == 1
    assert env.system.target == TEXT
    assert run(env, "text-only", "off") == 0
    assert env.system.target == DESKTOP


def test_a_failed_engine_load_is_undone_by_remove(env):
    env.engine = FailingEngine()
    run(env, "setup", "--half", "0", "--peer", "p")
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


def test_a_tampered_state_file_never_reaches_systemctl(tmp_path):
    """F5: previous_target and peer from persisted JSON are validated before any host command."""
    from dreamference.advisor.state import AdvisorState
    from dreamference.advisor.system import valid_peer, valid_target

    (tmp_path / "state.json").write_text(
        '{"installed": true, "half": 7, "peer": "a b; rm", "previous_target": "--root=/x"}',
        encoding="utf-8",
    )
    state = AdvisorState.read(tmp_path)
    assert state.previous_target is None
    assert state.peer == ""
    assert state.half is None
    (tmp_path / "state.json").write_text("[1]", encoding="utf-8")
    assert AdvisorState.read(tmp_path) == AdvisorState()
    assert valid_target("graphical.target") and not valid_target("-x.target")
    assert valid_peer("puffin-2.lan") and not valid_peer("-x") and not valid_peer("a b")


def test_the_systemd_host_refuses_a_name_that_is_not_a_target(monkeypatch):
    from dreamference.advisor.systemd_host import SystemdHost

    called = []
    monkeypatch.setattr(subprocess, "run", lambda *a, **k: called.append(a))
    with pytest.raises(ValueError):
        SystemdHost().set_default_target("--force")
    SystemdHost().set_default_target("graphical.target")
    assert called and called[0][0][-2:] == ["--", "graphical.target"]


def test_a_manifest_that_is_not_the_trusted_one_is_refused_and_the_temp_file_is_private(tmp_path):
    """F6: the trusted digest comes from outside the source; the part file is exclusive and 0600."""
    from dreamference.advisor.manifest_entry import ManifestEntry
    from dreamference.advisor.model_hash_error import ModelHashError
    from dreamference.advisor.store import ModelStore

    data = b"weights"
    entry = ManifestEntry("w.bin", hashlib.sha256(data).hexdigest())

    class Source:
        def manifest(self):
            return [entry]

        def open(self, name):
            assert next((tmp_path / "model").glob(".w.bin.*.part")).stat().st_mode & 0o077 == 0
            yield data

    with pytest.raises(ModelHashError):
        ModelStore(tmp_path / "bad", trusted_manifest_digest="0" * 64).fetch(Source(), 0)
    good = ModelStore.manifest_digest([entry])
    assert ModelStore(tmp_path, trusted_manifest_digest=good).fetch(Source(), 0) == ["w.bin"]
