"""The full coverage run: which crates it measures and what it keeps of their reports."""

import json
import subprocess
import sys
import tomllib
from pathlib import Path

import pytest

ROOT = Path(__file__).resolve().parents[1]


@pytest.fixture(name="full")
def _full(monkeypatch):
    monkeypatch.syspath_prepend(str(ROOT / "scripts"))
    # The script's own `coverage` is scripts/coverage.py; pytest may run under the real package.
    kept = {name: sys.modules.pop(name) for name in ("coverage",) if name in sys.modules}
    import coverage_full

    yield coverage_full
    for name in ("coverage", "coverage_full"):
        sys.modules.pop(name, None)
    sys.modules.update(kept)


def test_every_registered_crate_is_measured_once(full):
    registry = tomllib.loads((ROOT / "tests/coverage/components.toml").read_text(encoding="utf-8"))
    wanted = {
        spec["package"]
        for spec in registry["rust"].values()
        if "package" in spec and "parent" not in spec and "exclusion" not in spec
    }
    members, alone = full.rust_crates(ROOT / "ragon-rs")
    assert members.keys() | alone.keys() == wanted
    assert not members.keys() & alone.keys()
    assert "ragon-launcher" in members
    # A crate with its own lockfile is no member of the exported workspace.
    assert "ragon-safegit" in alone


def test_a_crate_the_prepared_source_excludes_is_run_alone(full, tmp_path):
    source = tmp_path / "ragon"
    for folder in ("", "log", "safegit"):
        (source / folder).mkdir(parents=True, exist_ok=True)
        package = f'[package]\nname = "ragon-{folder or "launcher"}"\n'
        (source / folder / "Cargo.toml").write_text(package, encoding="utf-8")
    workspace = '[workspace]\nexclude = ["ragon/safegit"]\nmembers = []\n'
    (tmp_path / "Cargo.toml").write_text(workspace, encoding="utf-8")
    members, alone = full.rust_crates(source)
    assert members == {"ragon-launcher": Path(), "ragon-log": Path("log")}
    assert alone == {"ragon-safegit": Path("safegit")}


def test_leaf_crates_join_the_workspace_once(full, tmp_path):
    manifest = tmp_path / "Cargo.toml"
    manifest.write_text('[workspace]\nmembers = [\n    "ragon/log",\n]\n', encoding="utf-8")
    for _ in range(2):
        full.add_members(manifest, ["ragon/log", "ragon/names"])
        members = tomllib.loads(manifest.read_text(encoding="utf-8"))["workspace"]["members"]
        assert sorted(members) == ["ragon/log", "ragon/names"]


def test_a_report_keeps_the_crates_own_files_under_their_checkout_paths(full, tmp_path):
    source = tmp_path / "export/codex-rs/ragon"
    counts = {"count": 4, "covered": 3}
    files = [
        {"filename": str(path), "summary": dict.fromkeys(("lines", "regions", "functions"), counts)}
        for path in (source / "log/src/lib.rs", tmp_path / "export/codex-rs/core/src/lib.rs")
    ]
    raw = {"type": "llvm.coverage.json.export", "version": "3.1.0", "data": [{"files": files}]}
    (tmp_path / "raw.json").write_text(json.dumps(raw), encoding="utf-8")
    full.keep_own_files(tmp_path / "raw.json", source, tmp_path / "kept.json")
    [kept] = json.loads((tmp_path / "kept.json").read_text(encoding="utf-8"))["data"][0]["files"]
    assert kept == {
        "filename": "ragon-rs/log/src/lib.rs",
        "summary": {"lines": counts, "regions": counts},
    }
    full.keep_own_files(tmp_path / "absent.json", source, tmp_path / "none.json")
    assert not (tmp_path / "none.json").exists()


@pytest.mark.skipif(sys.platform == "win32", reason="the stand-in tools are shell scripts")
def test_a_language_without_a_report_fails_the_run(tmp_path):
    for tool in ("npm", "npx"):
        (tmp_path / tool).write_text("#!/bin/sh\nexit 0\n", encoding="utf-8")
        (tmp_path / tool).chmod(0o755)
    script, out = ROOT / "scripts/coverage_full.py", tmp_path / "out"
    run = subprocess.run(
        [sys.executable, script, "--out", out, "--only", "typescript"],
        env={"PATH": f"{tmp_path}:/usr/bin:/bin"},
        capture_output=True,
        text=True,
        check=False,
    )
    assert run.returncode == 1
    assert run.stderr == "Not measured: typescript\n"
    assert "desktop-ui: exit 0" in run.stdout


@pytest.mark.xfail(
    strict=True,
    reason="bug #1322: a run whose steps all die returns the report an earlier run left in --out",
)
def test_a_dead_run_does_not_read_an_earlier_report(full, tmp_path, monkeypatch):
    out = tmp_path / "out"
    out.mkdir()
    (out / "python.json").write_text("{}", encoding="utf-8")
    for folder in ("desktop-ui", "desktop-electron"):
        (out / folder).mkdir()
        (out / folder / "coverage-summary.json").write_text("{}", encoding="utf-8")
    monkeypatch.setattr(full, "run", lambda argv, cwd, log, env=None: 1)
    assert full.measure_python(out, 1) == []
    assert full.measure_typescript(out, 1) == []
