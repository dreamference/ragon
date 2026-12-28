"""scripts/mac_engine_stage.py: pin validation errors, tarball error paths and the CLI the workflows call."""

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

VERSION = "0.9.11"
ASSET = f"ragon-engine-macos-arm64-{VERSION}.tar.gz"


def make_tarball(path: Path, members: dict[str, bytes]) -> Path:
    with tarfile.open(path, "w:gz") as tar:
        for name, data in members.items():
            info = tarfile.TarInfo(name)
            info.mode = 0o755
            info.size = len(data)
            tar.addfile(info, io.BytesIO(data))
    return path


def make_pin(tarball: Path, serve: bytes = b"serve") -> dict:
    return {
        "version": VERSION,
        "engine_commit": "a" * 40,
        "asset": ASSET,
        "staged_release": f"engine-stage-macos-{VERSION}",
        "tarball_sha256": hashlib.sha256(tarball.read_bytes()).hexdigest(),
        "ragon_serve_sha256": hashlib.sha256(serve).hexdigest(),
        "ragon_mac_stage_sha256": hashlib.sha256(b"stage").hexdigest(),
        "minos": "27.2",
        "built_on": "a Mac",
    }


@pytest.fixture
def staged_files(tmp_path):
    tarball = make_tarball(
        tmp_path / ASSET,
        {"bin/ragon-serve": b"serve", "bin/ragon-mac-stage": b"stage", "bin/ragon-admin": b"admin"},
    )
    pin_path = tmp_path / "pin.json"
    pin_path.write_text(json.dumps(make_pin(tarball)))
    return tarball, pin_path


def test_load_pin_names_every_missing_key(tmp_path):
    pin = make_pin(
        make_tarball(
            tmp_path / ASSET,
            {
                "bin/ragon-serve": b"serve",
                "bin/ragon-mac-stage": b"stage",
                "bin/ragon-admin": b"admin",
            },
        )
    )
    del pin["minos"]
    pin["built_on"] = ""
    path = tmp_path / "pin.json"
    path.write_text(json.dumps(pin))
    with pytest.raises(SystemExit, match=r"lacks minos, built_on"):
        stage.load_pin(path)


def test_load_pin_refuses_an_asset_of_another_version_and_a_short_commit(tmp_path):
    pin = make_pin(
        make_tarball(
            tmp_path / ASSET,
            {
                "bin/ragon-serve": b"serve",
                "bin/ragon-mac-stage": b"stage",
                "bin/ragon-admin": b"admin",
            },
        )
    )
    path = tmp_path / "pin.json"
    path.write_text(json.dumps(dict(pin, asset="ragon-engine-macos-arm64-0.9.10.tar.gz")))
    with pytest.raises(SystemExit, match=r"is not the one of 0\.9\.11"):
        stage.load_pin(path)
    path.write_text(json.dumps(dict(pin, engine_commit="abc123")))
    with pytest.raises(SystemExit, match="engine_commit is not a full commit id"):
        stage.load_pin(path)
    path.write_text(json.dumps(dict(pin, ragon_serve_sha256="F" * 64)))
    with pytest.raises(SystemExit, match="ragon_serve_sha256 is not a SHA-256"):
        stage.load_pin(path)


def test_fetch_refuses_zero_or_two_stage_drafts_and_a_missing_asset(tmp_path, monkeypatch):
    tarball = make_tarball(
        tmp_path / "src.tar.gz",
        {"bin/ragon-serve": b"serve", "bin/ragon-mac-stage": b"stage", "bin/ragon-admin": b"admin"},
    )
    pin = make_pin(tarball)
    draft = {"draft": True, "name": pin["staged_release"], "assets": [{"name": ASSET, "id": 1}]}
    releases: list[dict] = []
    monkeypatch.setattr(stage, "gh_api", lambda path, *h: json.dumps(releases).encode())
    with pytest.raises(SystemExit, match="0 draft releases"):
        stage.fetch(pin, "o/r", tmp_path / "out")
    releases[:] = [draft, dict(draft)]
    with pytest.raises(SystemExit, match="2 draft releases"):
        stage.fetch(pin, "o/r", tmp_path / "out")
    releases[:] = [dict(draft, assets=[{"name": "other.tar.gz", "id": 2}])]
    with pytest.raises(SystemExit, match=f"has no asset {ASSET}"):
        stage.fetch(pin, "o/r", tmp_path / "out")
    assert not (tmp_path / "out").exists()


def test_cli_decide_prints_staged_true_and_false(staged_files, capsys):
    _, pin_path = staged_files
    assert stage.main(["--pin", str(pin_path), "decide", "--version", VERSION]) == 0
    assert capsys.readouterr().out == "staged=true\n"
    assert stage.main(["--pin", str(pin_path), "decide", "--version", "0.9.12"]) == 0
    assert capsys.readouterr().out == "staged=false\n"
    with pytest.raises(SystemExit, match="but the staged tarball is"):
        stage.main(
            ["--pin", str(pin_path), "decide", "--version", VERSION, "--submodule", "b" * 40]
        )


def test_cli_decide_excludes_a_release_candidate_of_the_pinned_version(staged_files, capsys):
    _, pin_path = staged_files
    assert stage.main(["--pin", str(pin_path), "decide", "--version", f"{VERSION}-rc.1"]) == 0
    assert capsys.readouterr().out == "staged=false\n"


def test_cli_decide_refuses_an_explicit_engine_ref_that_differs_from_the_pin(staged_files):
    _, pin_path = staged_files
    with pytest.raises(SystemExit, match="but the staged tarball is"):
        stage.main(
            ["--pin", str(pin_path), "decide", "--version", VERSION, "--engine-ref", "b" * 40]
        )


def test_cli_requires_a_subcommand(staged_files, capsys):
    _, pin_path = staged_files
    with pytest.raises(SystemExit) as exc_info:
        stage.main(["--pin", str(pin_path)])
    assert exc_info.value.code == 2
    assert "the following arguments are required: cmd" in capsys.readouterr().err


def test_cli_refuses_a_missing_pin(tmp_path):
    pin_path = tmp_path / "missing.json"
    with pytest.raises(FileNotFoundError) as exc_info:
        stage.main(["--pin", str(pin_path), "decide", "--version", VERSION])
    assert exc_info.value.filename == str(pin_path)


def test_cli_fetch_refuses_a_version_the_pin_does_not_name(staged_files, tmp_path):
    _, pin_path = staged_files
    argv = [
        "--pin",
        str(pin_path),
        "fetch",
        "--version",
        "0.9.12",
        "--repo",
        "o/r",
        "--out",
        str(tmp_path / "o"),
    ]
    with pytest.raises(SystemExit, match=f"pins {VERSION}, not 0.9.12"):
        stage.main(argv)


def test_cli_check_reports_the_pinned_tarball_and_refuses_a_tampered_one(staged_files, capsys):
    tarball, pin_path = staged_files
    assert stage.main(["--pin", str(pin_path), "check", str(tarball)]) == 0
    assert capsys.readouterr().out == f"{ASSET}: the pinned tarball\n"
    tarball.write_bytes(tarball.read_bytes() + b"x")
    with pytest.raises(SystemExit, match="the pin is"):
        stage.main(["--pin", str(pin_path), "check", str(tarball)])


def test_a_missing_subcommand_or_pin_is_refused(tmp_path):
    with pytest.raises(SystemExit) as no_cmd:
        stage.main([])
    assert no_cmd.value.code == 2
    with pytest.raises((SystemExit, FileNotFoundError)):
        stage.main(["--pin", str(tmp_path / "none.json"), "decide", "--version", VERSION])


def test_a_tarball_without_the_serve_binary_does_not_pass(tmp_path):
    tarball = make_tarball(tmp_path / ASSET, {"bin/other": b"serve"})
    with pytest.raises(SystemExit, match=rf"{ASSET} has no bin/ragon-serve"):
        stage.check(tarball, make_pin(tarball))


def test_staged_archive_without_the_advisor_program_is_rejected(tmp_path):
    tarball = make_tarball(
        tmp_path / ASSET, {"bin/ragon-serve": b"serve", "bin/ragon-admin": b"admin"}
    )
    with pytest.raises(SystemExit, match="has no bin/ragon-mac-stage"):
        stage.check(tarball, make_pin(tarball))


def test_staged_advisor_binary_must_match_its_own_pin(staged_files):
    tarball, pin_path = staged_files
    pin = json.loads(pin_path.read_text())
    pin["ragon_mac_stage_sha256"] = "0" * 64
    with pytest.raises(SystemExit, match=r"bin/ragon-mac-stage in .* the pin is"):
        stage.check(tarball, pin)
