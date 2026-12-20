"""The error paths and the command line of scripts/mac_engine_stage.py."""

from __future__ import annotations

import hashlib
import importlib.util
import io
import json
import tarfile
from pathlib import Path

import pytest

ROOT = Path(__file__).resolve().parent.parent
_spec = importlib.util.spec_from_file_location(
    "mac_engine_stage_cli", ROOT / "scripts" / "mac_engine_stage.py"
)
stage = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(stage)

VERSION = "0.9.10"
ASSET = f"ragon-engine-macos-arm64-{VERSION}.tar.gz"
COMMIT = "7014eb5d68c24d7551055a6594c162b21624be55"


def make_tarball(path: Path, member: str = "bin/ragon-serve", body: bytes = b"serve") -> Path:
    with tarfile.open(path, "w:gz") as tar:
        info = tarfile.TarInfo(member)
        info.size = len(body)
        tar.addfile(info, io.BytesIO(body))
    return path


def make_pin(tarball: Path) -> dict:
    return {
        "version": VERSION,
        "engine_commit": COMMIT,
        "asset": ASSET,
        "staged_release": f"engine-stage-macos-{VERSION}",
        "tarball_sha256": hashlib.sha256(tarball.read_bytes()).hexdigest(),
        "ragon_serve_sha256": hashlib.sha256(b"serve").hexdigest(),
        "minos": "27.2",
        "built_on": "our own Mac",
    }


def write_pin(tmp_path: Path, pin: dict) -> Path:
    path = tmp_path / "pin.json"
    path.write_text(json.dumps(pin))
    return path


@pytest.fixture
def pin(tmp_path: Path) -> dict:
    return make_pin(make_tarball(tmp_path / ASSET))


def test_a_pin_missing_a_key_names_every_missing_key(tmp_path, pin):
    del pin["minos"]
    pin["built_on"] = ""
    with pytest.raises(SystemExit, match=r"lacks minos, built_on"):
        stage.load_pin(write_pin(tmp_path, pin))


def test_a_pin_with_the_asset_of_another_version_is_refused(tmp_path, pin):
    pin["asset"] = "ragon-engine-macos-arm64-0.9.9.tar.gz"
    with pytest.raises(SystemExit, match="is not the one of 0.9.10"):
        stage.load_pin(write_pin(tmp_path, pin))


@pytest.mark.parametrize("commit", ["7014eb5", "7014EB5D68C24D7551055A6594C162B21624BE55", COMMIT + "0"])
def test_a_pin_with_a_short_or_uppercase_commit_is_refused(tmp_path, pin, commit):
    pin["engine_commit"] = commit
    with pytest.raises(SystemExit, match="engine_commit is not a full commit id"):
        stage.load_pin(write_pin(tmp_path, pin))


def test_a_pin_with_a_bad_serve_hash_is_refused(tmp_path, pin):
    pin["ragon_serve_sha256"] = "A" * 64
    with pytest.raises(SystemExit, match="ragon_serve_sha256 is not a SHA-256"):
        stage.load_pin(write_pin(tmp_path, pin))


def test_a_tarball_without_the_serve_binary_does_not_pass(tmp_path, pin):
    other = make_tarball(tmp_path / "other.tar.gz", member="bin/other")
    pin["tarball_sha256"] = hashlib.sha256(other.read_bytes()).hexdigest()
    pin["asset"] = other.name
    # tarfile raises KeyError for an absent member; check() only guards a non-file member.
    with pytest.raises(KeyError):
        stage.check(other, pin)


def test_fetch_refuses_when_the_pinned_asset_is_not_in_the_draft(tmp_path, pin, monkeypatch):
    release = {"draft": True, "name": pin["staged_release"], "assets": [{"name": "x", "id": 1}]}
    monkeypatch.setattr(stage, "gh_api", lambda path, *h: json.dumps([release]).encode())
    with pytest.raises(SystemExit, match=f"has no asset {ASSET}"):
        stage.fetch(pin, "o/r", tmp_path / "out")


def test_fetch_refuses_two_drafts_of_the_same_name(tmp_path, pin, monkeypatch):
    release = {"draft": True, "name": pin["staged_release"], "assets": []}
    monkeypatch.setattr(stage, "gh_api", lambda path, *h: json.dumps([release, release]).encode())
    with pytest.raises(SystemExit, match="2 draft releases named"):
        stage.fetch(pin, "o/r", tmp_path / "out")


def test_main_decide_prints_the_staged_flag(tmp_path, pin, capsys):
    path = write_pin(tmp_path, pin)
    assert stage.main(["--pin", str(path), "decide", "--version", VERSION]) == 0
    assert capsys.readouterr().out == "staged=true\n"
    assert stage.main(["--pin", str(path), "decide", "--version", "0.9.11"]) == 0
    assert capsys.readouterr().out == "staged=false\n"


def test_main_check_names_the_tarball_and_refuses_a_bad_one(tmp_path, pin, capsys):
    path = write_pin(tmp_path, pin)
    good = tmp_path / ASSET
    assert stage.main(["--pin", str(path), "check", str(good)]) == 0
    assert capsys.readouterr().out == f"{ASSET}: the pinned tarball\n"
    good.write_bytes(b"corrupt")
    with pytest.raises(SystemExit, match="the pin is"):
        stage.main(["--pin", str(path), "check", str(good)])


def test_main_fetch_refuses_a_version_the_pin_does_not_stage(tmp_path, pin, monkeypatch):
    path = write_pin(tmp_path, pin)
    monkeypatch.setattr(stage, "gh_api", lambda *a: pytest.fail("no download for another version"))
    with pytest.raises(SystemExit, match="pin.json pins 0.9.10, not 0.9.11"):
        stage.main(["--pin", str(path), "fetch", "--version", "0.9.11", "--repo", "o/r", "--out", str(tmp_path)])
