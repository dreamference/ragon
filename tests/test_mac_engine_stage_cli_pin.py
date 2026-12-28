"""Tests for the command line of scripts/mac_engine_stage.py (decide, fetch, check) and the pin's refusals."""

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


def _tarball(path: Path, serve: bytes = b"serve") -> Path:
    with tarfile.open(path, "w:gz") as tar:
        info = tarfile.TarInfo("bin/ragon-serve")
        info.mode = 0o755
        info.size = len(serve)
        tar.addfile(info, io.BytesIO(serve))
        for name, content in (("bin/ragon-mac-stage", b"stage"), ("bin/ragon-admin", b"admin")):
            info = tarfile.TarInfo(name)
            info.mode = 0o755
            info.size = len(content)
            tar.addfile(info, io.BytesIO(content))
    return path


def _pin_file(tmp_path: Path, **over: str) -> Path:
    (tmp_path / "src").mkdir()
    tar = _tarball(tmp_path / "src" / ASSET)
    pin = {
        "version": VERSION,
        "engine_commit": COMMIT,
        "asset": ASSET,
        "staged_release": f"engine-stage-macos-{VERSION}",
        "tarball_sha256": hashlib.sha256(tar.read_bytes()).hexdigest(),
        "ragon_serve_sha256": hashlib.sha256(b"serve").hexdigest(),
        "ragon_mac_stage_sha256": hashlib.sha256(b"stage").hexdigest(),
        "minos": "27.2",
        "built_on": "a Mac",
    }
    pin.update(over)
    path = tmp_path / "pin.json"
    path.write_text(json.dumps(pin))
    return path


def test_decide_prints_staged_true_only_for_the_pinned_version(tmp_path, capsys):
    pin = _pin_file(tmp_path)
    assert stage.main(["--pin", str(pin), "decide", "--version", VERSION]) == 0
    assert capsys.readouterr().out == "staged=true\n"
    assert stage.main(["--pin", str(pin), "decide", "--version", "0.9.11"]) == 0
    assert capsys.readouterr().out == "staged=false\n"


def test_decide_stops_a_pinned_version_that_builds_another_engine(tmp_path):
    pin = _pin_file(tmp_path)
    with pytest.raises(SystemExit, match="but the staged tarball is"):
        stage.main(["--pin", str(pin), "decide", "--version", VERSION, "--submodule", "1" * 40])


def test_check_accepts_the_pinned_tarball_and_names_it(tmp_path, capsys):
    pin = _pin_file(tmp_path)
    assert stage.main(["--pin", str(pin), "check", str(tmp_path / "src" / ASSET)]) == 0
    assert capsys.readouterr().out == f"{ASSET}: the pinned tarball\n"


def test_check_refuses_a_tarball_whose_hash_is_off_the_pin(tmp_path):
    pin = _pin_file(tmp_path, tarball_sha256="0" * 64)
    with pytest.raises(SystemExit, match="the pin is"):
        stage.main(["--pin", str(pin), "check", str(tmp_path / "src" / ASSET)])


def test_fetch_for_another_version_is_refused_before_any_download(tmp_path, monkeypatch):
    pin = _pin_file(tmp_path)

    def boom(*_a, **_k):
        raise AssertionError("gh must not be called")

    monkeypatch.setattr(stage, "gh_api", boom)
    with pytest.raises(SystemExit, match=r"pins 0\.9\.10, not 0\.9\.11"):
        stage.main(
            [
                "--pin",
                str(pin),
                "fetch",
                "--version",
                "0.9.11",
                "--repo",
                "o/r",
                "--out",
                str(tmp_path / "o"),
            ]
        )


def test_fetch_prints_the_hashes_it_took(tmp_path, monkeypatch, capsys):
    pin_path = _pin_file(tmp_path)
    pin = json.loads(pin_path.read_text())
    body = (tmp_path / "src" / ASSET).read_bytes()
    release = {"draft": True, "name": pin["staged_release"], "assets": [{"name": ASSET, "id": 3}]}
    monkeypatch.setattr(
        stage,
        "gh_api",
        lambda path, *h: json.dumps([release]).encode() if "releases?" in path else body,
    )
    out = tmp_path / "out"
    code = stage.main(
        ["--pin", str(pin_path), "fetch", "--version", VERSION, "--repo", "o/r", "--out", str(out)]
    )
    assert code == 0
    assert capsys.readouterr().out == (
        f"{ASSET} sha256 {pin['tarball_sha256']} (ragon-serve {pin['ragon_serve_sha256']}): the staged tarball\n"
    )
    assert (out / ASSET).read_bytes() == body


def test_fetch_refuses_a_stage_without_the_pinned_asset(tmp_path, monkeypatch):
    pin = json.loads(_pin_file(tmp_path).read_text())
    release = {
        "draft": True,
        "name": pin["staged_release"],
        "assets": [{"name": "other.tar.gz", "id": 1}],
    }
    monkeypatch.setattr(stage, "gh_api", lambda path, *h: json.dumps([release]).encode())
    with pytest.raises(SystemExit, match=f"has no asset {ASSET}"):
        stage.fetch(pin, "o/r", tmp_path / "out")


@pytest.mark.parametrize(
    ("over", "message"),
    [
        ({"engine_commit": "abc123"}, "engine_commit is not a full commit id"),
        ({"ragon_serve_sha256": "XYZ"}, "ragon_serve_sha256 is not a SHA-256"),
        ({"asset": "ragon-engine-macos-arm64-0.9.9.tar.gz"}, "is not the one of 0.9.10"),
        ({"minos": ""}, "lacks minos"),
    ],
)
def test_a_malformed_pin_is_refused_by_name(tmp_path, over, message):
    pin = _pin_file(tmp_path, **over)
    with pytest.raises(SystemExit, match=message):
        stage.load_pin(pin)
