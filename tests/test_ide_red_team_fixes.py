"""Regression tests for the IDE, sidecar and packaging red-team pass 2 (fix round w2-x-ide).

Static checks of workflows and packaging files; nothing is built, downloaded or signed here.
"""

import hashlib
import os
import re
import subprocess
import sys
from pathlib import Path

import pytest
import yaml

ROOT = Path(__file__).resolve().parent.parent
WORKFLOWS = ROOT / ".github" / "workflows"
JETBRAINS = ROOT / ".github" / "workflows" / "jetbrains-plugin.yml"
BUILD_TOOLS = re.compile(
    r"gradlew|gradle |npm (ci|install|run)|pip install|install_test_deps\.py|cargo (build|test)|mvn "
)


def load(path: Path) -> dict:
    return yaml.safe_load(path.read_text())


def all_steps():
    for path in sorted([*WORKFLOWS.glob("*.yml"), *WORKFLOWS.glob("*.yaml")]):
        for name, job in (load(path).get("jobs") or {}).items():
            for index, step in enumerate(job.get("steps") or []):
                yield path.name, name, index, step


def secret_steps():
    """Every (workflow, job, step index, step) that puts a signing-class secret in its environment."""
    for workflow, job, index, step in all_steps():
        env = " ".join(str(v) for v in (step.get("env") or {}).values())
        if re.search(r"secrets\.\w*(PRIVATE_KEY|P12|P8|SIGN)", env):
            yield workflow, job, index, step


@pytest.mark.parametrize("ending", ["yml", "yaml"])
def test_d2_reads_workflows_with_either_ending(tmp_path, monkeypatch, ending):
    """Tracker #3903: a signing job in a .yaml workflow runs like one in a .yml file."""
    (tmp_path / f"new-signing.{ending}").write_text(
        "jobs:\n"
        "  sign:\n"
        "    steps:\n"
        "      - env:\n"
        "          KEY: ${{ secrets.NEW_SIGNING_KEY }}\n"
        "        run: pip install cryptography\n"
    )
    monkeypatch.setitem(globals(), "WORKFLOWS", tmp_path)
    assert list(secret_steps())


def test_d2_no_step_holding_a_signing_secret_runs_a_dependency_resolving_build():
    bad = [
        (w, j, i) for w, j, i, step in secret_steps() if BUILD_TOOLS.search(step.get("run") or "")
    ]
    assert not bad, bad
    assert any(w == "jetbrains-plugin.yml" for w, _j, _i, _s in secret_steps())


def test_d2_the_jetbrains_build_job_has_no_secret_and_no_environment():
    build = load(JETBRAINS)["jobs"]["build"]
    assert "environment" not in build
    assert "secrets." not in yaml.safe_dump(build)
    assert any("gradlew" in (s.get("run") or "") for s in build["steps"])


def test_d2_the_signing_job_holds_the_key_and_runs_no_build_tool():
    jobs = load(JETBRAINS)["jobs"]
    publish = jobs["publish"]
    assert publish["if"] == (
        "${{ !cancelled() && inputs.upload && needs.build.result == 'success' "
        "&& needs.smoke.result == 'success' }}"
    )
    assert publish["environment"] == "release"
    assert set(publish["needs"]) == {"build", "smoke"}
    assert not BUILD_TOOLS.search("\n".join(s.get("run", "") for s in publish["steps"]))
    holders = [n for n, j in jobs.items() if "JETBRAINS_PRIVATE_KEY" in yaml.safe_dump(j)]
    assert holders == ["publish"]
    assert jobs["smoke"]["needs"] == "build"


@pytest.mark.skipif(sys.platform == "win32", reason="runs Ubuntu jetbrains-plugin.yml bash step")
def test_failed_signer_leaves_no_key_material(tmp_path):
    step = next(s for s in load(JETBRAINS)["jobs"]["publish"]["steps"] if s.get("id") == "sign")
    (tmp_path / "dist").mkdir()
    (tmp_path / "dist/ragon-jetbrains-fixture.zip").touch()
    runner = tmp_path / "runner"
    runner.mkdir()
    # Observe the actual inputs handed to the failing signer.
    java = tmp_path / "java"
    java.write_text(
        "#!/bin/sh\n"
        'while [ "$#" -gt 0 ]; do\n'
        '  case "$1" in\n'
        '    -cert-file) shift; [ "$(cat "$1")" = fixture-chain ] || exit 2;;\n'
        '    -key-file) shift; [ "$(cat "$1")" = fixture-key ] || exit 2;;\n'
        "  esac\n  shift\ndone\nexit 19\n"
    )
    java.chmod(0o700)
    output = tmp_path / "output"
    output.touch()
    env = {
        "VERSION": "fixture",
        "JETBRAINS_CERTIFICATE_CHAIN": "fixture-chain",
        "JETBRAINS_PRIVATE_KEY": "fixture-key",
        "JETBRAINS_PRIVATE_KEY_PASSWORD": "fixture-password",
        "GITHUB_OUTPUT": str(output),
        "RUNNER_TEMP": str(runner),
        "PATH": f"{tmp_path}:{os.defpath}",
    }
    result = subprocess.run(["bash", "-eo", "pipefail", "-c", step["run"]], cwd=tmp_path, env=env)
    assert result.returncode == 19
    assert list(runner.iterdir()) == []
    assert output.read_text() == ""


def test_d2_the_signer_jar_is_pinned_by_address_and_sha256():
    lock = (ROOT / "ide" / "jetbrains" / "signer.lock").read_text()
    url = re.search(r"^SIGNER_URL=(\S+)$", lock, re.M)
    digest = re.search(r"^SIGNER_SHA256=([0-9a-f]{64})$", lock, re.M)
    assert (
        url
        and digest
        and url.group(1).startswith(
            "https://github.com/JetBrains/marketplace-zip-signer/releases/download/"
        )
    )
    steps = "\n".join(s.get("run") or "" for s in load(JETBRAINS)["jobs"]["publish"]["steps"])
    assert "sha256sum -c" in steps and '"$SIGNER_URL"' in steps
    assert steps.index("sha256sum -c") < steps.index("java -jar")


def test_d2_the_gradle_wrapper_jar_matches_its_pin_and_the_build_checks_it_first():
    wrapper = ROOT / "ide" / "jetbrains" / "gradle" / "wrapper"
    want = (wrapper / "gradle-wrapper.jar.sha256").read_text().split()[0]
    assert hashlib.sha256((wrapper / "gradle-wrapper.jar").read_bytes()).hexdigest() == want
    steps = load(JETBRAINS)["jobs"]["build"]["steps"]
    runs = [s.get("run") or "" for s in steps]
    check = next(
        i
        for i, r in enumerate(runs)
        if "sha256sum -c gradle/wrapper/gradle-wrapper.jar.sha256" in r
    )
    first_gradle = next(i for i, r in enumerate(runs) if "gradlew" in r)
    assert check < first_gradle
    assert "distributionSha256Sum=" in (wrapper / "gradle-wrapper.properties").read_text()


REQUIREMENT_FILES = {
    "build-clients.yml": "build-clients.txt",
    "adapter-sign.yml": "adapter-sign.txt",
    "mac-preview.yml": "build-clients.txt",
}


def test_the_windows_launcher_tests_get_the_accounts_packages_from_a_hashed_file():
    text = (ROOT / ".github" / "workflows" / "windows.yml").read_text()
    assert (
        "pip install --require-hashes '--only-binary=:all:' --no-deps "
        "-r .github/ci-requirements/launcher-tests.txt" in text
    )


@pytest.mark.parametrize(("workflow", "requirements"), REQUIREMENT_FILES.items())
def test_d13_the_job_installs_from_a_hashed_requirements_file_only(workflow, requirements):
    text = (ROOT / ".github" / "workflows" / workflow).read_text()
    installs = [line.strip() for line in text.splitlines() if re.search(r"\bpip install\b", line)]
    if workflow == "build-clients.yml":
        assert (
            "python scripts/install_test_deps.py python "
            f"--lock .github/ci-requirements/{requirements} --editable ."
        ) in [line.strip().removeprefix("run: ") for line in text.splitlines()]
        assert not installs
        return

    assert installs
    for line in installs:
        if "-e ." in line:
            assert "--no-deps" in line and "--no-build-isolation" in line
            assert any("--require-hashes" in cmd for cmd in installs[: installs.index(line)])
            continue
        assert "--require-hashes" in line and "only-binary=:all:" in line and "--no-deps" in line, (
            line
        )
        assert f"-r .github/ci-requirements/{requirements}" in line, line
    assert not re.search(r"pip install \"?(rich|requests|toml|pyyaml|huggingface_hub|ruff)", text)


@pytest.mark.parametrize(
    "requirements", [*REQUIREMENT_FILES.values(), "launcher-tests.txt", "windows-builder.txt"]
)
def test_d13_every_requirement_is_exact_and_hashed(requirements):
    body = (ROOT / ".github" / "ci-requirements" / requirements).read_text()
    entries = re.findall(r"^(\S+) \\\n((?:    --hash=sha256:[0-9a-f]{64}(?: \\)?\n)+)", body, re.M)
    names = re.findall(r"^[A-Za-z][^\s#=]*==\S+", body, re.M)
    assert entries and len(entries) == len(names)
    for spec, _hashes in entries:
        assert re.fullmatch(r"[A-Za-z0-9._-]+==[A-Za-z0-9.!+_-]+", spec), spec

    if requirements == "build-clients.txt":
        assert any(spec.startswith("setuptools==") for spec, _hashes in entries)
