"""Promotion compares downloaded bytes and the complete asset inventory."""

import hashlib
import json
import os
import shutil
import subprocess
import sys
from pathlib import Path

import pytest
import yaml

ROOT = Path(__file__).resolve().parents[1]
SCRIPT = ROOT / "scripts/promotion_checksums.py"
TARGET = "x86_64-pc-windows-msvc"
PROGRAM = f"ragon-{TARGET}.gz"
TARGET_LIST = f"ragon-{TARGET}.sha256sums"
# The ssh-keygen of Windows returns for a signed file of 8192 bytes and never for a longer one.
WINDOWS_LIMIT = 8192


@pytest.mark.parametrize("change", ["modified", "missing", "extra", "renamed", "unmodified"])
def test_verify_downloaded_candidate(tmp_path, change):
    directory = tmp_path / "assets"
    directory.mkdir()
    asset = directory / "installer.tar.zst"
    asset.write_bytes(b"candidate")
    sums = tmp_path / "SHA256SUMS"
    command = [sys.executable, str(SCRIPT)]
    subprocess.run([*command, "write", directory, sums], check=True)
    if change == "modified":
        asset.write_bytes(b"modified")
    elif change == "missing":
        asset.unlink()
    elif change == "extra":
        (directory / "unexpected").write_bytes(b"extra")
    elif change == "renamed":
        asset.rename(directory / "different-name")
    result = subprocess.run([*command, "verify", directory, sums], check=False)
    assert (result.returncode == 0) == (change == "unmodified")


def run(*args):
    return subprocess.run(
        [sys.executable, str(SCRIPT), *args], capture_output=True, text=True, check=False
    )


def line(path):
    return f"{hashlib.sha256(path.read_bytes()).hexdigest()}  {path.name}\n"


def release(folder, names, target=TARGET):
    """A payload of ``names``, its programs of ``target`` in the target's own list."""
    folder.mkdir(exist_ok=True)
    for name in names:
        (folder / name).write_bytes(name.encode())
    programs = sorted(folder.glob(f"*-{target}.gz"))
    (folder / f"ragon-{target}.sha256sums").write_text("".join(map(line, programs)))
    return folder


@pytest.mark.parametrize("extra", [0, 1])
def test_a_list_too_long_for_the_ssh_keygen_of_windows_stops_the_release(tmp_path, extra):
    payload = tmp_path / "payload"
    payload.mkdir()
    # 64 lines of 128 bytes: a digest, two spaces, a name of 61 and the line's end.
    for n in range(64):
        (payload / f"{n:02}".ljust(61 + (extra if n == 0 else 0), "a")).write_bytes(b"x")
    sums = tmp_path / "SHA256SUMS"
    done = run("write", payload, sums)
    if extra:
        assert done.returncode != 0 and "8193 bytes" in done.stderr
        assert not sums.exists()
    else:
        assert done.returncode == 0, done.stderr
        assert sums.stat().st_size == WINDOWS_LIMIT


def test_every_file_this_checkout_releases_fits_the_list(tmp_path, monkeypatch):
    monkeypatch.syspath_prepend(str(ROOT / "scripts"))
    import release_asset_plan

    workflow = yaml.safe_load((ROOT / ".github/workflows/release.yml").read_text())
    asked = workflow.get("on", workflow.get(True))["workflow_dispatch"]["inputs"]
    inputs = {name: value.get("default", "") for name, value in asked.items()}
    inputs |= {"build_ide_extension": True, "mac_clients": "build"}
    names = release_asset_plan.planned_assets(ROOT, "0.9.12", inputs)
    assert len(names) > 100
    targets = [
        name.removeprefix("ragon-").removesuffix(".sha256sums")
        for name in names
        if name.endswith(("-darwin.sha256sums", "-msvc.sha256sums", "-gnu.sha256sums"))
    ]
    assert len(targets) == 6
    # The candidate's own file, which stage_candidate.sh adds.
    payload = release(tmp_path / "payload", names | {"engine-images.json"}, targets[0])
    for target in targets[1:]:
        release(payload, [], target)
    sums = tmp_path / "SHA256SUMS"
    done = run("write", payload, sums)
    assert done.returncode == 0, done.stderr
    assert sums.stat().st_size <= WINDOWS_LIMIT
    full = run("full", payload, sums)
    assert {row.split()[1] for row in full.stdout.splitlines()} == {
        p.name for p in payload.iterdir()
    }


def test_a_program_is_listed_by_its_target_alone_and_still_checked(tmp_path):
    payload = release(tmp_path / "payload", [PROGRAM, "install.ps1"])
    sums = tmp_path / "SHA256SUMS"
    assert run("write", payload, sums).returncode == 0
    named = [payload / TARGET_LIST, payload / "install.ps1"]
    assert sorted(sums.read_text().splitlines(True)) == sorted(map(line, named))
    full = run("full", payload, sums)
    assert sorted(full.stdout.splitlines(True)) == sorted(map(line, payload.iterdir()))

    (payload / PROGRAM).write_bytes(b"changed")
    assert run("verify", payload, sums).returncode != 0
    (payload / PROGRAM).unlink()
    assert run("verify", payload, sums).returncode != 0
    assert run("write", payload, tmp_path / "other").returncode != 0


def test_a_program_its_target_does_not_list_stays_in_the_list(tmp_path):
    payload = release(tmp_path / "payload", [PROGRAM])
    (payload / f"new-{TARGET}.gz").write_bytes(b"new")
    sums = tmp_path / "SHA256SUMS"
    assert run("write", payload, sums).returncode == 0
    assert line(payload / f"new-{TARGET}.gz") in sums.read_text()


@pytest.mark.parametrize("change", ["changed", "missing"])
def test_the_full_list_needs_the_target_list_that_was_signed(tmp_path, change):
    payload = release(tmp_path / "payload", [PROGRAM])
    sums = tmp_path / "SHA256SUMS"
    assert run("write", payload, sums).returncode == 0
    if change == "missing":
        (payload / TARGET_LIST).unlink()
    else:
        (payload / TARGET_LIST).write_text(f"{'0' * 64}  {PROGRAM}\n")
    done = run("full", payload, sums)
    assert done.returncode != 0 and not done.stdout


def test_a_release_that_lists_its_programs_twice_reads_the_same(tmp_path):
    payload = release(tmp_path / "payload", [PROGRAM, "install.ps1"])
    sums = tmp_path / "SHA256SUMS"
    sums.write_text("".join(map(line, sorted(payload.iterdir()))))
    assert run("full", payload, sums).stdout == sums.read_text()
    sums.write_text(sums.read_text().replace(line(payload / PROGRAM), f"{'0' * 64}  {PROGRAM}\n"))
    assert run("full", payload, sums).returncode != 0


INTEL_APP = "Ragon-0.9.12-x64-preview.dmg"


def python3_on_windows(folder: Path) -> None:
    """On Windows `python3` is a Store alias (tests/test_release_asset_plan.py): a stand-in for it."""
    if sys.platform == "win32":
        python3 = folder / "python3"
        python3.write_text(
            f'#!/bin/sh\nexec "{Path(sys.executable).as_posix()}" "$@"\n', newline="\n"
        )
        python3.chmod(0o755)


def _simulate_windows_text_writes(monkeypatch):
    """Exercise the Windows text-write default even on a Linux build host."""
    write_text = Path.write_text

    def write_with_windows_default(path, data, encoding=None, errors=None, newline=None):
        return write_text(path, data, encoding, errors, "\r\n" if newline is None else newline)

    monkeypatch.setattr(Path, "write_text", write_with_windows_default)


def _stage_predecessor(tmp_path, old, previous_version, latest):
    previous_names = {name.replace("0.9.11.1", previous_version) for name in old}
    if previous_version == "0.9.12":
        previous_names.remove("Ragon-Setup-0.9.12-arm64.exe")
    previous_assets = {
        "assets": [
            {"name": name}
            for name in [
                *sorted(previous_names),
                "SHA256SUMS",
                "SHA256SUMS.sig",
                "SHA256SUMS.digest",
                "SHA256SUMS.digest.sig",
            ]
        ]
    }
    (tmp_path / "old-release").write_text(json.dumps(previous_assets), newline="\n")
    # Neither a draft nor a pre-release is the release before this one.
    stable = [
        {"tag_name": tag, "draft": False, "prerelease": False}
        for tag in dict.fromkeys([latest, "v0.9.9", f"v{previous_version}", "v0.9.10"])
    ]
    unfit = [
        {"tag_name": "v0.9.11.2", "draft": True, "prerelease": False},
        {"tag_name": "v0.9.11.3", "draft": False, "prerelease": True},
    ]
    (tmp_path / "releases").write_text(json.dumps(unfit + stable), newline="\n")


@pytest.mark.parametrize(
    ("version", "absent", "stages"),
    [
        ("0.9.12", None, True),
        ("0.9.12", INTEL_APP, False),
        ("0.9.12", "Ragon-0.9.12-arm64-preview.dmg", False),
        ("0.9.12", "ragon-x86_64-apple-darwin.gz", False),
        ("0.9.12", "Ragon-Setup-0.9.12-x64.exe", False),
        ("0.9.12", "ragon-desktop-0.9.12-windows-x64.files", False),
        ("0.9.12", "ragon-aarch64-pc-windows-msvc.gz", False),
        ("0.9.13", None, True),
        ("0.9.13", "Ragon-Setup-0.9.13-arm64.exe", False),
        ("0.9.13", "ragon-desktop-0.9.13-windows-arm64.files", False),
    ],
)
def test_the_stage_step_misses_no_file_of_the_last_release(
    tmp_path, monkeypatch, version, absent, stages, latest="v0.9.11.1"
):
    """scripts/stage_candidate.sh itself, GitHub replaced by the file names of v0.9.11.1.

    The switch that let 0.9.12 go out without its Intel Mac app is set, and changes nothing now.
    """
    _simulate_windows_text_writes(monkeypatch)
    fixture = ROOT / "tests/fixtures/SHA256SUMS-v0.9.11.1"
    old = [row.split()[1] for row in fixture.read_text().splitlines()]
    names = {name.replace("0.9.11.1", version) for name in old}
    names |= {f"ragon-rescue-{arch}-unknown-linux-gnu.gz" for arch in ("aarch64", "x86_64")}
    for target in ("aarch64-apple-darwin", "x86_64-apple-darwin", TARGET):
        names |= {f"ragon-rescue-{target}.gz", f"ragon-telemetry-export-{target}.gz"}
    names.add(f"ragon-desktop-{version}-windows-x64.files")
    if version == "0.9.12":
        # The 0.9.12 candidate omits the Windows Arm desktop app.
        names.remove(f"Ragon-Setup-{version}-arm64.exe")
    else:
        names.add(f"ragon-desktop-{version}-windows-arm64.files")
    names |= {f"ragon-sidecars-{version}-windows-x86_64.zip", "plugins-mirror.tar.zst"}
    advisor = "ragon-glm53-pair-aarch64-unknown-linux-gnu.gz"
    assert absent is None or absent in names
    builds = tmp_path / "builds"
    builds.mkdir()
    for name in names | {advisor}:
        (builds / name).write_text(name)
    for sums in builds.glob("*.sha256sums"):
        # A target's own list names its programs; the script adds the advisor's.
        target = sums.name.removeprefix("ragon-").removesuffix(".sha256sums")
        programs = [p for p in sorted(builds.glob(f"*-{target}.gz")) if p.name != advisor]
        sums.write_text("".join(map(line, programs or [builds / "install.ps1"])), newline="\n")
    if absent:
        (builds / absent).unlink()
        for sums in builds.glob("*.sha256sums"):
            rows = sums.read_text().splitlines(keepends=True)
            sums.write_text("".join(row for row in rows if row.split()[1] != absent), newline="\n")
    (tmp_path / "ragon-rs").symlink_to(ROOT / "ragon-rs")
    # A copy, so that the notes step reads the specs folder here: every version has notes in it.
    shutil.copytree(ROOT / "scripts", tmp_path / "scripts")
    (tmp_path / "specs").mkdir()
    notes = ROOT / "specs/DREAMFERENCE_RELEASE_0.9.12.md"
    shutil.copy(notes, tmp_path / f"specs/DREAMFERENCE_RELEASE_{version}.md")
    (tmp_path / f"specs/DREAMFERENCE_KNOWN_ISSUES_{version}.md").write_text(
        "- Known slow start.\n", newline="\n"
    )
    previous_version = "0.9.11.1" if version == "0.9.12" else "0.9.12"
    _stage_predecessor(tmp_path, old, previous_version, latest)
    gh = tmp_path / "bin/gh"
    gh.parent.mkdir()
    gh.write_text(
        "#!/bin/sh\n"
        'case "$*" in\n'
        f"  *tagName*) echo {latest} ;;\n"
        '  "api --paginate "*) jq -r "$5" releases ;;\n'
        f'  "release view v{previous_version} "*"--json assets"*) jq -r "$9" old-release ;;\n'
        '  *"--json assets"*) echo "only-in-$3" ;;\n'
        '  "release create "*) echo "$*" > created ;;\n'
        "esac\n",
        newline="\n",
    )
    gh.chmod(0o755)
    python3_on_windows(gh.parent)
    path = [str(gh.parent), str(Path(sys.executable).parent), os.environ["PATH"]]
    done = subprocess.run(
        ["bash", "scripts/stage_candidate.sh"],
        cwd=tmp_path,
        env={
            "PATH": os.pathsep.join(path),
            # Python on Windows does not start without it.
            **{k: v for k, v in os.environ.items() if k.upper() == "SYSTEMROOT"},
            "GITHUB_REPOSITORY": "example/project",
            "GITHUB_SHA": "a" * 40,
            "RELEASE_VERSION": version,
            "WITHOUT_INTEL_APP": "true",
        },
        capture_output=True,
        text=True,
        check=False,
    )
    for sums in (tmp_path / "payload").glob("*.sha256sums"):
        assert b"\r" not in sums.read_bytes(), f"CRLF in {sums.name}"
    assert (done.returncode == 0) == stages, done.stdout + done.stderr
    assert (tmp_path / "created").exists() == stages
    if stages:
        created = (tmp_path / "created").read_text()
        assert created.startswith(f"release create candidate-{version}-{'a' * 12} ")
        assert f"--title Ragon {version}+g{'a' * 12} " in created
        assert INTEL_APP.replace("0.9.12", version) in created
    else:
        assert f"Missing against v{previous_version}: {absent}." in done.stdout


@pytest.mark.parametrize(
    ("version", "latest"), [("0.9.12", "v0.9.13"), ("0.9.12", "v0.9.12.1"), ("0.9.13", "v0.9.14")]
)
def test_a_newer_release_is_not_the_one_before_a_candidate(tmp_path, monkeypatch, version, latest):
    """#6786: another version published meanwhile does not change what staging compares with."""
    test_the_stage_step_misses_no_file_of_the_last_release(
        tmp_path, monkeypatch, version, None, True, latest
    )


@pytest.mark.parametrize("name", ["SHA256SUMS.digest", "SHA256SUMS.digest.sig"])
def test_signing_metadata_cannot_be_staged_as_payload(tmp_path, name):
    payload = tmp_path / "payload"
    payload.mkdir()
    (payload / name).write_bytes(b"stale signing metadata")
    result = run("write", payload, tmp_path / "SHA256SUMS")
    assert result.returncode != 0
    assert name in result.stderr
