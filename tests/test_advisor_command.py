"""`ragon-admin advisor {setup,status,remove,text-only}` against a stub engine and injected seams."""

import hashlib
import json
import os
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
from dreamference.advisor.link_authorization import STATE_REL
from dreamference.advisor.store import ModelStore
from dreamference.advisor.systemd_host import SystemdHost
from dreamference.advisor.windows_service_manager import WindowsServiceManager
from dreamference.cli import advisor_command, dreamference_cli_controller
from dreamference.cli.advisor_command import AdvisorCommand
from dreamference.node.node_certificate import NodeCertificate
from dreamference.node.node_pairing import NodePairing
from dreamference.node.node_serve import NodeServe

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
    assert run(env, "text-only", "off") == 0
    assert env.system.sets == []


def test_ad1_f5_a_bad_peer_is_dropped_and_the_real_host_refuses_a_bad_target(tmp_path):
    root = tmp_path / "a"
    root.mkdir()
    (root / "state.json").write_text(json.dumps({"installed": True, "peer": "--peer=evil;rm"}))
    assert AdvisorState.read(root).peer == ""
    with pytest.raises(ValueError):
        SystemdHost().set_default_target("--root=/tmp/x")
    AdvisorState(installed=True, previous_target=DESKTOP, peer="spark-1").write(root)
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


# ---- the link files, the recorded endpoint and its binding ---------------------------------


def test_setup_writes_the_link_files_remove_deletes_them_and_setup_again_renews(env, capsys):
    assert run(env, "setup", "--half", "0", "--peer", "p") == 0
    key, peers = env.root / "link.key", env.root / "link.peers"
    assert key.read_text() == "PRIVATE-OWN" and key.stat().st_mode & 0o777 == 0o600
    assert peers.read_text() == "ssh-ed25519 AAAApeer\n"
    assert run(env, "remove") == 0
    assert not key.exists() and not peers.exists()
    env.keys.peer_key = "ssh-ed25519 AAAArepaired"
    assert run(env, "setup", "--half", "0", "--peer", "p") == 0
    assert peers.read_text() == "ssh-ed25519 AAAArepaired\n"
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


def _stage_program(path: Path) -> None:
    path.write_bytes(b"stage program")
    path.chmod(0o755)


class FakeWindowsSCM:
    """Track registration, running state and model ACLs without spawning processes."""

    SID = "S-1-5-80-1-2-3-4-5"

    def __init__(self) -> None:
        self.commands: list[list[str]] = []
        self.image: str | None = None
        self.running = False
        self.fail: str | None = None
        self.keep_registration = False
        self.grants: set[str] = set()

    def run(self, args, *, check, capture_output, encoding, errors, timeout):
        assert check and capture_output and encoding == "utf-8" and errors == "replace"
        assert timeout == 30
        self.commands.append(args)
        tool = Path(args[0]).name
        if tool == "sc.exe":
            out = self._sc(args)
        elif tool == "icacls.exe":
            out = self._icacls(args)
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

    def _icacls(self, args):
        model, operation, grant = args[1:]
        if operation == self.fail:
            raise subprocess.CalledProcessError(5, args)
        if operation == "/grant:r":
            assert self.image is not None
            assert grant == f"*{self.SID}:(OI)(CI)RX"
            self.grants.add(model)
        else:
            assert operation == "/remove:g"
            assert grant == f"*{self.SID}"
            self.grants.discard(model)
        return ""

    def _powershell(self, args):
        script = args[-1]
        if self.image is None or (self.fail is not None and self.fail in script):
            raise subprocess.CalledProcessError(1, args)
        if "Get-ItemPropertyValue" in script:
            return f"{self.image}\n"
        if "Start-Service" in script:
            self.running = True
        if "Stop-Service" in script:
            self.running = False
        return "Running\n" if self.running else "Stopped\n"


@pytest.fixture
def windows_scm(env, monkeypatch, tmp_path):
    env.windows = True
    env.windows_service = WindowsServiceManager()
    env.windows_pair_enabled = True
    env.system = BrokenSystem()
    env.engine = FailingEngine()
    scm = FakeWindowsSCM()
    monkeypatch.setenv("SYSTEMROOT", str(tmp_path))
    monkeypatch.setattr(subprocess, "run", scm.run)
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
    assert "advisor_windows_pair" in capsys.readouterr().out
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
    executable = tmp_path / "Synthetic Advisor.exe"
    _stage_program(executable)
    assert (
        run(
            env,
            "setup",
            "--half",
            str(half),
            "--peer",
            "stage-peer",
            "--service-executable",
            str(executable),
        )
        == 0
    )
    install = next(argv for argv in windows_scm.commands if argv[1] == "create")
    start = windows_scm.commands[-1]
    assert install[1:4] == ["create", "RagonAdvisor", "binPath="]
    assert install[4].startswith(f'"{executable}" --stage {half} --model-dir ')
    assert install[4].endswith(" --peer stage-peer")
    assert install[5:9] == ["start=", "demand", "obj=", r"NT SERVICE\RagonAdvisor"]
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
    executable = tmp_path / "stage.exe"
    _stage_program(executable)
    windows_scm.fail = "Start-Service"
    setup = ("setup", "--half", "0", "--peer", "stage-peer")
    assert run(env, *setup, "--service-executable", str(executable)) == 1
    assert "Sessions can continue without advice." in capsys.readouterr().out
    assert AdvisorState.read(env.root).installed

    windows_scm.fail = None
    assert run(env, *setup) == 0
    assert sum(argv[1] == "create" for argv in windows_scm.commands) == 1
    assert run(env, "status") == 0

    windows_scm.fail = "Get-Service"
    assert run(env, "status") == 1
    assert "Sessions can continue without advice." in capsys.readouterr().out


@pytest.fixture
def windows_setup(tmp_path):
    executable = tmp_path / "Synthetic Advisor.exe"
    _stage_program(executable)
    return ("setup", "--half", "0", "--peer", "stage-peer", "--service-executable", str(executable))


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
def test_windows_setup_recovers_existing_registration_without_state(
    env, windows_scm, windows_setup, state_contents
):
    assert run(env, *windows_setup) == 0
    state_path = env.root / "state.json"
    if state_contents is None:
        state_path.unlink()
    else:
        state_path.write_text(state_contents, encoding="utf-8")
    assert run(env, "status") == 1  # no record of what setup verified; the setup again writes one
    assert run(env, *windows_setup[:-2]) == 0
    assert run(env, "status") == 0
    assert AdvisorState.read(env.root).installed
    assert sum(argv[1] == "create" for argv in windows_scm.commands) == 1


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
    (grant,) = [argv for argv in windows_scm.commands if argv[0].endswith("icacls.exe")]
    assert grant[1:] == [
        str((env.root / "model").resolve()),
        "/grant:r",
        f"*{windows_scm.SID}:(OI)(CI)RX",
    ]
    assert windows_scm.commands.index(grant) < next(
        i for i, argv in enumerate(windows_scm.commands) if "Start-Service" in argv[-1]
    )
    assert run(env, "remove") == 0
    revoke = [argv for argv in windows_scm.commands if argv[0].endswith("icacls.exe")][-1]
    assert revoke[1:] == [grant[1], "/remove:g", f"*{windows_scm.SID}"]
    assert not windows_scm.grants


def test_windows_acl_failure_blocks_setup_and_allows_retry(env, windows_scm, windows_setup, capsys):
    windows_scm.fail = "/grant:r"
    assert run(env, *windows_setup) == 1
    assert "grant model access" in capsys.readouterr().out
    assert not AdvisorState.read(env.root).installed
    assert not windows_scm.running
    assert all("Start-Service" not in argv[-1] for argv in windows_scm.commands)
    windows_scm.fail = None
    assert run(env, *windows_setup[:-2]) == 0
    assert windows_scm.running
    assert sum(argv[1] == "create" for argv in windows_scm.commands) == 1
    windows_scm.fail = "/remove:g"
    assert run(env, "remove", "--purge") == 1
    assert "revoke model access" in capsys.readouterr().out
    assert windows_scm.image is not None
    assert model_files(env)
    windows_scm.fail = None
    assert run(env, "remove", "--purge") == 0


@pytest.mark.parametrize("peer", ["-x", "two words"])
def test_windows_refuses_bad_peer_before_probing_or_installing(
    env, windows_scm, windows_setup, peer, monkeypatch, capsys
):
    def unexpected_probe(_peer):
        pytest.fail("invalid peer reached the probe")

    monkeypatch.setattr(env.probe, "measure", unexpected_probe)
    assert run(env, *windows_setup[:3], f"--peer={peer}", *windows_setup[-2:]) == 1
    assert "Invalid Advisor peer" in capsys.readouterr().out
    assert env.source.served == []
    assert windows_scm.commands == []


def test_windows_controller_dispatches_lifecycle(monkeypatch, tmp_path):
    config = tmp_path / "ragon.toml"
    executable = tmp_path / "Synthetic Advisor.exe"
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
        ["setup", "--half", "1", "--peer", "stage-peer", "--service-executable", str(executable)],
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


class NoKeys:
    def private_key(self):
        pytest.fail("Windows read the link key")

    def peer_public(self, peer):
        return "ssh-ed25519 AAAApeer"


def test_windows_needs_no_engine_program_or_private_key_and_remove_forgets_the_setup(
    env, windows_scm, windows_setup, capsys
):
    env.engine, env.keys = NoEngineProgram(), NoKeys()
    assert run(env, "status") == 3
    assert run(env, *windows_setup) == 0
    assert run(env, "status") == 0
    assert "not available" not in capsys.readouterr().out
    state = AdvisorState.read(env.root)
    assert state.files and state.build and state.manifest == env.manifest_sha256
    state.url = "http://127.0.0.1:8730"
    state.write(env.root)
    assert (env.root / "link.peers").read_text() == "ssh-ed25519 AAAApeer\n"
    assert run(env, "remove") == 0
    assert not (env.root / "link.peers").exists()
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
    program = Path(windows_setup[-1])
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
    assert "Windows service: running" in out
    assert ("Run the setup again" in out) == (loss != "none")
    assert ("model: incomplete" in out) == (loss in ("weight", "record"))
    assert ("The stage program is missing" in out) == ("program" in loss)
    if (
        "program" in loss
    ):  # the setup again records the program that is there, or says there is none
        assert run(env, *windows_setup[:-2]) == (1 if loss == "program" else 0)
        assert run(env, "status") == (1 if loss == "program" else 0)


@pytest.fixture
def windows_pair(env, windows_scm, windows_setup, monkeypatch):
    """A Windows stage set up with the paired node `stage-peer`, in the box's own advisor folder."""
    env.root = Path.home() / STATE_REL
    record = {"name": "stage-peer", "node": "a" * 32}
    env.peer_id = lambda peer: record["node"]
    assert run(env, *windows_setup) == 0
    NodePairing._save(record)
    monkeypatch.setattr(NodeCertificate, "withdraw", lambda *_: True)
    return record


@pytest.mark.parametrize("confirm", [False, True])
def test_windows_stage_lives_until_the_unpairing_is_confirmed(
    env, windows_scm, windows_pair, monkeypatch, confirm
):
    monkeypatch.setattr(
        NodePairing,
        "run",
        lambda *a, **k: subprocess.CompletedProcess([], 0 if confirm else 255),
    )
    message = NodePairing.forget(windows_pair)
    assert bool(message) == (not confirm)
    assert NodePairing.record_path(windows_pair["node"]).exists() == (not confirm)
    assert AdvisorState.read(env.root).installed == (not confirm)
    assert windows_scm.running == (not confirm)
    assert (windows_scm.image is None) == confirm and bool(windows_scm.grants) == (not confirm)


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
    auth.write_text(NodePairing.authorized_line(key, f"node serve-job --key {tag}") + "\n")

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
    assert len(asked) == (0 if incoming else 1)


def test_windows_setup_that_stops_halfway_is_still_found_by_an_unpairing(
    env, windows_scm, windows_setup, monkeypatch
):
    env.root = Path.home() / STATE_REL
    env.peer_id = lambda peer: "a" * 32
    windows_scm.fail = "/grant:r"
    assert run(env, *windows_setup) == 1
    assert windows_scm.image is not None and not AdvisorState.read(env.root).installed
    windows_scm.fail = None
    record = {"name": "renamed since", "node": "a" * 32}
    NodePairing._save(record)
    assert NodePairing.forget(record, ask_node=False) == ""
    assert windows_scm.image is None
