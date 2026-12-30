"""Run records and task lists with non-ASCII text, new (UTF-8) and old Windows (cp1252) ones."""

import importlib.util
import json
import locale
import subprocess
from pathlib import Path
from types import SimpleNamespace

import pytest

from dreamference.swe_bench import swe_bench_text
from dreamference.swe_bench.swe_bench_command import SweBenchCommand
from dreamference.swe_bench.swe_bench_harness import SweBenchHarness
from dreamference.swe_bench.swe_bench_image_cache import SweBenchImageCache
from dreamference.swe_bench.swe_bench_run_store import SweBenchRunStore
from dreamference.swe_bench.swe_bench_runner import SweBenchRunner

SCRIPTS = Path(__file__).resolve().parent.parent / "scripts"
PROMPT = "r\u00e9sum\u00e9 \u2014 caf\u00e9"


def _script(name: str):
    spec = importlib.util.spec_from_file_location(f"{name}_text_test", SCRIPTS / f"{name}.py")
    module = importlib.util.module_from_spec(spec)
    import sys

    sys.modules[spec.name] = module
    spec.loader.exec_module(module)
    return module


@pytest.fixture(params=["utf-8", "cp1252"])
def encoding(request, monkeypatch):
    monkeypatch.setattr(locale, "getencoding", lambda: "cp1252")
    return request.param


def test_read_text_decodes_both_encodings(tmp_path, encoding):
    path = tmp_path / "f.txt"
    path.write_bytes(PROMPT.encode(encoding))
    assert swe_bench_text.read_text(path) == PROMPT


def test_manifest_is_read_by_the_store_and_the_comparator(tmp_path, encoding):
    run = tmp_path / "run"
    (run / "eval" / "1").mkdir(parents=True)
    manifest = {"instances": ["a__b-1"], "prompt": PROMPT}
    (run / "manifest.json").write_bytes(json.dumps(manifest, ensure_ascii=False).encode(encoding))
    grading = {"results": {"a__b-1": {"resolved": True, "note": PROMPT}}}
    (run / "eval" / "1" / "grading.json").write_bytes(
        json.dumps(grading, ensure_ascii=False).encode(encoding)
    )
    assert SweBenchRunStore._read(run / "manifest.json") == manifest
    loaded = _script("swe_bench_compare").load_run(tmp_path, "run")
    assert loaded.config["prompt"] == PROMPT
    assert loaded.resolved == {"a__b-1"}


def test_task_list_with_a_non_ascii_comment(tmp_path, monkeypatch, encoding):
    tasks = tmp_path / "tasks.txt"
    tasks.write_bytes(f"# drawn for {PROMPT}\na__b-1\n".encode(encoding))
    monkeypatch.setattr(SweBenchHarness, "rows", lambda dataset: [{"instance_id": "a__b-1"}])
    assert SweBenchRunner.select("d", None, None, str(tasks)) == ["a__b-1"]
    assert _script("swe_bench_compare").read_task_file(tasks) == ["a__b-1"]
    assert _script("swe_bench_fresh").read_ids(tasks) == ["a__b-1"]


def test_a_drawn_list_is_read_by_shard_and_every_other_list_reader(tmp_path, monkeypatch, encoding):
    # U+00C1 in UTF-8 holds a byte that cp1252 does not define.
    comment = f"# drawn for \u00c1 {PROMPT}\n"
    ids = ["a__b-1", "a__b-2"]
    tasks = tmp_path / "tasks.txt"
    tasks.write_bytes((comment + "".join(f"{i}\n" for i in ids)).encode(encoding))
    monkeypatch.setattr(
        SweBenchHarness, "rows", lambda dataset: [{"instance_id": i, "repo": "a/b"} for i in ids]
    )
    out = tmp_path / "shards"
    assert SweBenchCommand.shard(tasks, 2, out, "d", [tasks]) == 0
    shards = sorted(out.iterdir())
    assert sorted(i for path in shards for i in _script("swe_bench_slice").read_ids(path)) == ids
    assert _script("swe_bench_slice").read_ids(tasks) == ids
    assert _script("swe_bench_verdict").read_slice(tasks) == ids
    settings = SimpleNamespace(image_cache_lists=[str(tasks)])
    assert len(SweBenchImageCache.cached_images(settings)) == 2


def test_run_records_are_read_by_the_verdict_and_the_chooser_test(tmp_path, encoding):
    grading = tmp_path / "grading.json"
    record = {"results": {"a__b-1": {"resolved": True, "note": PROMPT}}}
    grading.write_bytes(json.dumps(record, ensure_ascii=False).encode(encoding))
    assert _script("swe_bench_verdict").report_results(grading) == {"a__b-1": True}
    assert _script("swe_bench_chooser_test").read_json(grading) == record


def test_the_comparator_reads_the_harness_report_when_there_is_no_grading_record(
    tmp_path, encoding
):
    run = tmp_path / "run"
    (run / "eval" / "1").mkdir(parents=True)
    (run / "manifest.json").write_text(json.dumps({"instances": ["a__b-1"]}), encoding="utf-8")
    report = {"resolved_ids": ["a__b-1"], "note": f"\u00c1 {PROMPT}"}
    (run / "eval" / "1" / "result.json").write_bytes(
        json.dumps(report, ensure_ascii=False).encode(encoding)
    )
    assert _script("swe_bench_compare").load_run(tmp_path, "run").resolved == {"a__b-1"}


@pytest.mark.parametrize("kind", ["foreign", "tracked", "untracked", "clean"])
def test_fetch_refuses_a_dirty_or_foreign_tree(tmp_path: Path, kind: str) -> None:
    """The updater must refuse before fetching or resetting a caller's clone."""
    script = _script("swe_bench_compare")
    origin = tmp_path / "origin"
    target = tmp_path / "target"

    def git(directory: Path, *args: str) -> str:
        return subprocess.run(
            ["git", "-C", str(directory), *args],
            check=True,
            capture_output=True,
            text=True,
        ).stdout.strip()

    origin.mkdir()
    git(origin, "init", "-b", "main")
    tracked = origin / "evaluation/verified/example/metadata.yaml"
    tracked.parent.mkdir(parents=True)
    tracked.write_text("original\n", encoding="utf-8")
    git(origin, "add", ".")
    git(origin, "config", "user.name", "fixture")
    git(origin, "config", "user.email", "fixture@example.invalid")
    git(origin, "commit", "-m", "fixture")
    git(tmp_path, "clone", origin.as_uri(), str(target))
    git(target, "sparse-checkout", "set", "--no-cone", *script.SPARSE_PATTERNS)
    if kind != "foreign":
        git(target, "remote", "set-url", "origin", script.EXPERIMENTS_URL)
        git(target, "config", f"url.{origin.as_uri()}.insteadOf", script.EXPERIMENTS_URL)
    if kind == "tracked":
        (target / tracked.relative_to(origin)).write_text("local edit\n", encoding="utf-8")
    if kind == "untracked":
        (target / "untracked.txt").write_text("local file\n", encoding="utf-8")

    before = git(target, "status", "--porcelain")
    origin_before = git(target, "rev-parse", "origin/main")
    tracked.write_text("upstream update\n", encoding="utf-8")
    git(origin, "commit", "-am", "fixture update")
    if kind == "clean":
        script.fetch_experiments(target)
        assert git(target, "rev-parse", "HEAD") == git(origin, "rev-parse", "HEAD")
        assert (target / tracked.relative_to(origin)).read_text(
            encoding="utf-8"
        ) == "upstream update\n"
        return

    message = "SWE-bench/experiments" if kind == "foreign" else "uncommitted"
    with pytest.raises(SystemExit, match=message):
        script.fetch_experiments(target)
    assert git(target, "status", "--porcelain") == before
    assert git(target, "rev-parse", "origin/main") == origin_before
    if kind == "tracked":
        assert (target / tracked.relative_to(origin)).read_text(encoding="utf-8") == "local edit\n"
