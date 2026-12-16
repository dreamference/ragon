"""The Apple-silicon client staged for a release (scripts/mac_clients_stage.py) and its workflows.

A release whose version .github/release-clients-macos.json pins takes the Apple-silicon client
built on our own Mac: build-clients.yml leaves that row out, the release job downloads the staged
files from a draft release and refuses any SHA-256 off the pin, before the checksum check and
SHA256SUMS. Text checks and fakes only: nothing here downloads, builds or needs a Mac.
"""

from __future__ import annotations

import gzip
import hashlib
import importlib.util
import json
import subprocess
from pathlib import Path

import pytest
import yaml

ROOT = Path(__file__).resolve().parent.parent
WORKFLOWS = ROOT / ".github" / "workflows"
PIN = ROOT / ".github" / "release-clients-macos.json"

_spec = importlib.util.spec_from_file_location(
    "mac_clients_stage", ROOT / "scripts" / "mac_clients_stage.py"
)
stage = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(stage)

TARGET = "aarch64-apple-darwin"
VERSION = "0.9.10.1"


def load(name: str) -> dict:
    data = yaml.safe_load((WORKFLOWS / name).read_text())
    assert isinstance(data, dict)
    return data


def sha(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def client_files(directory: Path, ragon_says: str = f"ragon {VERSION}") -> dict:
    """Writes the packaged binaries and the sums file as scripts/package_ragon.sh does.

    Shell scripts stand in for the binaries. Returns a pin for the files.
    """
    directory.mkdir(parents=True, exist_ok=True)
    files = {}
    for binary in stage.BINARIES:
        body = f"echo '{ragon_says}'" if binary == "ragon" else f"echo '{binary} help'"
        name = f"{binary}-{TARGET}.gz"
        data = gzip.compress(f"#!/bin/sh\n{body}\n".encode())
        (directory / name).write_bytes(data)
        files[name] = sha(data)
    sums = "".join(f"{d}  {n}\n" for n, d in files.items()).encode()
    (directory / stage.SUMS).write_bytes(sums)
    files[stage.SUMS] = sha(sums)
    return {
        "version": VERSION,
        "target": TARGET,
        "source_commit": "c" * 40,
        "source_trees": dict.fromkeys(stage.SOURCE_PATHS, "a" * 40),
        "staged_release": f"clients-stage-macos-{VERSION}",
        "files": files,
        "minos": "11.0",
        "built_on": "our own Mac (Apple M5 Max), not a GitHub runner",
    }


def write_pin(tmp_path: Path, pin: dict) -> Path:
    path = tmp_path / "release-clients-macos.json"
    path.write_text(json.dumps(pin))
    return path


def test_the_pin_names_the_staged_client_and_where_it_was_built():
    pin = stage.load_pin(PIN)
    assert pin["target"] == TARGET
    assert pin["staged_release"] == f"clients-stage-macos-{pin['version']}"
    assert pin["built_on"] == "our own Mac (Apple M5 Max), not a GitHub runner"
    assert pin["minos"] == "11.0"
    assert set(pin["files"]) == {f"{b}-{TARGET}.gz" for b in stage.BINARIES} | {stage.SUMS}


def test_a_pin_off_its_shape_is_refused(tmp_path):
    pin = client_files(tmp_path / "files")
    stage.load_pin(write_pin(tmp_path, pin))
    bad = dict(pin, files=dict(pin["files"], **{stage.SUMS: "not a sha"}))
    with pytest.raises(SystemExit, match="is not a SHA-256"):
        stage.load_pin(write_pin(tmp_path, bad))
    with pytest.raises(SystemExit, match="is not the one of"):
        stage.load_pin(write_pin(tmp_path, dict(pin, staged_release="clients-stage-macos-0.9.9")))
    trees = dict(pin["source_trees"])
    trees.pop("ragon-rs")
    with pytest.raises(SystemExit, match="source_trees must name exactly"):
        stage.load_pin(write_pin(tmp_path, dict(pin, source_trees=trees)))
    files = dict(pin["files"])
    files.pop(f"ragon-{TARGET}.gz")
    with pytest.raises(SystemExit, match="files lack"):
        stage.load_pin(write_pin(tmp_path, dict(pin, files=files)))
    with pytest.raises(SystemExit, match="lacks built_on"):
        stage.load_pin(write_pin(tmp_path, dict(pin, built_on="")))


def test_only_the_pinned_version_from_the_pinned_sources_is_staged(tmp_path):
    pin = client_files(tmp_path)
    assert stage.staged(pin, VERSION)
    assert not stage.staged(pin, "0.9.11")
    assert not stage.staged(pin, "")
    assert stage.staged(pin, VERSION, dict(pin["source_trees"]))
    moved = dict(pin["source_trees"], **{"ragon-rs": "b" * 40})
    with pytest.raises(SystemExit, match="ragon-rs changed"):
        stage.staged(pin, VERSION, moved)
    # Another version builds; its sources are not compared.
    assert not stage.staged(pin, "0.9.11", moved)


def test_head_trees_reads_each_source_path_of_a_repository(tmp_path):
    repo = tmp_path / "repo"
    (repo / "ragon-rs").mkdir(parents=True)
    (repo / "ragon-rs" / "lib.rs").write_text("fn main() {}\n")

    def run(*args: str) -> None:
        subprocess.run(["git", "-C", str(repo), *args], check=True, capture_output=True)

    run("init", "-q")
    run("add", ".")
    run("-c", "user.name=t", "-c", "user.email=t@example.invalid", "commit", "-qm", "x")
    trees = stage.head_trees(repo)
    want = subprocess.run(
        ["git", "-C", str(repo), "rev-parse", "HEAD:ragon-rs"], capture_output=True, text=True
    ).stdout.strip()
    assert trees["ragon-rs"] == want
    assert trees["codex-patches"] == ""


def test_the_staged_matrix_leaves_out_only_the_apple_silicon_row():
    built = stage.matrix(False, '"macos-15"')["include"]
    assert [r["target"] for r in built] == [
        "x86_64-unknown-linux-gnu",
        TARGET,
        "x86_64-apple-darwin",
    ]
    assert built[1]["runner"] == '"macos-15"'
    staged = stage.matrix(True, '"macos-15"')["include"]
    assert [r["target"] for r in staged] == ["x86_64-unknown-linux-gnu", "x86_64-apple-darwin"]
    assert {r["runner"] for r in staged} == {'"ubuntu-24.04"', '"macos-15-intel"'}


def test_decide_prints_the_outputs_for_github(tmp_path, capsys):
    pin = write_pin(tmp_path, client_files(tmp_path / "files"))
    assert stage.main(["--pin", str(pin), "decide", "--version", VERSION]) == 0
    staged, matrix = capsys.readouterr().out.splitlines()
    assert staged == "staged=true"
    assert json.loads(matrix.split("=", 1)[1]) == stage.matrix(True)
    stage.main(
        ["--pin", str(pin), "decide", "--version", "0.9.11", "--mac-runner", '["self-hosted"]']
    )
    staged, matrix = capsys.readouterr().out.splitlines()
    assert staged == "staged=false"
    assert json.loads(matrix.split("=", 1)[1]) == stage.matrix(False, '["self-hosted"]')


def test_the_pinned_files_are_taken_and_files_off_the_pin_refused(tmp_path):
    files = tmp_path / "files"
    pin = client_files(files)
    stage.check_dir(files, pin)
    name = f"ragon-search-{TARGET}.gz"
    with pytest.raises(SystemExit, match=f"{name} is .* the pin is"):
        stage.check_dir(files, dict(pin, files=dict(pin["files"], **{name: "0" * 64})))
    (files / stage.SUMS).write_text(f"{'0' * 64}  {name}\n")
    pin_sums = dict(pin["files"], **{stage.SUMS: sha((files / stage.SUMS).read_bytes())})
    with pytest.raises(SystemExit, match="does not list the pinned files"):
        stage.check_dir(files, dict(pin, files=pin_sums))
    (files / name).unlink()
    with pytest.raises(SystemExit, match="is missing"):
        stage.check_dir(files, dict(pin, files=pin_sums))


def test_the_start_check_runs_each_binary_and_wants_the_pinned_version(tmp_path):
    files = tmp_path / "files"
    stage.start(files, client_files(files))
    other = tmp_path / "other"
    with pytest.raises(SystemExit, match="ragon --version says"):
        stage.start(other, client_files(other, ragon_says="ragon 0.9.10"))


def test_a_download_off_the_pin_is_refused_and_removed(tmp_path, monkeypatch):
    good = tmp_path / "good"
    pin = client_files(good)
    ids = {name: i for i, name in enumerate(sorted(pin["files"]))}
    release = {
        "draft": True,
        "name": pin["staged_release"],
        "assets": [{"name": n, "id": i} for n, i in ids.items()],
    }
    tampered = f"ragon-{TARGET}.gz"
    bodies = {i: (good / n).read_bytes() for n, i in ids.items()}

    def gh_api(path: str, *headers: str) -> bytes:
        if "releases?" in path:
            return json.dumps([release]).encode()
        return bodies[int(path.rsplit("/", 1)[1])]

    monkeypatch.setattr(stage, "gh_api", gh_api)
    out = tmp_path / "artifacts"
    out.mkdir()
    (out / "ragon-x86_64-apple-darwin.gz").write_bytes(b"another build's file")
    bodies[ids[tampered]] = b"not the pinned client"
    with pytest.raises(SystemExit, match="the pin is"):
        stage.fetch(pin, "owner/repo", out)
    assert [p.name for p in out.iterdir()] == ["ragon-x86_64-apple-darwin.gz"]
    bodies[ids[tampered]] = (good / tampered).read_bytes()
    got = stage.fetch(pin, "owner/repo", out)
    assert sorted(p.name for p in got) == sorted(pin["files"])
    # A build of the same files in the run is refused, never overwritten.
    with pytest.raises(SystemExit, match="exists already"):
        stage.fetch(pin, "owner/repo", out)
    # Only a draft of the pinned name is the stage.
    release["draft"] = False
    with pytest.raises(SystemExit, match="0 draft releases"):
        stage.fetch(pin, "owner/repo", tmp_path / "again")


def test_build_clients_decides_on_linux_and_builds_the_matrix_it_is_given():
    jobs = load("build-clients.yml")["jobs"]
    assert jobs["pin"]["runs-on"] == "ubuntu-latest"
    assert "environment" not in jobs["pin"]
    decide = next(s for s in jobs["pin"]["steps"] if s.get("id") == "decide")
    assert "scripts/mac_clients_stage.py decide" in decide["run"]
    assert "--check-trees ." in decide["run"]
    assert decide["env"]["INPUT_VERSION"] == "${{ inputs.version }}"
    assert jobs["pin"]["outputs"] == {
        "staged": "${{ steps.decide.outputs.staged }}",
        "matrix": "${{ steps.decide.outputs.matrix }}",
    }
    assert jobs["build"]["needs"] == ["pin"]
    assert jobs["build"]["strategy"]["matrix"] == "${{ fromJSON(needs.pin.outputs.matrix) }}"
    assert jobs["build"]["strategy"]["fail-fast"] is False


def test_the_release_job_takes_the_staged_client_before_the_checks():
    job = load("release.yml")["jobs"]["release"]
    names = [str(s.get("name", s.get("uses", ""))) for s in job["steps"]]
    download = next(i for i, n in enumerate(names) if n.startswith("actions/download-artifact"))
    staged = names.index("The staged Apple-silicon client")
    assert download < staged < names.index("Check the builds' checksums")
    assert staged < names.index("Write and sign SHA256SUMS")
    assert staged < names.index("Check the assets against the previous release")
    run = job["steps"][staged]["run"]
    assert "pin=source/.github/release-clients-macos.json" in run
    assert 'mac_clients_stage.py --pin "$pin"' in run
    assert "--out artifacts" in run
    assert "-aarch64-apple-darwin*" in run
    assert job["steps"][staged]["env"] == {"GH_TOKEN": "${{ github.token }}"}
    sparse = job["steps"][0]["with"]["sparse-checkout"]
    assert ".github/release-clients-macos.json" in sparse
    assert "scripts/mac_clients_stage.py" in sparse
    publish = job["steps"][names.index("Publish GitHub release")]
    assert publish["env"]["MAC_CLIENTS_STAGED"] == "${{ steps.clients_stage.outputs.staged }}"
    assert "### Mac client build record" in publish["run"]
    assert "was built on our own Mac (Apple M5 Max) from ${MAC_CLIENTS_COMMIT}" in publish["run"]
    assert "not on a GitHub runner, started there" in publish["run"]
