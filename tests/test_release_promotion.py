"""Only the candidate can produce packages. Promotion consumes a pinned inventory."""

import hashlib
import json
import os
import subprocess
from pathlib import Path

import pytest
import yaml

ROOT = Path(__file__).resolve().parents[1]
WORKFLOWS = ROOT / ".github/workflows"


def jobs(name):
    return yaml.safe_load((WORKFLOWS / name).read_text())["jobs"]


def test_release_cannot_build():
    dispatch = jobs("release.yml")
    assert dispatch["promote"]["if"] == "inputs.version == '0.9.12' && !inputs.winget_refresh && !inputs.prerelease"
    assert dispatch["promote"]["uses"] == "./.github/workflows/release-promote.yml"
    assert dispatch["validate"]["if"] == "${{ !inputs.winget_refresh && inputs.version != '0.9.12' }}"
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
    for name in ("verify_promotion.sh", "promote_engine_tags.sh", "promotion_checksums.py"):
        digest.update((ROOT / "scripts" / name).read_bytes())
    assert digest.hexdigest() == "cad5e56296776f8cb328f8242d8b1252153f77439e8be3fa0aeb38e4b0f7334f"


@pytest.mark.parametrize("mutate", ["none", "asset", "manifest", "both", "extra", "wrong-head", "public"])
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
    metadata = dict(targetCommitish="a" * 40 if mutate == "wrong-head" else head,
                    tagName=tag, isDraft=mutate != "public")
    result = subprocess.run(
        ["bash", ROOT / "scripts/verify_promotion.sh", "draft", tmp_path / "download"],
        env={**os.environ, "PATH": f"{tmp_path}:{os.environ['PATH']}", "METADATA": json.dumps(metadata),
             "GH_REPO": "test/fixture", "PROVEN_SUMS": proof, "CANDIDATE_SHA": head, "FIXTURE": str(fixture)},
        check=False,
    )
    assert (result.returncode == 0) == (mutate == "none")
