"""Benchmark verdicts, paired inputs, and the form checks shared by the comparison CLIs."""

import importlib.util
import json
import subprocess
import sys
from pathlib import Path

import pytest

SCRIPT = Path(__file__).resolve().parent.parent / "scripts" / "swe_bench_verdict.py"
spec = importlib.util.spec_from_file_location("swe_bench_verdict", SCRIPT)
verdict = importlib.util.module_from_spec(spec)
spec.loader.exec_module(verdict)

IDS = [f"repo__r-{n}" for n in range(100)]


def write(path: Path, resolved: set[str], ids=IDS) -> Path:
    """A grading record over `ids`."""
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(
        json.dumps(
            {"benchmark_form": "standard", "results": {i: {"resolved": i in resolved} for i in ids}}
        ),
        encoding="utf-8",
    )
    return path


def slice_file(tmp_path: Path, ids=IDS) -> Path:
    path = tmp_path / "slice.txt"
    path.write_text("# a slice\n" + "\n".join(ids) + "\n", encoding="utf-8")
    return path


def run(tmp_path, base, cand, *extra):
    return verdict.main(
        [
            "--slice", str(slice_file(tmp_path)),
            "--baseline", str(base),
            "--candidate", str(cand),
            *extra,
        ]
    )  # fmt: skip


def test_equal_runs_pass(tmp_path, capsys):
    resolved = set(IDS[:50])
    base = write(tmp_path / "b.json", resolved)
    cand = write(tmp_path / "c.json", resolved)
    assert run(tmp_path, base, cand) == verdict.PASS
    assert capsys.readouterr().out.startswith("PASS")


def test_clearly_worse_candidate_fails(tmp_path, capsys):
    base = write(tmp_path / "b.json", set(IDS[:60]))
    cand = write(tmp_path / "c.json", set(IDS[:40]))
    assert run(tmp_path, base, cand) == verdict.FAIL
    assert capsys.readouterr().out.startswith("HOLD")


def test_small_loss_inside_the_margin_with_noise_still_decided_by_the_statistic(tmp_path):
    counts = {
        "n": 100, "both": 50, "baseline_only": 5, "candidate_only": 3, "neither": 42,
        "baseline_resolved": 55, "candidate_resolved": 53, "outside_slice": 0,
    }  # fmt: skip
    result = verdict.verdict(counts, margin=3, alpha=0.05)
    assert result["difference"] == pytest.approx(-0.02)
    assert not result["passed"]  # -2 against -3 is not significantly above the margin
    better = verdict.verdict({**counts, "baseline_only": 0, "candidate_only": 10}, 3, 0.05)
    assert better["passed"] and better["p"] < 0.05


def test_no_discordant_pair_is_a_pass_and_a_full_margin_loss_a_fail():
    base = {"n": 100, "both": 10, "baseline_only": 0, "candidate_only": 0, "neither": 90}
    assert verdict.verdict(base, 3, 0.05)["passed"]
    lost = {**base, "both": 0, "baseline_only": 3, "neither": 97}
    assert not verdict.verdict(lost, 3, 0.05)["passed"]


def test_a_runs_several_reports_are_unioned_and_the_latest_wins(tmp_path):
    base = write(tmp_path / "b.json", set(IDS[:50]))
    first = write(tmp_path / "c" / "eval" / "1" / "grading.json", set(IDS[:50]), IDS[:60])
    # shard two covers the rest; a regrade of the first ten flips them to unresolved
    write(tmp_path / "c" / "eval" / "2" / "grading.json", set(), IDS[:10])
    write(tmp_path / "c" / "eval2" / "grading.json", set(IDS[:50]), IDS[60:])
    assert first.exists()
    merged = verdict.load_run([tmp_path / "c"])
    assert len(merged) == 100
    assert not any(merged[i] for i in IDS[:10]) and all(merged[i] for i in IDS[10:50])
    assert run(tmp_path, base, tmp_path / "c") == verdict.FAIL


def test_resolved_ids_summaries_are_read(tmp_path):
    path = tmp_path / "r.json"
    path.write_text(json.dumps({"instances": IDS, "resolved_ids": IDS[:30]}), encoding="utf-8")
    results = verdict.report_results(path)
    assert sum(results.values()) == 30 and len(results) == 100


def test_mismatched_sets_are_an_error_naming_the_missing(tmp_path, capsys):
    base = write(tmp_path / "b.json", set(IDS[:50]))
    cand = write(tmp_path / "c.json", set(IDS[:50]), IDS[:90])
    assert run(tmp_path, base, cand) == verdict.ERROR
    assert "candidate lacks 10" in capsys.readouterr().err


def test_extra_instances_outside_the_slice_are_ignored_and_counted(tmp_path):
    extra = [*IDS, "other__o-1"]
    base = write(tmp_path / "b.json", set(IDS[:50]), extra)
    cand = write(tmp_path / "c.json", set(IDS[:50]), IDS)
    counts = verdict.paired(
        verdict.read_slice(slice_file(tmp_path)), verdict.load_run([base]), verdict.load_run([cand])
    )
    assert counts["outside_slice"] == 1 and counts["n"] == 100


def test_unreadable_and_empty_inputs_are_errors(tmp_path):
    (tmp_path / "bad.json").write_text("{nope", encoding="utf-8")
    ok = write(tmp_path / "ok.json", set())
    assert run(tmp_path, tmp_path / "bad.json", ok) == verdict.ERROR
    assert run(tmp_path, tmp_path / "missing.json", ok) == verdict.ERROR
    (tmp_path / "empty").mkdir()
    assert run(tmp_path, tmp_path / "empty", ok) == verdict.ERROR


def test_candidate_commit_is_recorded_lowercased_in_the_json_verdict(tmp_path, capsys):
    base = write(tmp_path / "b.json", set(IDS[:50]))
    cand = write(tmp_path / "c.json", set(IDS[:50]))
    commit = "ABCDEF0123" * 4
    assert run(tmp_path, base, cand, "--json", "--candidate-commit", f" {commit} ") == verdict.PASS
    assert json.loads(capsys.readouterr().out)["candidate_commit"] == commit.lower()


def test_no_candidate_commit_leaves_the_verdict_without_the_key(tmp_path, capsys):
    base = write(tmp_path / "b.json", set(IDS[:50]))
    cand = write(tmp_path / "c.json", set(IDS[:50]))
    assert run(tmp_path, base, cand, "--json") == verdict.PASS
    assert "candidate_commit" not in json.loads(capsys.readouterr().out)


@pytest.mark.parametrize("bad", ["abc1234", "g" * 40, "a" * 41])
def test_a_short_or_malformed_candidate_commit_is_an_error_before_any_grading(
    tmp_path, capsys, bad
):
    missing = tmp_path / "absent.json"  # never read: the commit check comes first
    assert run(tmp_path, missing, missing, "--candidate-commit", bad) == verdict.ERROR
    assert "full 40-digit commit id" in capsys.readouterr().err


def _form_report(root, ids, *, manifest=None, grading=None):
    root.mkdir(parents=True)
    if manifest is not None:
        (root / "manifest.json").write_text(
            json.dumps({"instances": ids, **manifest}), encoding="utf-8"
        )
    path = root / "eval" / "1" / "grading.json"
    path.parent.mkdir(parents=True)
    path.write_text(
        json.dumps({"results": {i: {"resolved": True} for i in ids}, **(grading or {})}),
        encoding="utf-8",
    )
    return path


def _verdict_cli(tmp_path, baseline, candidate, *flags):
    return subprocess.run(
        [
            sys.executable,
            str(SCRIPT),
            "--slice",
            str(slice_file(tmp_path)),
            "--baseline",
            *map(str, baseline),
            "--candidate",
            *map(str, candidate),
            *flags,
        ],
        capture_output=True,
        text=True,
        check=False,
    )


@pytest.mark.parametrize("mixed_side", ["neither", "baseline", "candidate", "both"])
def test_verdict_refuses_mixed_forms(tmp_path, mixed_side):
    standard = _form_report(tmp_path / "single", IDS, grading={"benchmark_form": "standard"})
    parallel = _form_report(tmp_path / "double", IDS, manifest={"parallelism": 2})
    baseline = [standard, parallel] if mixed_side in ("baseline", "both") else [standard]
    candidate = [standard, parallel] if mixed_side in ("candidate", "both") else [parallel]
    # The candidate finishes with the standard report so a last-report-only check misses the mix.
    if mixed_side == "candidate":
        candidate.reverse()
    result = _verdict_cli(tmp_path, baseline, candidate)
    assert result.returncode == 2, result.stdout + result.stderr
    assert all(
        word in result.stderr.lower() for word in ("standard", "parallel 2", "--allow-mixed-forms")
    )


@pytest.mark.parametrize(
    ("manifest", "grading"),
    [
        pytest.param({}, {}, id="missing"),
        pytest.param({"parallelism": 0}, {}, id="zero"),
        pytest.param({"parallelism": "2"}, {}, id="string"),
        pytest.param({"parallelism": True}, {}, id="boolean"),
        pytest.param({}, {"benchmark_form": "parallel 0"}, id="bad-label"),
    ],
)
def test_verdict_refuses_an_unknown_form(tmp_path, manifest, grading):
    standard = _form_report(tmp_path / "single", IDS, grading={"benchmark_form": "standard"})
    unknown = _form_report(tmp_path / "unknown", IDS, manifest=manifest, grading=grading)
    result = _verdict_cli(tmp_path, [standard], [unknown])
    assert result.returncode == 2, result.stdout + result.stderr
    assert "benchmark form" in result.stderr.lower()
    assert "unknown" in result.stderr.lower()


def test_verdict_receipt_names_explicit_and_legacy_forms(tmp_path):
    explicit = _form_report(tmp_path / "explicit", IDS, grading={"benchmark_form": "parallel 3"})
    legacy = _form_report(tmp_path / "legacy", IDS, manifest={"parallelism": 3})
    result = _verdict_cli(tmp_path, [explicit], [legacy], "--json")
    assert result.returncode == 0, result.stderr
    receipt = json.loads(result.stdout)
    assert receipt["passed"] is True
    assert receipt.get("baseline_forms") == ["parallel 3"], "receipt must label the baseline"
    assert receipt.get("candidate_forms") == ["parallel 3"], "receipt must label the legacy run"


def test_verdict_marks_an_allowed_mixed_form_comparison(tmp_path):
    standard = _form_report(tmp_path / "single", IDS, grading={"benchmark_form": "standard"})
    parallel = _form_report(tmp_path / "double", IDS, manifest={"parallelism": 2})
    result = _verdict_cli(tmp_path, [standard], [parallel], "--allow-mixed-forms")
    assert result.returncode == 0, result.stderr
    assert result.stdout.startswith("PASS")
    assert all(word in result.stdout.lower() for word in ("mixed", "standard", "parallel 2"))
    result = _verdict_cli(tmp_path, [standard], [parallel], "--allow-mixed-forms", "--json")
    assert result.returncode == 0, result.stderr
    receipt = json.loads(result.stdout)
    assert receipt["passed"] is True
    assert receipt["baseline_forms"] == ["standard"]
    assert receipt["candidate_forms"] == ["parallel 2"]


@pytest.fixture
def compare_inputs(tmp_path):
    experiments = tmp_path / "experiments"
    verified = [f"repo__r-{n}" for n in range(500)]
    for name, solved in [("first", verified[:325]), ("second", verified[140:])]:
        directory = experiments / "evaluation" / "verified" / name
        directory.mkdir(parents=True)
        details = {i: {"resolved": i in solved} for i in verified}
        (directory / "per_instance_details.json").write_text(json.dumps(details), encoding="utf-8")
    ids = [verified[0], verified[1], verified[-1]]
    subset = tmp_path / "subset.txt"
    subset.write_text("\n".join(ids) + "\n", encoding="utf-8")
    for name, count in (("single", 1), ("double", 2), ("triple", 3), ("unknown", 0)):
        _form_report(tmp_path / name, ids, manifest={"parallelism": count})
    return [
        sys.executable,
        str(SCRIPT.with_name("swe_bench_compare.py")),
        "--experiments",
        str(experiments),
        "--runs-dir",
        str(tmp_path),
        "--subset",
        str(subset),
    ]


@pytest.mark.parametrize(
    ("first", "second", "forms"),
    [
        ("single", "double", ("standard", "parallel 2")),
        ("double", "triple", ("parallel 2", "parallel 3")),
    ],
)
def test_compare_refuses_a_mixed_form_comparison(compare_inputs, first, second, forms):
    result = subprocess.run(
        [*compare_inputs, "--run", first, "--run", second],
        capture_output=True,
        text=True,
        check=False,
    )
    assert result.returncode == 2, f"compare accepted {forms}: {result.stderr}"
    assert all(form in result.stderr.lower() for form in (*forms, "--allow-mixed-forms"))
    assert "### Local runs" not in result.stdout


def test_compare_refuses_an_unknown_form(compare_inputs):
    result = subprocess.run(
        [*compare_inputs, "--run", "unknown", "--run", "single"],
        capture_output=True,
        text=True,
        check=False,
    )
    assert result.returncode == 2, f"compare accepted unknown benchmark form: {result.stderr}"
    assert "benchmark form" in result.stderr.lower()
    assert "unknown" in result.stderr.lower()


def test_compare_marks_an_allowed_mixed_form_comparison(compare_inputs, tmp_path):
    summary = tmp_path / "comparison.json"
    result = subprocess.run(
        [
            *compare_inputs,
            "--run",
            "single",
            "--run",
            "double",
            "--allow-mixed-forms",
            "--json",
            str(summary),
        ],
        capture_output=True,
        text=True,
        check=False,
    )
    assert result.returncode == 0, result.stderr
    assert all(word in result.stdout.lower() for word in ("mixed", "standard", "parallel 2"))
    runs = json.loads(summary.read_text(encoding="utf-8"))[0]["runs"]
    assert runs["single"]["benchmark_form"] == "standard"
    assert runs["double"]["benchmark_form"] == "parallel 2"


# A manifest says a form by its label, its old merge's shards, or its parallelism.
_CONTRADICTIONS = [
    ({"parallelism": 3}, "standard"),
    ({"parallelism": 1}, "parallel 3"),
    ({"benchmark_form": "parallel 2"}, "standard"),
]


@pytest.mark.parametrize(("manifest", "named"), _CONTRADICTIONS)
def test_verdict_refuses_a_form_its_manifest_contradicts(tmp_path, manifest, named):
    report = _form_report(
        tmp_path / "said", IDS, manifest=manifest, grading={"benchmark_form": named}
    )
    other = _form_report(tmp_path / "other", IDS, grading={"benchmark_form": named})
    result = _verdict_cli(tmp_path, [report], [other])
    assert result.returncode != 0, result.stdout
    assert "benchmark form unknown" in result.stderr


@pytest.mark.parametrize(("manifest", "named"), _CONTRADICTIONS)
def test_compare_refuses_a_form_its_manifest_contradicts(compare_inputs, tmp_path, manifest, named):
    ids = (tmp_path / "subset.txt").read_text(encoding="utf-8").split()
    _form_report(tmp_path / "said", ids, manifest=manifest, grading={"benchmark_form": named})
    result = subprocess.run(
        [*compare_inputs, "--run", "said", "--run", "single"],
        capture_output=True,
        text=True,
        check=False,
    )
    assert result.returncode == 2, result.stderr
    assert "unknown" in result.stderr.lower()


def _old_merge(*counts):
    """A merged run's manifest as written before it named a form: the largest count won."""
    return {"parallelism": max(counts), "shards": [{"parallelism": count} for count in counts]}


def test_verdict_refuses_an_old_merge_of_unlike_shards(tmp_path):
    merged = _form_report(tmp_path / "merged", IDS, manifest=_old_merge(1, 3))
    parallel = _form_report(tmp_path / "three", IDS, manifest={"parallelism": 3})
    result = _verdict_cli(tmp_path, [merged], [parallel])
    assert result.returncode != 0, result.stdout
    assert "benchmark form unknown" in result.stderr


def test_compare_refuses_an_old_merge_of_unlike_shards(compare_inputs, tmp_path):
    ids = (tmp_path / "subset.txt").read_text(encoding="utf-8").split()
    _form_report(tmp_path / "merged", ids, manifest=_old_merge(1, 3))
    result = subprocess.run(
        [*compare_inputs, "--run", "merged", "--run", "triple"],
        capture_output=True,
        text=True,
        check=False,
    )
    assert result.returncode == 2, result.stderr
    assert "unknown" in result.stderr.lower()


def _unlike_merge(kind):
    """A manifest of a run merged from shards of different forms, with the label to put on it."""
    if kind == "old-parallel":
        return _old_merge(1, 3), "parallel 3"
    if kind == "old-standard":
        return _old_merge(1, 3), "standard"
    if kind == "named":
        return {**_old_merge(1, 3), "benchmark_form": "unknown"}, "parallel 3"
    # A merge of merges: the shards' counts look alike, only the written form remembers.
    return {**_old_merge(3, 3), "benchmark_form": "unknown"}, "parallel 3"


_UNLIKE_MERGES = ("old-parallel", "old-standard", "named", "of-merges")
_LABEL_BUG = "bug #5427: a label on the grading overrides a merge of unlike shards"


@pytest.mark.xfail(strict=True, reason=_LABEL_BUG)
@pytest.mark.parametrize("kind", _UNLIKE_MERGES)
def test_verdict_refuses_an_unlike_merge_whose_grading_is_labelled(tmp_path, kind):
    manifest, label = _unlike_merge(kind)
    grading = {"benchmark_form": label}
    merged = _form_report(tmp_path / "merged", IDS, manifest=manifest, grading=grading)
    other = _form_report(tmp_path / "other", IDS, grading=grading)
    result = _verdict_cli(tmp_path, [merged], [other])
    assert result.returncode != 0, result.stdout
    assert "benchmark form unknown" in result.stderr


@pytest.mark.xfail(strict=True, reason=_LABEL_BUG)
@pytest.mark.parametrize("kind", _UNLIKE_MERGES)
def test_compare_refuses_an_unlike_merge_whose_grading_is_labelled(compare_inputs, tmp_path, kind):
    ids = (tmp_path / "subset.txt").read_text(encoding="utf-8").split()
    manifest, label = _unlike_merge(kind)
    _form_report(tmp_path / "merged", ids, manifest=manifest, grading={"benchmark_form": label})
    other = "triple" if label == "parallel 3" else "single"
    result = subprocess.run(
        [*compare_inputs, "--run", "merged", "--run", other],
        capture_output=True,
        text=True,
        check=False,
    )
    assert result.returncode == 2, result.stderr
    assert "unknown" in result.stderr.lower()


def test_verdict_takes_the_label_of_a_merge_of_equal_shards(tmp_path):
    grading = {"benchmark_form": "parallel 3"}
    merged = _form_report(tmp_path / "merged", IDS, manifest=_old_merge(3, 3), grading=grading)
    result = _verdict_cli(tmp_path, [merged], [merged], "--json")
    assert result.returncode == 0, result.stderr
    assert json.loads(result.stdout)["baseline_forms"] == ["parallel 3"]


@pytest.mark.parametrize(("count", "form"), [(1, "standard"), (3, "parallel 3")])
def test_verdict_keeps_the_form_of_an_old_merge_of_equal_shards(tmp_path, count, form):
    merged = _form_report(tmp_path / "merged", IDS, manifest=_old_merge(count, count))
    result = _verdict_cli(tmp_path, [merged], [merged], "--json")
    assert result.returncode == 0, result.stderr
    assert json.loads(result.stdout)["baseline_forms"] == [form]


@pytest.mark.parametrize("place", ["exports/day", "eval/latest", "evaluation/1"])
def test_verdict_ignores_a_manifest_above_a_report_outside_a_grading_series(tmp_path, place):
    root = tmp_path / "run"
    path = root / place / "report.json"
    path.parent.mkdir(parents=True)
    (root / "manifest.json").write_text(json.dumps({"parallelism": 3}), encoding="utf-8")
    path.write_text(json.dumps({"resolved_ids": IDS}), encoding="utf-8")
    other = _form_report(tmp_path / "other", IDS, manifest={"parallelism": 3})
    result = _verdict_cli(tmp_path, [path], [other])
    assert result.returncode != 0, result.stdout
    assert "benchmark form unknown" in result.stderr


def test_verdict_takes_the_manifest_of_a_named_grading_series(tmp_path):
    report = _form_report(tmp_path / "run", IDS, manifest={"parallelism": 3})
    series = tmp_path / "run" / "eval-drop-test-hunks" / "2" / "grading.json"
    series.parent.mkdir(parents=True)
    series.write_text(report.read_text(encoding="utf-8"), encoding="utf-8")
    result = _verdict_cli(tmp_path, [series], [report], "--json")
    assert result.returncode == 0, result.stderr
    assert json.loads(result.stdout)["baseline_forms"] == ["parallel 3"]


def test_verdict_takes_an_explicit_form_without_a_manifest(tmp_path):
    path = tmp_path / "report.json"
    path.write_text(
        json.dumps({"benchmark_form": "parallel 2", "resolved_ids": IDS}), encoding="utf-8"
    )
    result = _verdict_cli(tmp_path, [path], [path], "--json")
    assert result.returncode == 0, result.stderr
    assert json.loads(result.stdout)["baseline_forms"] == ["parallel 2"]
