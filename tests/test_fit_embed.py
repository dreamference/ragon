"""Tests for scripts/fit_embed.py: the release table embedded into fit.sh and fit.ps1 (row R5).

The published scripts carry the release's table between their marker lines; the sh one still
answers on a fixture machine with nothing but that embedded table, and both stay free of network
commands.
"""

from __future__ import annotations

import json
import os
import re
import shlex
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
    assert 'release": "9.9.9"' in sh_path.read_text(encoding="utf-8")
    ps1_match = fit_embed.PS1_BLOCK.search(ps1_path.read_text(encoding="utf-8"))
    assert ps1_match is not None
    body = ps1_match.group(0).split("@'\n", 1)[1].rsplit("\n'@", 1)[0]
    assert json.loads(body)["release"] == "9.9.9"
    import os

    assert sh_path.is_file() if os.name == "nt" else bool(sh_path.stat().st_mode & 0o111)


def test_the_sh_table_is_one_record_per_line(tmp_path: Path) -> None:
    sh_path, _ = fit_embed.build_assets(_table(tmp_path), "9.9.9", tmp_path / "dist")
    text = sh_path.read_text(encoding="utf-8")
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
        generated = out.read_text(encoding="utf-8")
        original = source.read_text(encoding="utf-8")
        if source == fit_embed.SH_SOURCE:
            generated = _stripped(fit_embed.CACHE_BLOCK, generated)
            original = _stripped(fit_embed.CACHE_BLOCK, original)
        assert _stripped(block, generated) == _stripped(block, original)


def test_the_release_is_stamped_into_the_table(tmp_path: Path) -> None:
    sh_path, _ = fit_embed.build_assets(_table(tmp_path, "0.9.1"), "9.9.9", tmp_path / "dist")
    assert 'release": "9.9.9"' in sh_path.read_text(encoding="utf-8")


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
    build = (ROOT / ".github" / "workflows" / "release-build.yml").read_text(encoding="utf-8")
    return build.split("\n  python-dist:", 1)[1].split("\n  desktop:", 1)[0]


@pytest.mark.parametrize(
    "version", ["0.9.9", "0.9.10-dev.42", "0.9.11-rc.1", "0.9.9.2", "0.9.9.2-rc.1"]
)
def test_the_release_workflow_runs_only_scripts_that_exist_and_embeds_end_to_end(
    tmp_path: Path, version: str
) -> None:
    """Run the workflow's fit_embed command with the committed release table."""
    job = _python_dist_run_text()
    scripts = re.findall(r"^\s*python (scripts/\S+\.py)(.*)$", job, re.M)
    assert scripts, "python-dist invokes no script"
    for script, _ in scripts:
        assert (ROOT / script).is_file(), f"the workflow runs {script}, which does not exist"
    embed_calls = [args for script, args in scripts if script == "scripts/fit_embed.py"]
    assert len(embed_calls) == 1
    assert re.search(r"--out dist\b", embed_calls[0])
    args = shlex.split(embed_calls[0])
    args[args.index("$VERSION")] = version
    args[args.index("--out") + 1] = str(tmp_path / "dist")
    done = subprocess.run(
        [sys.executable, str(ROOT / "scripts" / "fit_embed.py"), *args],
        capture_output=True,
        text=True,
        encoding="utf-8",
        check=False,
    )
    assert done.returncode == 0, done.stderr
    for name in ("fit.sh", "fit.ps1"):
        text = (tmp_path / "dist" / name).read_text(encoding="utf-8")
        assert f'"release": "{version}"' in text


@pytest.mark.parametrize("os_name", ["linux", "windows"])
def test_the_embedded_table_answers_for_a_64_gb_amd_machine(tmp_path: Path, os_name: str) -> None:
    interpreter = shutil.which("sh" if os_name == "linux" else "pwsh")
    if interpreter is None:
        pytest.skip(f"needs a shell for the {os_name} fixture")

    release = "0.9.9"
    sh_path, ps1_path = fit_embed.build_assets(fit_embed.TABLE_PATH, release, tmp_path / "dist")
    if os_name == "linux":
        fixture = tmp_path / "machine"
        shutil.copytree(FIXTURES / "amd-gfx1151-linux-carveout", fixture)
        # 32 GiB of VRAM and just under 32 GiB of usable RAM.
        (fixture / "vram").write_text(f"{32 << 30}\n", encoding="utf-8")
        command = [interpreter, str(sh_path), "--json"]
    else:
        fixture = ROOT / "tests" / "fixtures" / "fit-win" / "amd395-64"
        command = [interpreter, "-NoProfile", "-NonInteractive", "-File", str(ps1_path), "-Json"]
    done = subprocess.run(
        command,
        capture_output=True,
        text=True,
        env={**os.environ, "RAGON_FIT_FIXTURES": str(fixture)},
        check=False,
    )
    assert done.returncode == 0, done.stderr
    answer = json.loads(done.stdout)
    assert answer["release"] == release
    assert answer["facts"]["os"] == os_name
    assert answer["facts"]["memory_gb"] == 64
    if os_name == "linux":  # tracker #4747: no carve-out of this machine starts the default model
        assert (answer["tier"], answer["reason_key"]) == ("client", "fc.client_memory")
        assert set(answer["expect"].values()) == {None}
        return
    assert answer["tier"] == "entry"

    table = json.loads(fit_embed.TABLE_PATH.read_text(encoding="utf-8"))
    row = next(
        r
        for r in table["rows"]
        if (r["family"], r["memory_gb"], r["os"]) == ("amd-gfx1151", 64, os_name)
    )
    metrics = ("read_tps", "write_tps", "first_token_2k_s", "conversations")
    assert answer["expect"] == {
        metric: {"value": row[metric]["value"], "kind": row[metric]["kind"]}
        if metric in row
        else None
        for metric in metrics
    }


@pytest.mark.xfail(
    strict=True, raises=AssertionError, reason="bug #7007: Windows counts cached weights"
)
@pytest.mark.parametrize(
    ("case", "free_gb", "short_gb"),
    [
        ("cached", 30, 0),
        ("stale-target", 30, 12),
        ("short-drafter", 20, 1),
        ("short-disk", 19, 1),
    ],
)
def test_windows_update_budgets_only_for_missing_default_model_downloads(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch, case: str, free_gb: int, short_gb: int
) -> None:
    """Run the release's PowerShell disk preflight against native model sync records."""
    from dreamference.hardware.model_matrix_registry import RELEASE_HOSTED_MODELS
    from scripts import fit_table

    pwsh = shutil.which("pwsh") or shutil.which("powershell")
    if pwsh is None:
        pytest.skip("needs PowerShell for Windows cache fixtures")
    monkeypatch.setattr(
        fit_table, "HOSTED_ASSET_BYTES", dict.fromkeys(fit_table.HOSTED_ASSET_BYTES, 2)
    )
    table = json.loads(fit_embed.TABLE_PATH.read_text(encoding="utf-8"))
    table["rules"]["disk_needed_gb"] = 43
    table_path = tmp_path / "table.json"
    table_path.write_text(json.dumps(table), encoding="utf-8")
    _, fit = fit_embed.build_assets(table_path, "0.9.13", tmp_path / "dist")
    fixture = tmp_path / "machine"
    shutil.copytree(ROOT / "tests" / "fixtures" / "fit-win" / "amd395-64", fixture)
    (fixture / "disk.json").write_text(json.dumps({"FreeBytes": free_gb << 30}), encoding="ascii")

    models = tmp_path / "models"
    vector = ROOT / "ragon-rs" / "vectors" / "model-sync-folders.json"
    for entry in json.loads(vector.read_text(encoding="utf-8"))["folders"]:
        repo, revision = entry["repo"], entry["revision"]
        folder = models / repo.split("/")[-1]
        folder.mkdir(parents=True)
        hosted = RELEASE_HOSTED_MODELS.get(repo)
        if hosted is None and case == "stale-target":
            revision = "0" * 40
        record = [f"{repo}\t{revision}"]
        files = (
            {name: data["sha256"] for name, data in hosted["files"].items()}
            if hosted
            else dict.fromkeys(("model.safetensors", "config.json", "tokenizer.json"), "0" * 64)
        )
        for name, digest in files.items():
            short = case == "short-drafter" and "dflash" in repo and name == "model.safetensors"
            (folder / name).write_bytes(b"x" if short else b"{}")
            record.append(f"{name}\t{digest}\t2")
        (folder / ".ragon-model.tsv").write_text("\n".join(record) + "\n", encoding="ascii")

    done = subprocess.run(
        [
            pwsh,
            "-NoProfile",
            "-NonInteractive",
            "-File",
            str(fit),
            "-Json",
            "-ModelsPath",
            str(models),
        ],
        capture_output=True,
        text=True,
        env={**os.environ, "RAGON_FIT_FIXTURES": str(fixture)},
        check=False,
    )
    if done.returncode:
        pytest.fail(done.stderr)
    assert json.loads(done.stdout)["disk_short_gb"] == short_gb
