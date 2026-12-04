"""Tests for scripts/fit_embed.py: the release table embedded into fit.sh and fit.ps1 (row R5).

The published scripts carry the release's table between their marker lines; the sh one still
answers on a fixture machine with nothing but that embedded table, and both stay free of network
commands.
"""

from __future__ import annotations

import json
import re
import shutil
import subprocess
import sys
from pathlib import Path

import pytest

ROOT = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(ROOT / "scripts"))

import fit_embed  # noqa: E402

FIXTURES = ROOT / "tests" / "fixtures" / "fit"
SEED = json.loads((FIXTURES / "fit-table.json").read_text(encoding="utf-8"))


def _table(tmp_path: Path, release: str = "9.9.9") -> Path:
    path = tmp_path / "fit-table.json"
    path.write_text(json.dumps({**SEED, "release": release}), encoding="utf-8")
    return path


def test_both_assets_are_written_with_the_release_table(tmp_path: Path) -> None:
    sh_path, ps1_path = fit_embed.build_assets(_table(tmp_path), "9.9.9", tmp_path / "dist")
    assert sh_path.name == "fit.sh" and ps1_path.name == "fit.ps1"
    assert 'release": "9.9.9"' in sh_path.read_text()
    ps1_match = fit_embed.PS1_BLOCK.search(ps1_path.read_text())
    assert ps1_match is not None
    body = ps1_match.group(0).split("@'\n", 1)[1].rsplit("\n'@", 1)[0]
    assert json.loads(body)["release"] == "9.9.9"
    assert sh_path.stat().st_mode & 0o111


def test_the_sh_table_is_one_record_per_line(tmp_path: Path) -> None:
    sh_path, _ = fit_embed.build_assets(_table(tmp_path), "9.9.9", tmp_path / "dist")
    text = sh_path.read_text()
    block = fit_embed.SH_BLOCK.search(text)
    assert block is not None
    lines = block.group(0).splitlines()
    assert sum('"rules"' in line for line in lines) == 1
    assert sum(line.startswith('{"id"') for line in lines) == len(SEED["families"])
    assert sum(line.startswith('{"family"') for line in lines) == len(SEED["rows"])


def _stripped(block: re.Pattern[str], text: str) -> str:
    return block.sub(lambda m: m.group(1) + m.group(2), text)


def test_the_text_outside_the_markers_is_unchanged(tmp_path: Path) -> None:
    sh_path, ps1_path = fit_embed.build_assets(_table(tmp_path), "9.9.9", tmp_path / "dist")
    for out, source, block in (
        (sh_path, fit_embed.SH_SOURCE, fit_embed.SH_BLOCK),
        (ps1_path, fit_embed.PS1_SOURCE, fit_embed.PS1_BLOCK),
    ):
        assert _stripped(block, out.read_text()) == _stripped(block, source.read_text())


def test_the_release_is_stamped_into_the_table(tmp_path: Path) -> None:
    sh_path, _ = fit_embed.build_assets(_table(tmp_path, "0.9.1"), "9.9.9", tmp_path / "dist")
    assert 'release": "9.9.9"' in sh_path.read_text()


def test_a_bad_release_or_missing_table_is_refused(tmp_path: Path) -> None:
    with pytest.raises(ValueError, match=r"X\.Y\.Z"):
        fit_embed.build_assets(_table(tmp_path), "v9", tmp_path / "dist")
    with pytest.raises(ValueError, match="does not exist"):
        fit_embed.build_assets(tmp_path / "none.json", "9.9.9", tmp_path / "dist")


def test_a_single_quote_in_the_table_is_refused(tmp_path: Path) -> None:
    table = {**SEED, "release": "9.9.9", "families": [{"id": "x'y", "match": {}, "engine": False}]}
    path = tmp_path / "t.json"
    path.write_text(json.dumps(table), encoding="utf-8")
    with pytest.raises(ValueError, match="single quote"):
        fit_embed.build_assets(path, "9.9.9", tmp_path / "dist")


def test_missing_markers_are_refused() -> None:
    with pytest.raises(ValueError, match="marker"):
        fit_embed.embed("no markers", fit_embed.SH_BLOCK, "x")


@pytest.mark.skipif(shutil.which("sh") is None, reason="needs a POSIX sh")
def test_the_embedded_sh_answers_with_its_own_table(tmp_path: Path) -> None:
    sh_path, _ = fit_embed.build_assets(_table(tmp_path), "9.9.9", tmp_path / "dist")
    work = tmp_path / "machine"
    shutil.copytree(
        FIXTURES / "m5max-128-macos26", work
    )  # no fit-table.json here: the embedded one answers
    env = {"PATH": "/usr/bin:/bin", "RAGON_FIT_FIXTURES": str(work), "HOME": str(tmp_path)}
    done = subprocess.run(
        ["sh", str(sh_path), "--json"], capture_output=True, text=True, env=env, check=False
    )
    assert done.returncode == 0, done.stderr
    answer = json.loads(done.stdout)
    assert answer["release"] == "9.9.9" and answer["tier"] == "full"


def _python_dist_run_text() -> str:
    build = (ROOT / ".github" / "workflows" / "release-build.yml").read_text()
    return build.split("\n  python-dist:", 1)[1].split("\n  desktop:", 1)[0]


def test_the_release_workflow_runs_only_scripts_that_exist_and_embeds_end_to_end(
    tmp_path: Path,
) -> None:
    """Run the workflow's own fit_embed command line against a fixture table."""
    job = _python_dist_run_text()
    scripts = re.findall(r"^\s*python (scripts/\S+\.py)(.*)$", job, re.M)
    assert scripts, "python-dist invokes no script"
    for script, _ in scripts:
        assert (ROOT / script).is_file(), f"the workflow runs {script}, which does not exist"
    embed_calls = [args for script, args in scripts if script == "scripts/fit_embed.py"]
    assert len(embed_calls) == 1
    assert re.search(r"--out dist\b", embed_calls[0])
    args = (
        embed_calls[0]
        .replace('"$VERSION"', "9.9.9")
        .replace("--out dist", f"--out {tmp_path}/dist")
    )
    done = subprocess.run(
        [sys.executable, str(ROOT / "scripts" / "fit_embed.py"), *args.split(),
         "--table", str(_table(tmp_path, "0.0.1"))],
        capture_output=True, text=True, check=False,
    )  # fmt: skip
    assert done.returncode == 0, done.stderr
    assert 'release": "9.9.9"' in (tmp_path / "dist" / "fit.sh").read_text()
    ps1 = (tmp_path / "dist" / "fit.ps1").read_text()
    assert '"release": "9.9.9"' in ps1
