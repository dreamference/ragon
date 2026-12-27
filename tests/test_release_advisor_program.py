"""A release carries the DGX Spark advisor's program: its pin, its staged file, its jobs (#5063)."""

import gzip
import hashlib
import json
import os
import re
import subprocess
import sys
from pathlib import Path

import pytest
import yaml

ROOT = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(ROOT / "scripts"))

import advisor_spark_stage as stage  # noqa: E402
import mac_engine_stage  # noqa: E402
import release_asset_plan as plan  # noqa: E402

ASSET = "ragon-glm53-pair-aarch64-unknown-linux-gnu.gz"
ENGINE, OTHER = "a" * 40, "b" * 40
posix = pytest.mark.skipif(sys.platform == "win32", reason="runs an Ubuntu job's step")


# -- the staged file and its pin ---------------------------------------------------------------


@pytest.fixture
def staged(tmp_path):
    file = tmp_path / ASSET
    file.write_bytes(gzip.compress(b"program"))
    pin = {
        "engine_commit": ENGINE,
        "asset": ASSET,
        "staged_release": "engine-stage-spark-9.9.9",
        "file_sha256": hashlib.sha256(file.read_bytes()).hexdigest(),
        "program_sha256": hashlib.sha256(b"program").hexdigest(),
        "built_on": "a DGX Spark",
    }
    path = tmp_path / "pin.json"
    path.write_text(json.dumps(pin))
    return file, pin, path


def test_the_pin_of_this_checkout_is_whole():
    pin = stage.load_pin()
    assert pin["asset"] == ASSET
    assert pin["staged_release"].startswith("engine-stage-spark-")


@pytest.mark.parametrize(
    ("change", "said"),
    [
        ({"built_on": ""}, "lacks built_on"),
        ({"asset": "other.gz"}, "the asset is other.gz"),
        ({"engine_commit": "abc"}, "not a full commit id"),
        ({"program_sha256": "F" * 64}, "program_sha256 is not a SHA-256"),
    ],
)
def test_a_pin_that_does_not_say_everything_is_refused(staged, change, said):
    _, pin, path = staged
    path.write_text(json.dumps({**pin, **change}))
    with pytest.raises(SystemExit, match=said):
        stage.load_pin(path)


def test_a_full_release_of_another_engine_commit_stops_and_a_pre_release_goes_without(
    staged, capsys
):
    path = str(staged[2])
    assert stage.main(["--pin", path, "decide", "--engine", ENGINE]) == 0
    assert stage.main(["--pin", path, "decide", "--engine", OTHER, "--prerelease"]) == 0
    assert capsys.readouterr().out == "staged=true\nstaged=false\n"
    with pytest.raises(SystemExit, match=f"{OTHER}, but the staged .* {ENGINE}: build and stage"):
        stage.main(["--pin", path, "decide", "--engine", OTHER])


def test_the_staged_file_is_fetched_from_its_draft_and_one_off_the_pin_is_removed(
    staged, tmp_path, monkeypatch, capsys
):
    file, pin, path = staged
    out = tmp_path / "out"
    assets = [{"name": ASSET, "id": 7}]
    releases = [{"draft": True, "name": pin["staged_release"], "assets": assets}]
    served = {"releases/assets/7": file.read_bytes()}

    def gh_api(where, *_headers):
        if "per_page" in where:
            return json.dumps(releases).encode()
        return served[where.removeprefix("repos/o/r/")]

    monkeypatch.setattr(mac_engine_stage, "gh_api", gh_api)
    fetch = ["--pin", str(path), "fetch", "--repo", "o/r", "--out", str(out)]
    assert stage.main(fetch) == 0
    assert (out / ASSET).read_bytes() == file.read_bytes()
    assert "the pinned advisor program" in capsys.readouterr().out
    served["releases/assets/7"] = gzip.compress(b"another")
    with pytest.raises(SystemExit, match="the pin is"):
        stage.main(fetch)
    assert not (out / ASSET).exists()
    # What the draft does not have is said in one line.
    assets.clear()
    with pytest.raises(SystemExit) as gone:
        stage.main(fetch)
    assert str(gone.value) == f"{pin['staged_release']} has no asset {ASSET}"
    releases.clear()
    with pytest.raises(SystemExit, match=f"0 draft releases named {pin['staged_release']}"):
        stage.main(fetch)


def test_another_program_in_a_file_of_the_pinned_name_is_refused(staged):
    file, pin, _ = staged
    with pytest.raises(SystemExit, match=f"the program in {ASSET} is"):
        stage.check(file, {**pin, "program_sha256": "0" * 64})
    with pytest.raises(SystemExit, match="is not the pinned asset"):
        stage.check(file.rename(file.with_name("other.gz")), pin)


# -- release.yml -------------------------------------------------------------------------------


def _jobs():
    text = (ROOT / ".github/workflows/release.yml").read_text(encoding="utf-8")
    return yaml.safe_load(text)["jobs"]


def _step(job, name):
    return next(step for step in _jobs()[job]["steps"] if step.get("name") == name)


def _bash(script, cwd, **env):
    return subprocess.run(
        ["bash", "-e", "-o", "pipefail", "-c", script],
        cwd=cwd,
        env={**os.environ, **env},
        capture_output=True,
        text=True,
        check=False,
    )


def test_the_program_is_fetched_before_any_build_and_reaches_the_release_job():
    jobs = _jobs()
    job = jobs["advisor-program"]
    assert job["needs"] == "validate" and "if" not in job
    assert "advisor-program" in jobs["build"]["needs"]
    assert "advisor-program" in jobs["release"]["needs"]
    # It reads a draft, which only a token that can write sees; nothing else is given to it.
    assert job["permissions"] == {"contents": "write"} and "environment" not in job
    assert "secrets." not in json.dumps(job)
    names = job["steps"][0]["with"]["sparse-checkout"].split()
    assert all((ROOT / name).is_file() for name in names)
    upload = job["steps"][-1]["with"]
    assert upload["path"] == "staged/*" and upload["if-no-files-found"] == "error"
    download = next(s for s in jobs["release"]["steps"] if "download-artifact" in s.get("uses", ""))
    assert upload["name"] not in download["with"]["pattern"]


@posix
@pytest.mark.parametrize(
    ("engine", "prerelease", "code", "staged"),
    [(None, "false", 0, "true"), (OTHER, "true", 0, "false"), (OTHER, "false", 1, "")],
)
def test_the_first_job_asks_for_the_engine_commit_of_this_checkout(
    tmp_path, engine, prerelease, code, staged
):
    fake = tmp_path / "bin"
    fake.mkdir()
    commit = engine or stage.load_pin()["engine_commit"]
    (fake / "git").write_text(f"#!/bin/sh\nprintf '160000 commit {commit}\\t%s\\n' ragon-engine\n")
    (fake / "git").chmod(0o755)
    output = tmp_path / "output"
    output.touch()
    done = _bash(
        _step("advisor-program", "Staged for this engine commit")["run"],
        ROOT,
        PATH=f"{fake}{os.pathsep}{os.environ['PATH']}",
        GITHUB_OUTPUT=str(output),
        PRERELEASE=prerelease,
    )
    assert (done.returncode != 0) == bool(code), done.stderr
    assert output.read_text() == (f"staged={staged}\n" if staged else "")
    assert ("::warning::" in done.stdout) == (staged == "false")


@posix
def test_the_programs_sum_joins_the_list_that_the_installer_reads(tmp_path):
    artifacts = tmp_path / "artifacts"
    artifacts.mkdir()
    sums = artifacts / "ragon-aarch64-unknown-linux-gnu.sha256sums"
    sums.write_text("0  ragon-aarch64-unknown-linux-gnu.gz\n")
    name = "Add the DGX Spark advisor's program to its target's sums"
    script = _step("release", name)["run"]
    assert _bash(script, tmp_path).returncode == 0
    assert ASSET not in sums.read_text()
    (artifacts / ASSET).write_bytes(b"file")
    assert _bash(script, tmp_path).returncode == 0
    assert sums.read_text().splitlines()[1:] == [f"{hashlib.sha256(b'file').hexdigest()}  {ASSET}"]
    steps = [step.get("name") for step in _jobs()["release"]["steps"]]
    assert steps.index(name) < steps.index("Write and sign SHA256SUMS")


@posix
def test_the_release_notes_say_that_the_program_was_not_built_on_a_github_runner(tmp_path):
    publish = next(s for s in _jobs()["release"]["steps"] if "> notes.md" in s.get("run", ""))
    script = publish["run"]
    start = script.index("# The DGX Spark advisor program's build record")
    script = script[start : script.index("# Then the description from", start)]
    (tmp_path / "artifacts").mkdir()
    (tmp_path / "source").symlink_to(ROOT)
    notes = tmp_path / "notes.md"
    assert _bash(script, tmp_path).returncode == 0 and not notes.exists()
    (tmp_path / "artifacts" / ASSET).write_bytes(b"file")
    assert _bash(script, tmp_path).returncode == 0
    text = notes.read_text(encoding="utf-8")
    assert f"ragon-engine {stage.load_pin()['engine_commit']}, not on a GitHub runner" in text


@posix
@pytest.mark.parametrize("before", [True, False], ids=["0.9.12 had it", "0.9.11 had none"])
def test_a_full_release_without_the_program_stops_and_a_pre_release_does_not(
    tmp_path, monkeypatch, before
):
    from tests.test_release_asset_plan import INPUTS, VERSION

    beta = f"{VERSION}-beta.1"
    names = {
        version: plan.planned_assets(ROOT, version, INPUTS, False) for version in (VERSION, beta)
    }
    assert ASSET in names[VERSION]
    published = {name.replace(VERSION, "0.9.98") for name in names[VERSION]}
    listing = tmp_path / "published.txt"
    listing.write_text("".join(f"{n}\n" for n in sorted(published) if before or n != ASSET))
    fake = tmp_path / "bin"
    fake.mkdir()
    (fake / "gh").write_text(
        f'#!/bin/sh\ncase "$2" in list) echo v0.9.98;; view) cat "{listing}";; esac\n'
    )
    (fake / "gh").chmod(0o755)
    monkeypatch.setenv("PATH", f"{fake}{os.pathsep}{os.environ['PATH']}")
    monkeypatch.setenv("GITHUB_REPOSITORY", "x/y")

    def check(version, carried, prerelease):
        return plan.run_check(ROOT, version, {**INPUTS, "prerelease": prerelease}, False, carried)

    whole = check(VERSION, names[VERSION], False)
    assert whole.returncode == 0, whole.stdout + whole.stderr
    missing = check(VERSION, names[VERSION] - {ASSET}, False)
    assert missing.returncode == 1 and ASSET in missing.stdout + missing.stderr
    pre = check(beta, names[beta] - {ASSET}, True)
    assert pre.returncode == 0, pre.stdout + pre.stderr


# -- how the program is built ------------------------------------------------------------------


def test_the_recipe_leaves_the_program_nothing_that_a_node_may_lack():
    script = (ROOT / "scripts/build_ragon_serve_image.sh").read_text(encoding="utf-8")
    part = script[script.index('if [ -n "$ADVISOR" ]; then') :]
    part = part[: part.index("\nfi\n")]
    for static in ("libcudart_static.a", "libicuuc.a", "libicudata.a", "libpcre2-8.a"):
        assert static in part
    assert "-DCMAKE_SKIP_RPATH=ON" in part and "identity_pattern" in part
    allowed = re.search(r"'(lib\(ssl.*?)' \|\| true", part, re.S).group(1)
    for library in ("libssl.so.3", "libstdc++.so.6", "libgcc_s.so.1", "libc.so.6", "libm.so.6"):
        assert re.fullmatch(allowed, library), library
    for library in ("libcudart.so.13", "libicuuc.so.74", "libpcre2-8.so.0", "libglog.so.1"):
        assert not re.fullmatch(allowed, library), library
