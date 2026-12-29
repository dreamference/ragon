"""The Mac clients and dmgs staged from our own Mac, and the workflows that take them.

scripts/mac_clients_stage.py checks them; release.yml's mac-clients job takes them in place of
GitHub's hosted macOS jobs.
"""

from __future__ import annotations

import hashlib
import importlib.util
import json
from pathlib import Path

import pytest
import yaml

ROOT = Path(__file__).resolve().parent.parent
WORKFLOWS = ROOT / ".github" / "workflows"
SPEC = importlib.util.spec_from_file_location(
    "mac_clients_stage", ROOT / "scripts" / "mac_clients_stage.py"
)
assert SPEC and SPEC.loader
stage = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(stage)

VERSION = "0.9.10.1"
ARM = "aarch64-apple-darwin"
INTEL = "x86_64-apple-darwin"
ALL_TARGETS = ["x86_64-unknown-linux-gnu", ARM, INTEL]


def load(name: str) -> dict:
    return yaml.safe_load((WORKFLOWS / name).read_text())


def client(root: Path, target: str) -> None:
    """Files as scripts/package_ragon.sh writes them for one Mac target."""
    lines = []
    for name in stage.BINARIES:
        path = root / f"{name}-{target}.gz"
        path.write_bytes(f"{name} {target}".encode())
        lines.append(f"{hashlib.sha256(path.read_bytes()).hexdigest()}  {path.name}")
    (root / f"ragon-{target}.sha256sums").write_text("\n".join(lines) + "\n")


def staged_dir(tmp_path: Path, targets=(ARM, INTEL), arches=("arm64", "x64")) -> Path:
    root = tmp_path / "assets"
    root.mkdir()
    for target in targets:
        client(root, target)
    for arch in arches:
        (root / f"Ragon-{VERSION}-{arch}-preview.dmg").write_bytes(f"dmg {arch}".encode())
    return root


def pin_for(root: Path, **minos: str) -> dict:
    return stage.write_pin(
        VERSION,
        root,
        f"clients-stage-macos-{VERSION}",
        minos or {ARM: "11.0", INTEL: "10.12"},
        stage.BUILT_ON,
    )


def write(tmp_path: Path, pin: dict) -> Path:
    path = tmp_path / "pin.json"
    path.write_text(json.dumps(pin))
    return path


def test_the_pin_command_writes_a_pin_the_loader_takes(tmp_path):
    root = staged_dir(tmp_path)
    path = tmp_path / "release-clients-macos.json"
    assert (
        stage.main(
            [
                "--pin",
                str(path),
                "pin",
                "--version",
                VERSION,
                "--dir",
                str(root),
                "--staged-release",
                f"clients-stage-macos-{VERSION}",
                "--minos",
                f"{ARM}=11.0",
                "--minos",
                f"{INTEL}=10.12",
            ]
        )
        == 0
    )
    pin = stage.load_pin(path)
    assert set(pin) == set(stage.KEYS)
    assert len(pin["files"]) == 2 * (len(stage.BINARIES) + 1) + 2
    assert pin["built_on"] == "our own Mac (Apple M5), not a GitHub runner"
    stage.check(root, pin)


def test_a_pin_of_the_wrong_shape_is_refused(tmp_path):
    root = staged_dir(tmp_path)
    pin = pin_for(root)
    with pytest.raises(SystemExit, match="is not pinned to a SHA-256"):
        stage.load_pin(
            write(tmp_path, dict(pin, files=dict(pin["files"], **{f"ragon-{ARM}.gz": "d89db4d2"})))
        )
    with pytest.raises(SystemExit, match="is not a Mac client or dmg file"):
        stage.load_pin(
            write(tmp_path, dict(pin, files={"ragon-x86_64-unknown-linux-gnu.gz": "0" * 64}))
        )
    files = {n: d for n, d in pin["files"].items() if n != f"ragon-search-{ARM}.gz"}
    with pytest.raises(SystemExit, match=f"stages {ARM} without ragon-search"):
        stage.load_pin(write(tmp_path, dict(pin, files=files)))
    files = {n: d for n, d in pin["files"].items() if n != f"ragon-{INTEL}.sha256sums"}
    with pytest.raises(SystemExit, match=f"but not ragon-{INTEL}.sha256sums"):
        stage.load_pin(write(tmp_path, dict(pin, files=files)))
    with pytest.raises(SystemExit, match=f"no minos for {INTEL}"):
        stage.load_pin(write(tmp_path, dict(pin, minos={ARM: "11.0"})))
    with pytest.raises(SystemExit, match="lacks staged_release"):
        stage.load_pin(write(tmp_path, {k: v for k, v in pin.items() if k != "staged_release"}))


def test_only_the_pinned_version_in_staged_mode_skips_the_hosted_mac_jobs(tmp_path):
    pin = pin_for(staged_dir(tmp_path))
    assert stage.decide(pin, VERSION) == {
        "staged": True,
        "targets": ["x86_64-unknown-linux-gnu"],
        "arches": [],
    }
    everything = {"staged": False, "targets": ALL_TARGETS, "arches": ["arm64", "x64"]}
    for other in ("", f"{VERSION}-rc.1", "0.9.11"):
        assert stage.decide(pin, other) == everything
    # The hosted cross-check, and no pin at all (the mechanism off).
    assert stage.decide(pin, VERSION, "build") == everything
    assert stage.decide(None, VERSION) == everything
    with pytest.raises(SystemExit, match="neither staged nor build"):
        stage.decide(pin, VERSION, "hosted")


def test_a_partial_stage_builds_the_rest_on_the_hosted_runners(tmp_path):
    # Tonight's case: the Apple silicon client from our Mac, everything else hosted; the hosted
    # arm64 dmg bundles the staged client, which the mac-clients job uploads as this run's artifact.
    pin = pin_for(staged_dir(tmp_path, targets=(ARM,), arches=()), **{ARM: "11.0"})
    stage.load_pin(write(tmp_path, pin))
    assert stage.decide(pin, VERSION) == {
        "staged": True,
        "targets": ["x86_64-unknown-linux-gnu", INTEL],
        "arches": ["arm64", "x64"],
    }


def test_the_decision_prints_the_outputs_and_no_pin_means_off(tmp_path, capsys):
    assert stage.main(["--pin", str(tmp_path / "absent.json"), "decide", "--version", VERSION]) == 0
    out = capsys.readouterr().out.splitlines()
    assert out == [
        "staged=false",
        'targets=["x86_64-unknown-linux-gnu","aarch64-apple-darwin","x86_64-apple-darwin"]',
        'arches=["arm64","x64"]',
    ]
    pin = write(tmp_path, pin_for(staged_dir(tmp_path)))
    assert stage.main(["--pin", str(pin), "decide", "--version", VERSION]) == 0
    assert capsys.readouterr().out.splitlines()[0] == "staged=true"


def test_files_off_the_pin_are_refused(tmp_path):
    root = staged_dir(tmp_path)
    pin = pin_for(root)
    stage.check(root, pin)
    (root / f"Ragon-{VERSION}-x64-preview.dmg").write_bytes(b"another dmg")
    with pytest.raises(SystemExit, match="the pin is"):
        stage.check(root, pin)
    (root / f"Ragon-{VERSION}-x64-preview.dmg").unlink()
    with pytest.raises(SystemExit, match="staged files missing"):
        stage.check(root, pin)


def test_a_sums_file_that_lists_other_files_is_refused(tmp_path):
    root = staged_dir(tmp_path)
    sums = root / f"ragon-{ARM}.sha256sums"
    sums.write_text("\n".join(sums.read_text().splitlines()[:-1]) + "\n")
    with pytest.raises(SystemExit, match=f"ragon-{ARM}.sha256sums does not list the pinned"):
        stage.check(root, pin_for(root))


def test_the_fetch_lays_out_the_artifacts_and_removes_a_mismatch(tmp_path, monkeypatch):
    root = staged_dir(tmp_path)
    pin = pin_for(root)
    names = sorted(pin["files"])
    release = {
        "draft": True,
        "name": pin["staged_release"],
        "assets": [{"name": n, "id": i} for i, n in enumerate(names)],
    }
    bodies = {i: (root / n).read_bytes() for i, n in enumerate(names)}

    def gh_api(path: str, *headers: str) -> bytes:
        if "releases?" in path:
            return json.dumps([release]).encode()
        return bodies[int(path.rsplit("/", 1)[1])]

    monkeypatch.setattr(stage, "gh_api", gh_api)
    out = tmp_path / "staged"
    bodies[0] = b"tampered"
    with pytest.raises(SystemExit, match="the pin is"):
        stage.fetch(pin, "owner/repo", out)
    assert [p for p in out.rglob("*") if p.is_file()] == []
    bodies[0] = (root / names[0]).read_bytes()
    stage.fetch(pin, "owner/repo", out)
    assert sorted(p.name for p in out.iterdir()) == [
        "desktop-mac-arm64",
        "desktop-mac-x64",
        f"ragon-client-{ARM}",
        f"ragon-client-{INTEL}",
    ]
    assert sorted(p.name for p in (out / f"ragon-client-{ARM}").iterdir()) == sorted(
        [f"{b}-{ARM}.gz" for b in stage.BINARIES] + [f"ragon-{ARM}.sha256sums"]
    )
    assert [p.name for p in (out / "desktop-mac-x64").iterdir()] == [
        f"Ragon-{VERSION}-x64-preview.dmg"
    ]
    # Only a draft of the pinned name is the stage, and it must carry every pinned file.
    release["assets"] = release["assets"][1:]
    with pytest.raises(SystemExit, match="lacks"):
        stage.fetch(pin, "owner/repo", tmp_path / "again")
    release["draft"] = False
    with pytest.raises(SystemExit, match="0 draft releases"):
        stage.fetch(pin, "owner/repo", tmp_path / "again")


def test_the_pin_if_present_is_valid_and_owned():
    owners = (ROOT / ".github" / "apps" / "CODEOWNERS").read_text()
    assert "/.github/release-clients-macos.json" in owners
    assert "/scripts/mac_clients_stage.py" in owners
    if stage.PIN.exists():
        pin = stage.load_pin()
        assert pin["staged_release"] == f"clients-stage-macos-{pin['version']}"
        assert stage.decide(pin, pin["version"])["staged"]


def test_the_mac_clients_job_stages_before_the_build_and_uploads_the_hosted_artifact_names():
    release = load("release.yml")
    jobs = release["jobs"]
    job = jobs["mac-clients"]
    # The second writer: it reads the draft and nothing else (no environment, no secret).
    assert job["permissions"] == {"contents": "write"}
    assert "environment" not in job
    assert "secrets." not in json.dumps(job)
    assert job["runs-on"] == "ubuntu-latest"
    sparse = job["steps"][0]["with"]["sparse-checkout"].split()
    assert sparse == [".github/release-clients-macos.json", "scripts/mac_clients_stage.py"]
    decide = next(s for s in job["steps"] if s.get("id") == "decide")
    assert 'mac_clients_stage.py decide --version "$VERSION" --mode "$MODE"' in decide["run"]
    assert decide["env"]["MODE"] == "${{ inputs.build_clients && inputs.mac_clients || 'build' }}"
    fetch = next(s for s in job["steps"] if s.get("id") == "fetch")
    assert "mac_clients_stage.py fetch" in fetch["run"] and "--out staged" in fetch["run"]
    uploads = {
        s["with"]["name"]: s["with"]["path"]
        for s in job["steps"]
        if "upload-artifact" in s.get("uses", "")
    }
    assert uploads == {
        name: f"staged/{name}/*"
        for name in (
            f"ragon-client-{ARM}",
            f"ragon-client-{INTEL}",
            "desktop-mac-arm64",
            "desktop-mac-x64",
        )
    }
    # The build waits for the staged artifacts and builds only what was not staged.
    assert jobs["build"]["needs"] == ["validate", "mac-clients", "advisor-program"]
    assert jobs["build"]["with"]["client_targets"] == "${{ needs.mac-clients.outputs.targets }}"
    assert jobs["build"]["with"]["dmg_arches"] == "${{ needs.mac-clients.outputs.arches }}"
    assert release[True]["workflow_dispatch"]["inputs"]["mac_clients"]["options"] == [
        "staged",
        "build",
    ]
    assert release[True]["workflow_dispatch"]["inputs"]["mac_clients"]["default"] == "staged"
    publish = next(s for s in jobs["release"]["steps"] if s.get("name") == "Publish GitHub release")
    assert publish["env"]["MAC_CLIENTS_STAGED"] == "${{ needs.mac-clients.outputs.staged }}"


def test_the_hosted_matrices_take_the_lists_and_default_to_everything():
    build = load("release-build.yml")["jobs"]
    assert build["ragon-clients"]["with"]["targets"] == "${{ inputs.client_targets }}"
    assert build["desktop-mac"]["with"]["arches"] == "${{ inputs.dmg_arches }}"
    assert "inputs.dmg_arches != '[]'" in build["desktop-mac"]["if"]
    clients = load("build-clients.yml")["jobs"]["build"]["strategy"]["matrix"]
    assert clients == {
        "target": "${{ fromJSON(inputs.targets || '"
        + json.dumps(ALL_TARGETS, separators=(",", ":"))
        + "') }}"
    }
    preview = load("mac-preview.yml")["jobs"]["build"]
    assert preview["strategy"]["matrix"] == {
        "arch": '${{ fromJSON(inputs.arches || \'["arm64","x64"]\') }}'
    }
    assert (
        preview["env"]["TARGET"]
        == "${{ matrix.arch == 'arm64' && 'aarch64-apple-darwin' || 'x86_64-apple-darwin' }}"
    )
    assert "matrix.target" not in (WORKFLOWS / "mac-preview.yml").read_text()
