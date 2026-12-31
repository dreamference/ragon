"""Only the candidate can produce packages. Promotion consumes a pinned inventory."""

import hashlib
import json
import os
import subprocess
import sys
from pathlib import Path

import pytest
import yaml

ROOT = Path(__file__).resolve().parents[1]
WORKFLOWS = ROOT / ".github/workflows"


def jobs(name):
    return yaml.safe_load((WORKFLOWS / name).read_text())["jobs"]


def test_release_cannot_build():
    dispatch = jobs("release.yml")
    assert (
        dispatch["promote"]["if"]
        == "inputs.version == '0.9.12' && !inputs.winget_refresh && !inputs.prerelease"
    )
    assert dispatch["promote"]["uses"] == "./.github/workflows/release-promote.yml"
    assert (
        dispatch["validate"]["if"] == "${{ !inputs.winget_refresh && inputs.version != '0.9.12' }}"
    )
    assert dispatch["mac-clients"]["needs"] == "validate"
    assert "validate" in dispatch["build"]["needs"]
    assert "if" not in dispatch["build"] and "if" not in dispatch["mac-clients"]
    release = jobs("release-promote.yml")
    assert set(release) == {"verify", "publish"}
    assert release["publish"]["needs"] == "verify"
    assert "!inputs.rehearsal" in release["publish"]["if"]
    assert release["publish"]["environment"] == "release"
    assert "environment" not in release["verify"]
    # New executable steps, transitive scripts and reusable build workflows must be reviewed.
    # Pin the complete executable plan, including step env, with and helper contents.
    digest = hashlib.sha256(json.dumps(release, sort_keys=True).encode())
    for name in (
        "verify_promotion.sh",
        "promote_engine_tags.sh",
        "promotion_checksums.py",
        "release_workflow_files.py",
    ):
        data = (ROOT / "scripts" / name).read_bytes()
        if (
            sys.platform == "win32"
        ):  # A checkout there may hold CRLF; the pin is of the committed text.
            data = data.replace(b"\r\n", b"\n")
        digest.update(data)
    assert digest.hexdigest() == "a9fcdd6354c877fcd8d898bd85b951645f2a5aeac107f945e444826596e86960"


@pytest.mark.skipif(
    sys.platform == "win32", reason="the promotion job's bash script, run on Linux only"
)
@pytest.mark.parametrize(
    "mutate", ["none", "asset", "manifest", "both", "extra", "wrong-head", "public"]
)
def test_verify_private_draft(tmp_path, mutate):
    head = "b" * 40
    tag = "candidate-0.9.12-" + head[:12]
    fixture = tmp_path / "fixture"
    fixture.mkdir()
    asset = fixture / "client.gz"
    asset.write_bytes(b"packaged client")
    sums = fixture / "SHA256SUMS"
    sums.write_text(f"{hashlib.sha256(asset.read_bytes()).hexdigest()}  client.gz\n")
    proof = hashlib.sha256(sums.read_bytes()).hexdigest()
    if mutate in ("asset", "both"):
        asset.write_bytes(b"changed")
    if mutate in ("manifest", "both"):
        sums.write_text(f"{hashlib.sha256(b'changed').hexdigest()}  client.gz\n")
    if mutate == "extra":
        (fixture / "extra").write_bytes(b"extra")
    gh = tmp_path / "gh"
    gh.write_text(
        '#!/bin/sh\ncase "$2" in\n view) printf "%s" "$METADATA";;\n'
        ' download) cp "$FIXTURE"/* "$7/";;\n *) exit 9;;\nesac\n'
    )
    gh.chmod(0o755)
    metadata = {
        "targetCommitish": "a" * 40 if mutate == "wrong-head" else head,
        "tagName": tag,
        "isDraft": mutate != "public",
    }
    result = subprocess.run(
        ["bash", ROOT / "scripts/verify_promotion.sh", "draft", tmp_path / "download"],
        env={
            **os.environ,
            "PATH": f"{tmp_path}:{os.environ['PATH']}",
            "METADATA": json.dumps(metadata),
            "GH_REPO": "test/fixture",
            "PROVEN_SUMS": proof,
            "CANDIDATE_SHA": head,
            "FIXTURE": str(fixture),
        },
        check=False,
    )
    assert (result.returncode == 0) == (mutate == "none")


@pytest.mark.skipif(
    sys.platform == "win32", reason="the promotion job's bash script, run on Linux only"
)
@pytest.mark.parametrize("phase", ["draft", "sealed", "published", "ambiguous", "foreign"])
def test_resume_requires_one_release_at_the_proven_commit(tmp_path, phase):
    head = "b" * 40
    candidate = "candidate-0.9.12-" + head[:12]
    tag = "v0.9.12" if phase == "published" else candidate
    draft = phase != "published"
    assets = tmp_path / "assets"
    assets.mkdir()
    (assets / "cli.gz").write_bytes(b"packaged")
    manifest = f"{hashlib.sha256(b'packaged').hexdigest()}  cli.gz\n".encode()
    (assets / "SHA256SUMS").write_bytes(manifest)
    if phase in ("sealed", "published"):
        (assets / "SHA256SUMS.sig").write_bytes(b"detached")
    listing = {
        "tag_name": tag,
        "draft": draft,
        "target_commitish": "a" * 40 if phase == "foreign" else head,
        "assets": [{"name": f.name} for f in assets.iterdir()],
    }
    gh = tmp_path / "gh"
    gh.write_text(
        '#!/bin/sh\ncase "$*" in\n'
        "  *matching-refs*) exit 0;;\n"
        '  *commits/v0.9.12*) echo "$CANDIDATE_SHA";;\n'
        '  api*) echo "$LISTING";;\n'
        '  "release view"*) echo "$METADATA";;\n'
        '  "release download"*) cp "$FIXTURE"/* "$7/";;\n'
        "  *) exit 99;;\nesac\n"
    )
    gh.chmod(0o755)
    output = tmp_path / "outputs"
    result = subprocess.run(
        ["bash", ROOT / "scripts/verify_promotion.sh", "resume", tmp_path / "download"],
        env={
            **os.environ,
            "PATH": f"{tmp_path}:{os.environ['PATH']}",
            "GH_REPO": "test/fixture",
            "CANDIDATE_SHA": head,
            "PROVEN_SUMS": hashlib.sha256(manifest).hexdigest(),
            "GITHUB_OUTPUT": str(output),
            "FIXTURE": str(assets),
            "LISTING": json.dumps([[listing] * (2 if phase == "ambiguous" else 1)]),
            "METADATA": json.dumps({"targetCommitish": head, "tagName": tag, "isDraft": draft}),
        },
        check=False,
    )
    if phase in ("foreign", "ambiguous"):
        assert result.returncode != 0
        assert not output.exists()
    else:
        assert result.returncode == 0
        assert output.read_text().strip() == f"phase={phase}"


def test_the_plan_pin_holds_in_a_checkout_with_crlf(tmp_path, monkeypatch):
    """#5088: a Windows checkout can end the hashed helpers with CRLF."""
    (tmp_path / "scripts").mkdir()
    for path in (ROOT / "scripts").iterdir():
        if path.is_file():
            data = path.read_bytes().replace(b"\r\n", b"\n").replace(b"\n", b"\r\n")
            (tmp_path / "scripts" / path.name).write_bytes(data)
    monkeypatch.setattr(sys, "platform", "win32")
    monkeypatch.setitem(globals(), "ROOT", tmp_path)
    test_release_cannot_build()


@pytest.mark.parametrize(
    "name",
    [
        "test_verify_private_draft",
        "test_resume_requires_one_release_at_the_proven_commit",
    ],
)
def test_a_windows_machine_skips_the_linux_promotion_script_tests(monkeypatch, name):
    """#5088: the bash promotion tests skip on Windows even when jq is installed."""
    import runpy
    import shutil

    monkeypatch.setattr(sys, "platform", "win32")
    monkeypatch.setattr(shutil, "which", lambda _cmd: r"C:\Program Files\jq\jq.exe")
    loaded = runpy.run_path(__file__)
    marks = [mark for mark in loaded[name].pytestmark if mark.name == "skipif"]
    assert len(marks) == 1 and marks[0].args == (True,)


_STAGE_GH = """import json, os, shutil, subprocess, sys
from pathlib import Path

state_file = Path(os.environ["GH_STATE_FILE"])
store = state_file.parent / "store"
releases = json.loads(state_file.read_text(encoding="utf-8"))
args = sys.argv[1:]


def emit(payload):
    text = json.dumps(payload)
    if "--jq" in args:
        expr = args[args.index("--jq") + 1]
        sys.exit(subprocess.run(["jq", "-r", expr], input=text, text=True, check=False).returncode)
    print(text)


if args[0] == "api":
    emit(releases)
elif args[:2] == ["release", "view"]:
    positional = [
        a for i, a in enumerate(args[2:], 2)
        if not a.startswith("-") and args[i - 1] not in ("-R", "--repo", "--json", "--jq")
    ]
    found = (
        next((r for r in releases if r["tag_name"] == positional[0]), None)
        if positional
        else next((r for r in releases if not r["draft"]), None)
    )
    if found is None:
        sys.exit(1)
    emit(found)
elif args[:2] == ["release", "create"]:
    tag = args[2]
    if any(r["tag_name"] == tag for r in releases):
        print(f"release {tag} already exists", file=sys.stderr)
        sys.exit(1)
    draft = "--draft" in args
    target = args[args.index("--target") + 1] if "--target" in args else ""
    skip = {"--draft"}
    valued = {"-R", "--repo", "--target", "--title", "--notes-file", "--notes"}
    files, idx = [], 3
    while idx < len(args):
        if args[idx] in valued:
            idx += 2
        elif args[idx] in skip or args[idx].startswith("-"):
            idx += 1
        else:
            files.append(Path(args[idx]))
            idx += 1
    dest = store / tag
    dest.mkdir(parents=True, exist_ok=True)
    for f in files:
        shutil.copy2(f, dest / f.name)
    releases.append({
        "tag_name": tag,
        "tagName": tag,
        "draft": draft,
        "isDraft": draft,
        "target_commitish": target,
        "targetCommitish": target,
        "assets": [{"name": f.name} for f in files],
    })
    state_file.write_text(json.dumps(releases), encoding="utf-8")
elif args[:2] == ["release", "download"]:
    tag = args[2]
    out_dir = Path(args[args.index("-D") + 1]) if "-D" in args else Path.cwd()
    out_dir.mkdir(parents=True, exist_ok=True)
    pattern = args[args.index("-p") + 1] if "-p" in args else None
    for f in (store / tag).iterdir():
        if pattern in (None, f.name):
            shutil.copy2(f, out_dir / f.name)
elif args[:2] == ["release", "delete"]:
    tag = args[2]
    releases = [r for r in releases if r["tag_name"] != tag]
    state_file.write_text(json.dumps(releases), encoding="utf-8")
else:
    sys.exit(99)
"""


def _prepare_stage_attempt(work: Path) -> None:
    builds = work / "builds"
    builds.mkdir(parents=True)
    required = [
        "ragon-glm53-pair-aarch64-unknown-linux-gnu.gz",
        "ragon-rescue-aarch64-unknown-linux-gnu.gz",
        "ragon-rescue-x86_64-unknown-linux-gnu.gz",
        "ragon-sidecars-0.9.12-windows-x86_64.zip",
        "plugins-mirror.tar.zst",
        "ragon-desktop-0.9.12-windows-arm64.files",
        "ragon-desktop-0.9.12-windows-x64.files",
    ]
    for target in ("aarch64-apple-darwin", "x86_64-apple-darwin", "x86_64-pc-windows-msvc"):
        required.extend([f"ragon-rescue-{target}.gz", f"ragon-telemetry-export-{target}.gz"])
    for name in required:
        (builds / name).write_bytes(name.encode("utf-8"))
    rescue = builds / "ragon-rescue-aarch64-unknown-linux-gnu.gz"
    rescue_digest = hashlib.sha256(rescue.read_bytes()).hexdigest()
    (builds / "ragon-aarch64-unknown-linux-gnu.sha256sums").write_text(
        f"{rescue_digest}  {rescue.name}\n", encoding="utf-8"
    )
    (work / "scripts").symlink_to(ROOT / "scripts")
    vectors = work / "ragon-rs" / "vectors"
    vectors.mkdir(parents=True)
    (vectors / "model-registry.json").symlink_to(ROOT / "ragon-rs/vectors/model-registry.json")


@pytest.mark.skipif(sys.platform == "win32", reason="runs Ubuntu stage_candidate.sh bash script")
@pytest.mark.xfail(
    strict=True,
    reason="bug #5486: stage_candidate.sh refuses a rerun without saying how to recover",
)
def test_stage_rerun_after_a_failed_attempt_says_how_to_recover(tmp_path):
    bin_dir = tmp_path / "bin"
    bin_dir.mkdir()
    gh = bin_dir / "gh"
    gh.write_text(f"#!{sys.executable}\n{_STAGE_GH}", encoding="utf-8")
    gh.chmod(0o755)
    state_file = tmp_path / "releases.json"
    state_file.write_text(
        json.dumps(
            [
                {
                    "tag_name": "v0.9.11",
                    "tagName": "v0.9.11",
                    "draft": False,
                    "isDraft": False,
                    "target_commitish": "a" * 40,
                    "targetCommitish": "a" * 40,
                    "assets": [{"name": "plugins-mirror.tar.zst"}],
                }
            ]
        ),
        encoding="utf-8",
    )
    env = {
        **os.environ,
        "PATH": f"{bin_dir}:{os.environ['PATH']}",
        "GH_STATE_FILE": str(state_file),
        "GITHUB_REPOSITORY": "test/fixture",
        "GITHUB_SHA": "b" * 40,
    }
    first_dir = tmp_path / "attempt-1"
    _prepare_stage_attempt(first_dir)
    first = subprocess.run(
        ["bash", str(ROOT / "scripts/stage_candidate.sh")],
        cwd=first_dir,
        env=env,
        capture_output=True,
        text=True,
        check=False,
    )
    assert first.returncode == 0, first.stdout + first.stderr

    second_dir = tmp_path / "attempt-2"
    _prepare_stage_attempt(second_dir)
    rerun = subprocess.run(
        ["bash", str(ROOT / "scripts/stage_candidate.sh")],
        cwd=second_dir,
        env=env,
        capture_output=True,
        text=True,
        check=False,
    )
    said = rerun.stdout + rerun.stderr
    runbook = (ROOT / "docs/dev/release-on-green.md").read_text(encoding="utf-8")
    recovered = rerun.returncode == 0 or ("delete" in said.lower() and "delete" in runbook.lower())
    assert recovered, said
