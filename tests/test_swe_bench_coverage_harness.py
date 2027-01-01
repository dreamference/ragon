"""The harness wrapper's refusals: no venv, a failed install, a failed grading, the memory cap."""

import subprocess
from pathlib import Path

import pytest

from dreamference.swe_bench import swe_bench_harness as module
from dreamference.swe_bench.swe_bench_docker import SweBenchDocker
from dreamference.swe_bench.swe_bench_harness import SweBenchHarness


def done(code=0, out="", err=""):
    return subprocess.CompletedProcess([], code, out, err)


def test_no_virtualenv_means_no_installed_version():
    assert SweBenchHarness.installed_version() is None


def test_install_gives_up_when_the_virtualenv_cannot_be_created(monkeypatch, capsys):
    seen = []
    monkeypatch.setattr(
        SweBenchHarness,
        "execute",
        classmethod(lambda cls, cmd, **kw: seen.append(cmd) or done(1, err="no venv")),
    )
    assert SweBenchHarness.install() is False
    assert len(seen) == 1  # no pip call after the failed venv
    assert "Could not create" in capsys.readouterr().out


def test_install_reports_a_failed_pip_install(monkeypatch, capsys):
    monkeypatch.setattr(SweBenchHarness, "installed_version", classmethod(lambda cls: None))
    python = module.Path(SweBenchHarness.tool("python"))
    python.parent.mkdir(parents=True, exist_ok=True)
    python.write_text("", encoding="utf-8")
    monkeypatch.setattr(
        SweBenchHarness, "execute", classmethod(lambda cls, cmd, **kw: done(1, err="boom"))
    )
    assert SweBenchHarness.install() is False
    assert "pip install swebench==" in capsys.readouterr().out


def test_swe_bench_harness_install_skips_a_current_venv_and_confirms_a_fresh_install(monkeypatch):
    wanted = module.swe_bench_settings.HARNESS_VERSION
    python = module.Path(SweBenchHarness.tool("python"))
    python.parent.mkdir(parents=True, exist_ok=True)
    python.write_text("", encoding="utf-8")
    module.Path(SweBenchHarness.tool("patchelf")).write_text("", encoding="utf-8")
    seen = []
    versions = iter([wanted, None, wanted])
    monkeypatch.setattr(
        SweBenchHarness, "installed_version", classmethod(lambda cls: next(versions))
    )
    monkeypatch.setattr(
        SweBenchHarness, "execute", classmethod(lambda cls, cmd, **kw: seen.append(cmd) or done())
    )
    assert SweBenchHarness.install() is True
    assert seen == []  # already installed: no subprocess
    module.Path(SweBenchHarness.tool("patchelf")).unlink()
    assert SweBenchHarness.install() is True
    assert len(seen) == 1 and f"swebench=={wanted}" in seen[0]


def test_a_nonzero_harness_exit_is_reported_and_returned_as_false(monkeypatch, tmp_path, capsys):
    monkeypatch.setattr(
        SweBenchHarness, "execute", classmethod(lambda cls, cmd, **kw: done(3, "out", "err"))
    )
    ok = SweBenchHarness.evaluate(
        tmp_path / "w", tmp_path / "d.jsonl", "r-1", ["a__a-1"], None, 1, 60
    )
    assert ok is False
    assert "swebench eval exited 3" in capsys.readouterr().out
    assert (tmp_path / "w" / "harness-r-1.log").read_text(encoding="utf-8") == "outerr"


def test_missing_snapshot_gives_no_rows_and_no_metadata():
    assert SweBenchHarness.rows("verified") == []
    assert SweBenchHarness.dataset_meta("verified") == {}


class StopAfter:
    """An event that is set after a number of waits."""

    def __init__(self, waits):
        self.waits = waits

    def wait(self, seconds):
        self.waits -= 1
        return self.waits < 0


def test_only_containers_of_this_grading_get_a_memory_cap_and_only_once(monkeypatch):
    calls = []

    def fake_run(args, timeout=None, input_text=None):
        calls.append(args)
        if args[0] == "ps":
            return done(0, "sweb.eval.a.run1 sweb.eval.b.other sweb.eval.c.run1\n")
        return done()

    monkeypatch.setattr(SweBenchDocker, "run", classmethod(lambda cls, *a, **k: fake_run(*a, **k)))
    SweBenchHarness._cap_containers("run1", "8g", StopAfter(2))
    updates = [c for c in calls if c[0] == "update"]
    assert [c[-1] for c in updates] == ["sweb.eval.a.run1", "sweb.eval.c.run1"]
    assert all(c[:5] == ["update", "--memory", "8g", "--memory-swap", "8g"] for c in updates)


def test_swe_bench_harness_download_dataset_reports_a_failed_dump_and_returns_none(
    monkeypatch, capsys
):
    monkeypatch.setattr(
        SweBenchHarness, "execute", classmethod(lambda cls, cmd, **kw: done(1, "", "no network"))
    )
    assert SweBenchHarness.download_dataset("lite", force=True) is None
    assert "Could not download lite: no network" in capsys.readouterr().out


def test_a_failed_memory_update_is_retried_until_it_succeeds(monkeypatch):
    updates = []

    def fake_run(cls, args, **kwargs):
        if args[0] == "ps":
            return done(out="sweb.eval.a.run1\n")
        updates.append(args)
        return done(124 if len(updates) == 1 else 0)

    monkeypatch.setattr(SweBenchDocker, "run", classmethod(fake_run))
    SweBenchHarness._cap_containers("run1", "8g", StopAfter(3))
    assert updates == [["update", "--memory", "8g", "--memory-swap", "8g", "sweb.eval.a.run1"]] * 2


@pytest.mark.xfail(strict=True, reason="bug #6897: corrupt metadata aborts dataset setup")
def test_download_repairs_corrupt_cached_metadata(monkeypatch):
    snapshot = SweBenchHarness.snapshot_path("lite")
    snapshot.parent.mkdir(parents=True, exist_ok=True)
    snapshot.write_text('{"instance_id": "old"}\n', encoding="utf-8")
    metadata = snapshot.with_suffix(".meta.json")
    metadata.write_text("{", encoding="utf-8")
    dump = '{"revision": "new", "rows": 1}\n{"instance_id": "new"}\n'
    monkeypatch.setattr(
        SweBenchHarness, "execute", classmethod(lambda cls, *a, **k: done(out=dump))
    )

    meta = SweBenchHarness.download_dataset("lite")

    assert meta == SweBenchHarness.dataset_meta("lite")
    assert meta["revision"] == "new"
    assert SweBenchHarness.rows("lite") == [{"instance_id": "new"}]


@pytest.mark.xfail(strict=True, reason="bug #6897: failed metadata writes truncate the cache")
def test_download_keeps_cached_metadata_if_its_replacement_write_fails(monkeypatch):
    snapshot = SweBenchHarness.snapshot_path("lite")
    snapshot.parent.mkdir(parents=True, exist_ok=True)
    old_snapshot = '{"instance_id": "old"}\n'
    snapshot.write_text(old_snapshot, encoding="utf-8")
    metadata = snapshot.with_suffix(".meta.json")
    old_meta = '{"revision": "old", "rows": 1}\n'
    metadata.write_text(old_meta, encoding="utf-8")
    dump = '{"revision": "new", "rows": 1}\n{"instance_id": "new"}\n'
    monkeypatch.setattr(
        SweBenchHarness, "execute", classmethod(lambda cls, *a, **k: done(out=dump))
    )
    write_text = Path.write_text

    def interrupted(path, content, *args, **kwargs):
        if '"revision": "new"' in content:
            write_text(path, "{", encoding="utf-8")
            raise OSError("metadata write interrupted")
        return write_text(path, content, *args, **kwargs)

    monkeypatch.setattr(Path, "write_text", interrupted)
    with pytest.raises(OSError, match="metadata write interrupted"):
        SweBenchHarness.download_dataset("lite", force=True)
    assert metadata.read_text(encoding="utf-8") == old_meta
    assert snapshot.read_text(encoding="utf-8") == old_snapshot
