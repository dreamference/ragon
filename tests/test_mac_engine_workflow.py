"""The release workflow's Mac engine job: it builds, signs and lists the Mac node's engine tarball.

The workflow is read, never run (docs/dev/macos-signing.md has what is not verified without a Mac
runner and the Apple secrets).
"""

from __future__ import annotations

import hashlib
import importlib.util
import io
import json
import re
import subprocess
import sys
import tarfile
from pathlib import Path

import pytest
import yaml

ROOT = Path(__file__).resolve().parent.parent
WORKFLOWS = ROOT / ".github" / "workflows"
PIN = ROOT / ".github" / "release-engine-macos.json"

_spec = importlib.util.spec_from_file_location(
    "mac_engine_stage", ROOT / "scripts" / "mac_engine_stage.py"
)
stage = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(stage)


def load(name: str) -> dict:
    data = yaml.safe_load((WORKFLOWS / name).read_text(encoding="utf-8"))
    assert isinstance(data, dict)
    return data


def steps(job: str = "build") -> list[dict]:
    return load("mac-engine.yml")["jobs"][job]["steps"]


def step(title: str, job: str = "build") -> dict:
    return next(s for s in steps(job) if s.get("name") == title)


def names(job: str) -> list[str]:
    return [str(s.get("name", s.get("uses", ""))) for s in steps(job)]


def upload(job: str) -> dict:
    return next(
        s for s in steps(job) if str(s.get("uses", "")).startswith("actions/upload-artifact")
    )


def test_the_release_build_calls_the_engine_job_with_the_version_runner_and_sign():
    job = load("release-build.yml")["jobs"]["mac-engine"]
    assert job["uses"] == "./.github/workflows/mac-engine.yml"
    assert job["with"] == {
        "version": "${{ inputs.version }}",
        "macos_runner": "${{ inputs.macos_runner }}",
        "engine_ref": "${{ inputs.engine_ref }}",
        "sign": "${{ inputs.sign }}",
    }
    assert "inputs.build_mac_engine" in job["if"]
    inputs = load("release-build.yml")[True]["workflow_call"]["inputs"]
    assert inputs["build_mac_engine"]["default"] is True
    assert inputs["engine_ref"]["default"] == ""


def test_the_engine_is_the_pinned_submodule_commit_fetched_without_a_token():
    # dreamference/ragon-engine is public: a token that GitHub rejects fails the checkout even of a
    # public repository (run 49659246036), so none is sent.
    engine = step("Engine commit")
    assert "git ls-tree HEAD ragon-engine" in engine["run"]
    assert engine["env"] == {"ENGINE_REF": "${{ inputs.engine_ref }}"}
    checkout = step("Check out the engine")
    assert checkout["with"]["repository"] == "dreamference/ragon-engine"
    assert checkout["with"]["ref"] == "${{ steps.engine.outputs.ref }}"
    assert "token" not in checkout["with"]
    # Every step builds: nothing waits on a token any more.
    assert not any("outputs.build" in str(s.get("if", "")) for s in steps())


def test_no_workflow_passes_an_engine_token():
    for name in ("mac-engine.yml", "release-build.yml", "release.yml", "release-dry-run.yml"):
        assert "RAGON_ENGINE_READ_TOKEN" not in (WORKFLOWS / name).read_text(encoding="utf-8")
    assert "secrets" not in load("mac-engine.yml")[True]["workflow_call"]
    assert "secrets" not in load("release-build.yml")[True]["workflow_call"]
    assert "secrets" not in load("release-build.yml")["jobs"]["mac-engine"]
    assert "secrets" not in load("release.yml")["jobs"]["build"]
    assert "secrets" not in load("release-dry-run.yml")["jobs"]["build"]


def test_the_engine_is_built_where_no_signing_identity_is():
    """#3944: Homebrew's formulae, the engine's build and the sidecars' packages run without one."""
    job = load("mac-engine.yml")["jobs"]["build"]
    assert "environment" not in job
    assert "secrets." not in json.dumps(job) and "scripts/macos/" not in json.dumps(job)
    assert (
        load("mac-engine.yml")["permissions"] == {"contents": "read"} and "permissions" not in job
    )


def test_the_signing_job_signs_the_built_file_and_builds_and_starts_nothing():
    """#3944: only the checkout's scripts and macOS's own tools run beside the identity."""
    job = load("mac-engine.yml")["jobs"]["sign"]
    # It always runs after a build, so a release cannot pass with the signing left out.
    assert job["needs"] == ["build"] and "if" not in job and "continue-on-error" not in job
    order = names("sign")
    assert (
        order.index("The built tarball, by its sum")
        < order.index("Apple signing")
        < order.index("Import the Developer ID")
        < order.index("Sign the engine")
        < order.index("Notarise the engine")
        < order.index("Remove the Developer ID")
    )
    assert order[-1] == "Remove the Developer ID"
    runs = {str(s["name"]): s["run"] for s in job["steps"] if "run" in s}
    assert runs["Sign the engine"].strip() == (
        "python3 scripts/mac_engine_tarball.py sign dist/ragon-engine-macos-arm64-*.tar.gz"
    )
    text = "\n".join(runs.values())
    for other in (
        "brew",
        "pip install",
        "cmake",
        "engine-src",
        "mac_engine_tarball.py verify",
        "--help",
    ):
        assert other not in text, other


@pytest.mark.skipif(sys.platform == "win32", reason="the step is a POSIX shell script")
@pytest.mark.parametrize("change", ["none", "other bytes", "no sum", "a second tarball"])
def test_the_signing_job_takes_only_the_bytes_that_the_build_summed(tmp_path, change):
    """The two jobs' own steps, run: what the build job writes is what the signing job accepts."""
    (tmp_path / "bin").mkdir()
    if not any(Path(folder, "shasum").exists() for folder in ("/usr/bin", "/bin")):
        shasum = tmp_path / "bin/shasum"  # macOS's, on the sum tool that this machine has
        shasum.write_text(
            '#!/bin/sh\n[ "$1 $2" = "-a 256" ] || exit 64\nshift 2\nexec sha256sum "$@"\n'
        )
        shasum.chmod(0o755)
    (tmp_path / "dist").mkdir()
    built = tmp_path / "dist/ragon-engine-macos-arm64-0.9.13.tar.gz"
    built.write_bytes(b"the build")
    output = tmp_path / "output"

    def run(script: str, **env: str) -> int:
        path = f"{tmp_path / 'bin'}:/usr/bin:/bin"
        return subprocess.run(
            ["bash", "-e", "-c", script],
            cwd=tmp_path,
            env={"PATH": path, "GITHUB_OUTPUT": str(output), **env},
            check=False,
        ).returncode

    summed = next(s for s in steps() if s.get("id") == "sum")
    assert run(summed["run"]) == 0
    digest = output.read_text().strip().removeprefix("sha256=")
    assert digest == hashlib.sha256(b"the build").hexdigest()
    assert load("mac-engine.yml")["jobs"]["build"]["outputs"] == {
        "sha256": "${{ steps.sum.outputs.sha256 }}"
    }
    check = step("The built tarball, by its sum", "sign")
    assert check["env"] == {"BUILT_SHA256": "${{ needs.build.outputs.sha256 }}"}
    if change == "other bytes":
        built.write_bytes(b"other")
    elif change == "no sum":
        digest = ""
    elif change == "a second tarball":
        built.with_name("ragon-engine-macos-arm64-0.9.12.tar.gz").write_bytes(b"other")
    assert (run(check["run"], BUILT_SHA256=digest) == 0) == (change == "none")


def test_the_signed_tarball_replaces_the_built_one_and_every_later_job_takes_it():
    """One artifact name: a release never holds both, and nothing after the signing uses the first."""
    first, second = upload("build"), upload("sign")
    assert second["with"] == {**first["with"], "overwrite": True}
    assert "if" not in first
    assert second["if"] == "${{ steps.apple.outputs.sign == 'true' }}"
    order = names("sign")
    assert order.index("Notarise the engine") < steps("sign").index(second)
    jobs = load("mac-engine.yml")["jobs"]
    assert set(jobs) == {"pin", "build", "sign", "start", "image-daemon"}
    for later in ("start", "image-daemon"):
        assert jobs[later]["needs"] == ["sign"]


def test_the_shipped_engine_is_started_away_from_the_signing_identity():
    """The hardened runtime may stop a program: the file that ships is unpacked and started."""
    job = load("mac-engine.yml")["jobs"]["start"]
    assert "environment" not in job and "if" not in job and "continue-on-error" not in job
    assert "secrets." not in json.dumps(job)
    # The build's own runner: an engine built for a newer macOS does not start on an older one.
    assert job["runs-on"] == load("mac-engine.yml")["jobs"]["build"]["runs-on"]
    assert step("The shipped engine starts", "start")["run"].strip() == (
        "python3 scripts/mac_engine_tarball.py verify dist/ragon-engine-macos-arm64-*.tar.gz"
    )


def test_the_build_is_metal_ninja_and_the_tarball_script():
    order = names("build")
    build = step("Build and pack the engine")
    assert build["env"]["CMAKE_GENERATOR"] == "Ninja"
    assert "scripts/mac_engine_tarball.py build --engine-src engine-src" in build["run"]
    tools = step("Build tools")["run"]
    for formula in ("ninja", "cmake", "nlohmann-json", "pcre2", "icu4c"):
        assert formula in tools
    # cmake/grammar.cmake stops the Metal configure without the XGrammar prebuilt.
    assert (
        order.index("Build tools")
        < order.index("XGrammar")
        < order.index("Build and pack the engine")
    )
    assert "engine-src/scripts/build_xgrammar.sh" in step("XGrammar")["run"]


def test_only_the_tarball_is_uploaded_so_sha256sums_lists_it():
    for job in ("build", "sign"):
        assert upload(job)["with"]["path"] == "dist/ragon-engine-macos-arm64-*.tar.gz"
        assert upload(job)["with"]["if-no-files-found"] == "error"
    # release.yml sums every file the builds upload.
    assert "find artifacts -type f" in (WORKFLOWS / "release.yml").read_text(encoding="utf-8")


def test_the_packed_runtime_runs_the_real_image_daemon_away_from_the_signing_key(
    tmp_path, monkeypatch
):
    job = load("mac-engine.yml")["jobs"]["image-daemon"]
    assert job["needs"] == ["sign"]
    assert "environment" not in job and "continue-on-error" not in job and "if" not in job
    assert "secrets." not in json.dumps(job)
    run = next(s for s in job["steps"] if s.get("name") == "The daemon embeds and searches")
    assert run["env"] == {"RAGON_RELEASE_GATE": "1"}
    assert "sidecars/python/bin/python3" in run["run"]
    prepare = job["steps"][job["steps"].index(run) - 1]
    assert "tar -xzf dist/ragon-engine-macos-arm64-*.tar.gz" in prepare["run"]
    assert 'pip install -e ".[dev]" pytest' in prepare["run"]
    assert "pip install" not in run["run"]
    assert "pytest -q tests/test_mac_image_daemon_real.py" in run["run"]
    python = tmp_path / "python"
    python.write_text('#!/bin/bash\nprintf "%s\\n" "$PYTEST_SUMMARY"\nexit "$PYTEST_STATUS"\n')
    python.chmod(0o755)
    monkeypatch.setenv("PATH", str(tmp_path), prepend=":")
    monkeypatch.setenv("RUNNER_TEMP", str(tmp_path))
    for summary, status, expected in (
        ("2 passed in 1.00s", "0", 0),
        ("2 passed, 1 warning in 1.00s", "0", 0),
        ("1 passed, 1 skipped in 1.00s", "0", 1),
        ("2 passed in 1.00s", "1", 1),
    ):
        monkeypatch.setenv("PYTEST_SUMMARY", summary)
        monkeypatch.setenv("PYTEST_STATUS", status)
        result = subprocess.run(
            ["/bin/bash", "-c", run["run"]], capture_output=True, text=True, check=False
        )
        assert result.returncode == expected, result.stdout + result.stderr


def test_the_job_is_codeowned():
    owners = (ROOT / ".github" / "apps" / "CODEOWNERS").read_text(encoding="utf-8")
    assert "/.github/workflows/mac-engine.yml" in owners


def test_the_release_environment_is_asked_for_only_when_signing_is():
    data = load("mac-engine.yml")
    assert data["jobs"]["sign"]["environment"] == "${{ inputs.sign && 'release' || '' }}"
    sign = data[True]["workflow_call"]["inputs"]["sign"]
    assert sign["type"] == "boolean" and sign["default"] is False


def test_a_signed_build_without_a_version_fails():
    run = step("Build and pack the engine")["run"]
    assert '"$SIGN" == "true" && -z "$INPUT_VERSION"' in run
    assert step("Build and pack the engine")["env"]["SIGN"] == "${{ inputs.sign }}"


def test_the_hosted_fallback_has_the_macos_26_sdk():
    # device.mm uses MTLLanguageVersion4_0 (Metal 4): macos-15's default Xcode cannot compile it.
    job = load("mac-engine.yml")["jobs"]["build"]
    assert "'\"macos-26\"'" in job["runs-on"]


# --- The tarball built on our own Mac, staged for the release the pin names ---------------------


def tarball(path: Path, serve: bytes = b"serve") -> Path:
    with tarfile.open(path, "w:gz") as tar:
        info = tarfile.TarInfo("bin/ragon-serve")
        info.size = len(serve)
        tar.addfile(info, io.BytesIO(serve))
    return path


def pin_for(path: Path, serve: bytes = b"serve", version: str = "0.9.10") -> dict:
    return {
        "version": version,
        "engine_commit": "7014eb5d68c24d7551055a6594c162b21624be55",
        "asset": f"ragon-engine-macos-arm64-{version}.tar.gz",
        "staged_release": f"engine-stage-macos-{version}",
        "tarball_sha256": hashlib.sha256(path.read_bytes()).hexdigest(),
        "ragon_serve_sha256": hashlib.sha256(serve).hexdigest(),
        "minos": "27.2",
        "built_on": "our own Mac (Apple M5), not a GitHub runner",
    }


def test_the_pin_names_the_staged_tarball_and_where_it_was_built():
    pin = stage.load_pin(PIN)
    assert set(pin) == set(stage.KEYS)
    assert pin["asset"] == f"ragon-engine-macos-arm64-{pin['version']}.tar.gz"
    assert pin["staged_release"] == f"engine-stage-macos-{pin['version']}"
    assert re.fullmatch(r"our own Mac \(Apple M\d[ \w]*\), not a GitHub runner", pin["built_on"])
    owners = (ROOT / ".github" / "apps" / "CODEOWNERS").read_text(encoding="utf-8")
    assert "/.github/release-engine-macos.json" in owners
    assert "/scripts/mac_engine_stage.py" in owners


def test_a_pin_without_a_sha256_is_refused(tmp_path):
    pin = json.loads(PIN.read_text(encoding="utf-8"))
    pin["tarball_sha256"] = "7aaf08cd"
    (tmp_path / "pin.json").write_text(json.dumps(pin), encoding="utf-8")
    with pytest.raises(SystemExit, match="tarball_sha256 is not a SHA-256"):
        stage.load_pin(tmp_path / "pin.json")


def test_only_the_pinned_version_is_staged():
    pin = stage.load_pin(PIN)
    assert stage.staged(pin, pin["version"])
    assert stage.staged(pin, pin["version"], submodule=pin["engine_commit"])
    for other in ("", f"{pin['version']}-rc.94", f"{pin['version']}-dev.12", f"{pin['version']}.1"):
        assert not stage.staged(pin, other)
    # The pinned version building another engine than the staged one stops the release.
    with pytest.raises(SystemExit, match="but the staged tarball is"):
        stage.staged(pin, pin["version"], engine_ref="0" * 40)


def test_the_pinned_tarball_is_taken(tmp_path):
    path = tarball(tmp_path / "ragon-engine-macos-arm64-0.9.10.tar.gz")
    stage.check(path, pin_for(path))


def test_a_tarball_off_the_pin_is_refused(tmp_path):
    path = tarball(tmp_path / "ragon-engine-macos-arm64-0.9.10.tar.gz")
    pin = pin_for(path)
    with pytest.raises(SystemExit, match="the pin is"):
        stage.check(path, dict(pin, tarball_sha256="0" * 64))
    with pytest.raises(SystemExit, match=r"bin/ragon-serve in .* the pin is"):
        stage.check(path, dict(pin, ragon_serve_sha256="0" * 64))
    other = tarball(tmp_path / "ragon-engine-macos-arm64-0.9.9.tar.gz")
    with pytest.raises(SystemExit, match="is not the pinned asset"):
        stage.check(other, pin_for(other))


def test_a_download_off_the_pin_is_refused_and_removed(tmp_path, monkeypatch):
    good = tarball(tmp_path / "good.tar.gz")
    pin = dict(pin_for(good), asset="ragon-engine-macos-arm64-0.9.10.tar.gz")
    bad = tarball(tmp_path / "bad.tar.gz", b"another serve").read_bytes()
    release = {
        "draft": True,
        "name": pin["staged_release"],
        "assets": [{"name": pin["asset"], "id": 7}],
    }

    def gh_api(path: str, *headers: str) -> bytes:
        return json.dumps([release]).encode() if "releases?" in path else body

    monkeypatch.setattr(stage, "gh_api", gh_api)
    out = tmp_path / "artifacts"
    body = bad
    with pytest.raises(SystemExit, match="the pin is"):
        stage.fetch(pin, "owner/repo", out)
    assert list(out.iterdir()) == []
    body = good.read_bytes()
    got = stage.fetch(pin, "owner/repo", out)
    assert got.read_bytes() == body
    # Only the tarball: the build path uploads no sums file either, so the release's asset list
    # stays the same whichever way the engine came.
    assert [p.name for p in out.iterdir()] == [pin["asset"]]
    # Only a draft of the pinned name is the stage.
    release["draft"] = False
    with pytest.raises(SystemExit, match="0 draft releases"):
        stage.fetch(pin, "owner/repo", out)


def test_the_staged_version_builds_nothing_on_a_mac():
    jobs = load("mac-engine.yml")["jobs"]
    assert jobs["pin"]["runs-on"] == "ubuntu-latest"
    decide = next(s for s in jobs["pin"]["steps"] if s.get("id") == "decide")
    assert "scripts/mac_engine_stage.py decide" in decide["run"]
    assert jobs["pin"]["outputs"]["staged"] == "${{ steps.decide.outputs.staged }}"
    assert jobs["build"]["needs"] == ["pin"]
    assert jobs["build"]["if"] == "${{ needs.pin.outputs.staged != 'true' }}"


def test_the_release_job_takes_the_staged_tarball_before_the_checks():
    job = load("release.yml")["jobs"]["release"]
    assert job["permissions"]["contents"] == "write"
    names = [str(s.get("name", s.get("uses", ""))) for s in job["steps"]]
    download = next(i for i, n in enumerate(names) if n.startswith("actions/download-artifact"))
    staged = names.index("The staged Mac engine")
    assert download < staged < names.index("Check the builds' checksums")
    assert staged < names.index("Write and sign SHA256SUMS")
    assert staged < names.index("Check the assets against the previous release")
    run = job["steps"][staged]["run"]
    assert "mac_engine_stage.py --pin source/.github/release-engine-macos.json" in run
    assert "--out artifacts/ragon-engine-macos-arm64" in run
    assert job["steps"][staged]["env"] == {"GH_TOKEN": "${{ github.token }}"}
    sparse = job["steps"][0]["with"]["sparse-checkout"]
    assert ".github/release-engine-macos.json" in sparse and "scripts/mac_engine_stage.py" in sparse
    publish = job["steps"][names.index("Publish GitHub release")]
    assert publish["env"]["MAC_ENGINE_STAGED"] == "${{ steps.mac_stage.outputs.staged }}"
    assert (
        "The macOS engine was built from ragon-engine ${MAC_ENGINE_COMMIT} on "
        "${MAC_ENGINE_BUILT_ON}." in publish["run"]
    )


def test_the_packer_is_given_the_sidecar_runtime():
    # Row 11: without --sidecars the tarball had no sidecars/ and Mac nodes lost all three daemons.
    assert "--sidecars sidecars-bundle" in step("Build and pack the engine")["run"]
    assert "python/bin/python3" in step("Sidecar runtime")["run"]


def test_the_sidecar_runtime_is_produced_before_the_packer_runs():
    order = names("build")
    assert order.index("Sidecar runtime") < order.index("Build and pack the engine")
    run = step("Sidecar runtime")["run"]
    assert "scripts/mac_sidecars_bundle.py build --out sidecars-bundle" in run
    pack = step("Build and pack the engine")["run"]
    assert "--sidecars sidecars-bundle" in pack and "mac_engine_tarball.py build" in pack


def test_the_engine_build_comment_sits_beside_the_engine_build():
    lines = (
        (Path(__file__).resolve().parent.parent / ".github/workflows/mac-engine.yml")
        .read_text()
        .splitlines()
    )
    build = next(i for i, line in enumerate(lines) if "name: Build and pack the engine" in line)
    assert lines[build - 1].lstrip().startswith("#")
    assert "Builds the Metal ragon-serve" in "\n".join(lines[build - 3 : build])


@pytest.mark.xfail(
    strict=True, reason="bug #6885: the flag check fetches only Linux engine sources"
)
def test_engine_flags_workflow_fetches_both_native_release_pins():
    steps = load("engine-flags.yml")["jobs"]["engine-flags"]["steps"]
    fetch = next(
        s["run"]
        for s in steps
        if s.get("name") == "Fetch the source used by each pinned server image"
    )
    assert ".github/release-engine-macos.json" in fetch
    assert ".github/release-engine-windows.json" in fetch
