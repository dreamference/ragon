"""The RBRB data file, its chart and the generator script."""

import importlib.util
import json
import re
from pathlib import Path
from types import ModuleType

from conftest import write_python_standin

ROOT = Path(__file__).resolve().parent.parent


def _load() -> ModuleType:
    spec = importlib.util.spec_from_file_location("rbrb_script", ROOT / "scripts" / "rbrb.py")
    assert spec is not None
    assert spec.loader is not None
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def _data() -> dict:
    return json.loads((ROOT / "docs" / "rbrb.json").read_text(encoding="utf-8"))


def test_schema() -> None:
    data = _data()
    assert set(data) == {"name", "unit", "weights", "method", "points", "quality"}
    assert data["weights"] == {"output": 1.0, "input": 0.25, "cache_read": 0.025}
    assert set(data["method"]) >= {"0", "1"}
    assert data["points"]
    keys = {
        "week", "from", "to", "ragon_generated_tokens", "other_generated_tokens",
        "rbrb_share", "notes", "method_version",
    }  # fmt: skip
    for point in data["points"]:
        assert (
            keys
            <= set(point)
            <= keys | {"ragon_tasks", "commits", "partial_note", "provisional", "target_pct"}
        )
        assert isinstance(point["ragon_generated_tokens"], int)
        assert isinstance(point["other_generated_tokens"], int)


def test_share_matches_counts() -> None:
    for point in _data()["points"]:
        total = point["ragon_generated_tokens"] + point["other_generated_tokens"]
        assert abs(point["rbrb_share"] - point["ragon_generated_tokens"] / total) < 5e-4


def _data_dir(tmp_path: Path, data: dict | None = None) -> Path:
    """A stand-in RBRB data checkout holding `data` (this tree's copy by default)."""
    root = tmp_path / "rbrb-data"
    (root / "docs").mkdir(parents=True)
    (root / "docs" / "rbrb.json").write_text(json.dumps(data or _data()), encoding="utf-8")
    return root


def test_the_files_are_written_into_the_data_checkout(tmp_path: Path) -> None:
    module = _load()
    root = _data_dir(tmp_path)
    assert module.main(["--data-dir", str(root)]) == 0
    assert (root / "images" / "rbrb.svg").read_text(encoding="utf-8") == module.render(_data())
    badge = (root / "images" / "rbrb-badge.svg").read_text(encoding="utf-8")
    assert badge == module.render_badge(_data())
    assert not list((ROOT / "images").glob("rbrb*"))  # the main tree carries no chart any more


def test_check_flag(tmp_path: Path) -> None:
    module = _load()
    root = _data_dir(tmp_path)
    assert module.main(["--check", "--data-dir", str(root)]) == 1  # nothing written yet
    assert module.main(["--data-dir", str(root)]) == 0
    assert module.main(["--check", "--data-dir", str(root)]) == 0


def test_the_data_checkout_defaults_to_the_cache(monkeypatch) -> None:
    module = _load()
    monkeypatch.delenv("RBRB_DATA_DIR", raising=False)
    assert module.data_dir() == Path.home() / ".cache" / "rbrb-data"
    monkeypatch.setenv("RBRB_DATA_DIR", "/elsewhere/rbrb")
    assert module.data_dir() == Path("/elsewhere/rbrb")


def test_ingest_writes_the_data_checkout_and_its_readme_block(tmp_path: Path, monkeypatch) -> None:
    module = _load()
    root = _data_dir(tmp_path, _w46())
    (root / "README.md").write_text(
        "# RBRB\n\n<!-- rbrb:latest -->\nold\n<!-- /rbrb:latest -->\n", encoding="utf-8"
    )
    export = tmp_path / "export.json"
    export.write_text(json.dumps(_export("2026-W47", 100, 900)), encoding="utf-8")
    refs: list[str] = []
    monkeypatch.setattr(module, "git_counts", lambda week, ref: refs.append(ref) or _COUNTS)
    argv = ["--ingest", str(export), "--data-dir", str(root), "--ref", "origin/main"]
    assert module.main(argv) == 0
    assert refs == ["origin/main"]
    written = json.loads((root / "docs" / "rbrb.json").read_text(encoding="utf-8"))
    assert [p["week"] for p in written["points"]] == ["2026-W46", "2026-W47"]
    readme = (root / "README.md").read_text(encoding="utf-8")
    assert "old" not in readme and "(2026-W47, closed)" in readme
    assert readme.endswith("<!-- /rbrb:latest -->\n")


def test_chart_has_two_lines_and_deterministic_badge() -> None:
    module = _load()
    data = _w46()
    data["quality"] = [
        {
            "week": "2026-W47",
            "ragon_reverted": 0,
            "ragon_commits": 6,
            "other_reverted": 5,
            "other_commits": 402,
        },
        {
            "week": "2026-W48",
            "ragon_reverted": 1,
            "ragon_commits": 10,
            "other_reverted": 4,
            "other_commits": 300,
        },
    ]
    svg = module.render(data)
    assert svg == module.render(data)
    assert svg.count("<polyline") == 2  # one point has no line; the band has two
    assert "Quality band" in svg
    assert module.revert_percent(data["quality"][1], "ragon") == 10.0


def test_badge_shows_the_latest_share() -> None:
    module = _load()
    badge = module.render_badge(_data())
    assert f"{module.share_percent(_data()['points'][-1]):.2f} %" in badge


def test_ingest_upserts_the_week_and_is_idempotent(tmp_path: Path) -> None:
    module = _load()
    data = _w46()
    export = {
        "week": "2026-W47",
        "ragon_generated": 100,
        "other_generated": 900,
        "ragon_tasks_attempted": 3,
        "ragon_tasks_landed": 2,
    }
    counts = {"ragon_commits": 4, "other_commits": 6, "ragon_reverted": 1, "other_reverted": 0}
    once = module.ingest(json.loads(json.dumps(data)), export, counts)
    twice = module.ingest(json.loads(json.dumps(once)), export, counts)
    assert once == twice
    assert [p["week"] for p in once["points"]] == ["2026-W46", "2026-W47"]
    new = once["points"][-1]
    assert (new["from"], new["to"], new["rbrb_share"]) == ("2026-11-16", "2026-11-22", 0.1)
    assert new["commits"] == {"ragon": 4, "all": 10}
    assert once["quality"][-1]["ragon_reverted"] == 1
    assert once["quality"][-1]["band"] == "undecided"
    assert "partial_note" in once["points"][0]
    assert "Latest value: **10.00 %** (2026-W47, closed)." in module.latest_line(once)
    module.render(once)  # the chart still renders with the new fields


def test_git_counts_reads_this_repository() -> None:
    module = _load()
    counts = module.git_counts("2026-W46")
    assert set(counts) == {"ragon_commits", "other_commits", "ragon_reverted", "other_reverted"}
    assert counts["other_commits"] >= 0


def test_closed_week_is_the_week_before_today() -> None:
    import datetime

    module = _load()
    # Monday 00:30 UTC of week 47 must publish week 46; any day of week 47 does
    assert module.closed_week(datetime.date(2026, 11, 16)) == "2026-W46"
    assert module.closed_week(datetime.date(2026, 11, 22)) == "2026-W46"
    assert module.closed_week(datetime.date(2026, 11, 23)) == "2026-W47"
    assert module.closed_week(datetime.date(2027, 1, 4)) == "2026-W53"  # across the year boundary


def _w46() -> dict:
    """The committed data cut back to the closed week 2026-W46 (the file also holds a backfill and the running week)."""
    data = _data()
    data["points"] = [p for p in data["points"] if p["week"] == "2026-W46"]
    data["quality"] = [q for q in data["quality"] if q["week"] == "2026-W46"]
    return data


def _export(week: str, ragon: int, other: int) -> dict:
    return {"week": week, "ragon_generated": ragon, "other_generated": other}


_COUNTS = {"ragon_commits": 1, "other_commits": 3, "ragon_reverted": 0, "other_reverted": 0}


def test_provisional_ingest_upserts_and_the_final_replaces_it() -> None:
    module = _load()
    data = _w46()
    data = module.ingest(data, _export("2026-W47", 100, 900), _COUNTS, provisional=True)
    data = module.ingest(data, _export("2026-W47", 200, 800), _COUNTS, provisional=True)
    mine = [p for p in data["points"] if p["week"] == "2026-W47"]
    assert len(mine) == 1 and mine[0]["provisional"] is True and mine[0]["rbrb_share"] == 0.2
    assert [q["week"] for q in data["quality"]].count("2026-W47") == 1
    data = module.ingest(data, _export("2026-W47", 300, 700), _COUNTS)
    mine = [p for p in data["points"] if p["week"] == "2026-W47"]
    assert len(mine) == 1 and "provisional" not in mine[0] and mine[0]["rbrb_share"] == 0.3
    assert [p["week"] for p in data["points"]] == sorted(p["week"] for p in data["points"])


def test_axis_scales_to_the_data() -> None:
    module = _load()
    assert module.axis(0.0) == (10.0, 2)
    assert module.axis(8.0) == (15.0, 5)
    assert module.axis(30.0) == (50.0, 10)
    assert module.axis(90.0)[0] == 100.0
    for highest in (0.5, 4.0, 8.0, 12.0, 33.0, 71.0):
        top, step = module.axis(highest)
        assert (
            top >= min(100.0, max(10.0, 1.5 * highest))
            and top % step == 0
            and top / step <= 5 + 1e-9
        )


def test_chart_has_a_hollow_so_far_point_and_both_themes() -> None:
    module = _load()
    data = _w46()
    data = module.ingest(data, _export("2026-W47", 100, 900), _COUNTS, provisional=True)
    svg = module.render(data)
    assert svg.count('class="hollow"') >= 2  # the point and its legend key
    assert ">10.00 % so far<" in svg
    assert "prefers-color-scheme: dark" in svg
    assert svg.count('class="dot"') >= 2  # closed points, filled


def test_badge_and_latest_line_show_closed_and_so_far() -> None:
    module = _load()
    data = _w46()
    closed_only = module.render_badge(data)
    assert " so far" not in closed_only
    data = module.ingest(data, _export("2026-W47", 100, 900), _COUNTS, provisional=True)
    badge = module.render_badge(data)
    closed = f"{data['points'][0]['rbrb_share'] * 100:.2f} %"  # the closed figure comes from the data, not a literal
    assert "10.00 % so far" in badge and closed in badge
    line = module.latest_line(data)
    assert "2026-W46, closed" in line and "so far in 2026-W47" in line


def test_check_accepts_a_provisional_point(tmp_path: Path) -> None:
    module = _load()
    data = module.ingest(_w46(), _export("2026-W47", 100, 900), _COUNTS, provisional=True)
    root = _data_dir(tmp_path, data)
    assert module.main(["--data-dir", str(root)]) == 0
    assert module.main(["--check", "--data-dir", str(root)]) == 0


def test_dump_json_keeps_counts_on_one_line_and_round_trips() -> None:
    module = _load()
    data = _data()
    text = module.dump_json(data)
    assert json.loads(text) == data
    assert (ROOT / "docs" / "rbrb.json").read_text(encoding="utf-8") == text
    assert not [line for line in text.splitlines() if re.search(r": \d\d+$", line)]


def test_landed_tasks_are_drawn_per_week_and_the_axis_is_clean() -> None:
    module = _load()
    svg = module.render(_data())
    assert "Ragon tasks landed per week" in svg
    assert svg.count('class="bar"') + svg.count('class="barh"') == len(_data()["points"])
    assert module.count_axis(31) == (40, 10)
    assert module.count_axis(0) == (6, 2)


def test_quality_band_is_public_from_w47_and_decided_by_the_rates() -> None:
    module = _load()
    row = {"ragon_commits": 30, "ragon_reverted": 0, "other_commits": 50, "other_reverted": 1}
    assert module.band(row) == "met"
    assert module.band({**row, "ragon_reverted": 5}) == "failed"
    assert module.band({**row, "ragon_commits": 19}) == "undecided"
    data = module.ingest(_w46(), _export("2026-W46", 1, 9), _COUNTS)
    assert data["quality"] == []  # a week before W47 gets no public row
    data = module.ingest(
        data, _export("2026-W47", 1, 9), {**_COUNTS, "ragon_commits": 25}, provisional=True
    )
    assert [q["week"] for q in data["quality"]] == ["2026-W47"]
    assert data["quality"][0]["band"] == "met"
    assert ">met</text>" in module.render(data)


def test_the_target_is_stored_and_drawn_only_from_four_points() -> None:
    module = _load()
    data = _w46()
    export = {**_export("2026-W47", 100, 900), "target_pct": 6.0}
    data = module.ingest(data, export, _COUNTS, provisional=True)
    assert all("target_pct" not in p for p in data["points"])  # two points: private
    for week in ("2026-W48", "2026-W49", "2026-W50"):
        data = module.ingest(data, {**export, "week": week}, _COUNTS)
    assert [p.get("target_pct") for p in data["points"]] == [None, None, None, 6.0, 6.0]
    assert 'class="tg"' in module.render(data) and ">target<" in module.render(data)
    data["points"] = data["points"][-3:]  # three points: nothing is drawn even with stored values
    assert 'class="tg"' not in module.render(data)


def test_refresh_accepts_a_gate_that_exits_1_below_target(tmp_path: Path, monkeypatch) -> None:
    """rbrb-gate exits 1 when the week is below target but still writes its export: that is not a failure."""
    spec = importlib.util.spec_from_file_location(
        "rbrb_refresh_script", ROOT / "scripts" / "rbrb_refresh.py"
    )
    assert spec is not None and spec.loader is not None
    refresh = importlib.util.module_from_spec(spec)
    monkeypatch.syspath_prepend(str(ROOT / "scripts"))
    spec.loader.exec_module(refresh)
    gate = write_python_standin(
        tmp_path,
        "rbrb-gate",
        'import pathlib, sys\npathlib.Path(sys.argv[2]).write_text("{}\\n", encoding="utf-8")\nraise SystemExit(1)\n',
    )
    monkeypatch.setattr(refresh.shutil, "which", lambda _name: str(gate))
    ingested: list[list[str]] = []
    monkeypatch.setattr(refresh.rbrb, "main", lambda argv: ingested.append(argv) or 0)
    monkeypatch.setattr(refresh, "_git", lambda *a: "")
    assert refresh.refresh(commit=False, data=_data_dir(tmp_path)) == 0
    assert ingested and ingested[0][0] == "--ingest"


def test_refresh_writes_and_stages_only_the_data_checkout(tmp_path: Path, monkeypatch) -> None:
    """The running week goes into the RBRB data checkout, counted on origin/main; the main tree is not touched."""
    spec = importlib.util.spec_from_file_location(
        "rbrb_refresh_script", ROOT / "scripts" / "rbrb_refresh.py"
    )
    assert spec is not None and spec.loader is not None
    refresh = importlib.util.module_from_spec(spec)
    monkeypatch.syspath_prepend(str(ROOT / "scripts"))
    spec.loader.exec_module(refresh)
    gate = write_python_standin(
        tmp_path,
        "rbrb-gate",
        'import pathlib, sys\npathlib.Path(sys.argv[2]).write_text("{}\\n", encoding="utf-8")\n',
    )
    monkeypatch.setattr(refresh.shutil, "which", lambda _name: str(gate))
    data = _data_dir(tmp_path, {"points": [{"week": "2020-W01", "provisional": True}]})
    ingested: list[list[str]] = []
    monkeypatch.setattr(refresh.rbrb, "main", lambda argv: ingested.append(argv) or 0)
    calls: list[tuple] = []
    monkeypatch.setattr(refresh, "_git", lambda *a: calls.append(a) or "")
    assert refresh.refresh(commit=False, data=data) == 0
    where = ["--data-dir", str(data), "--ref", "origin/main"]
    assert [argv[2:] for argv in ingested] == [
        where,
        ["--provisional", *where],
    ]  # closed, then running
    assert calls == [(data, "add", "--", "docs/rbrb.json")]  # the files that exist, nothing else
    assert all(refresh._ours(path) for path in refresh.PATHS)
    assert not refresh._ours("website/tr/index.html") and not refresh._ours("scripts/rbrb.py")


def test_the_total_is_one_line_and_says_what_it_counts_from_the_cut_over_week() -> None:
    module = _load()
    before = module.ingest(_w46(), _export("2026-W51", 100, 900), _COUNTS)
    assert module.COUNTS_NOTE not in module.render(before)
    after = module.ingest(before, _export("2026-W52", 200, 800), _COUNTS, provisional=True)
    svg = module.render(after)
    assert module.COUNTS_NOTE in svg
    assert _data()["method"]["from_2026-12-24"] == module.COUNTS_NOTE


def test_chart_labels_never_overlap() -> None:
    module = _load()
    data = _w46()
    for number in range(30, 53):
        data = module.ingest(data, _export(f"2026-W{number}", number % 3, 997), _COUNTS)
    data = module.ingest(data, _export("2026-W53", 1, 999), _COUNTS, provisional=True)
    for chart in (data, _data()):
        boxes = []
        for attrs, text in re.findall(
            r"<text ([^>]*middle[^>]*)>([^<]*)</text>", module.render(chart)
        ):
            x, y = (float(re.search(rf'\b{k}="([\d.]+)"', attrs).group(1)) for k in "xy")
            size = 12 if 'font-size="12"' in attrs else 11
            boxes.append(module._box(x, y, text, size))
        for i, a in enumerate(boxes):
            for b in boxes[i + 1 :]:
                assert a[2] <= b[0] + 0.2 or b[2] <= a[0] + 0.2 or a[3] <= b[1] or b[3] <= a[1]
