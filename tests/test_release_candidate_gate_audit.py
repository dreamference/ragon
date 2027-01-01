"""The release-candidate gate audit carries no benchmark figures or private ledger keys (#1840)."""

from __future__ import annotations

import hashlib
import os
import re
import shutil
import subprocess
import sys
from pathlib import Path
from typing import Final

import pytest
import yaml

REPO: Final[Path] = Path(__file__).resolve().parent.parent
AUDIT: Final[Path] = REPO / "docs" / "dev" / "release-candidate-gate-audit.md"
SPEED_FIGURE: Final[re.Pattern[str]] = re.compile(
    r"\b\d+(?:\.\d+)?\s*(?:tok(?:ens?)?/s|tps)\b",
    re.IGNORECASE,
)
PRIVATE_LEDGER_KEYS: Final[tuple[str, ...]] = (
    "release-0.9.8",
    "release-0.9.8.1",
    "w48s-e2e-testpair-1124",
    "w48s-e2e-fleet-gate",
    "rel-0992",
    "rel-0992-switch-reh",
    "rel10-release-night",
    "rel101-release-night",
    "rel11-lead-62",
)
MARKDOWN_LINK: Final[re.Pattern[str]] = re.compile(r"\[[^\]]+\]\(([^)#]+)(?:#[^)]+)?\)")


def test_release_gate_audit_quotes_no_speed_target() -> None:
    """Committed audit text quotes no tokens-per-second target or speed figure."""
    text = AUDIT.read_text(encoding="utf-8")

    assert SPEED_FIGURE.findall(text) == []


def test_release_gate_audit_names_no_private_coordinator_ledger_keys() -> None:
    """Evidence and limits describes private records as private without naming unreadable keys."""
    text = AUDIT.read_text(encoding="utf-8")
    evidence = text.split("## Evidence and limits", maxsplit=1)[1]

    assert [key for key in PRIVATE_LEDGER_KEYS if key in text] == []
    assert "ledger keys are" not in evidence.lower()
    assert "private" in evidence.lower()
    for target in MARKDOWN_LINK.findall(text):
        if target.startswith(("http://", "https://")):
            continue
        assert (AUDIT.parent / target).resolve().is_file(), target


def candidate_workflow() -> dict:
    """Load the entry points and rights of the candidate workflow."""
    return yaml.safe_load(
        (REPO / ".github/workflows/release-candidate.yml").read_text(encoding="utf-8")
    )


def test_trial_staging_has_job_level_read_only_permissions() -> None:
    workflow = candidate_workflow()
    dispatch = workflow.get("on", workflow.get(True))["workflow_dispatch"]
    assert dispatch["inputs"]["trial"]["type"] == "boolean"
    assert dispatch["inputs"]["trial"]["default"] is False
    jobs = workflow["jobs"]
    assert jobs["stage"]["if"] == "${{ !inputs.trial }}"
    assert jobs["stage"]["permissions"]["contents"] == "write"
    assert jobs["stage-trial"]["if"].startswith("inputs.trial && ")
    for name, job in jobs.items():
        if name != "stage":
            assert "write" not in job.get("permissions", workflow["permissions"]).values()
            assert "secrets" not in job and "environment" not in job
    for name in ("Collect and verify the proven engine packages", "Seal the release files"):
        stages = [
            next(step for step in jobs[job]["steps"] if step.get("name") == name)
            for job in ("stage", "stage-trial")
        ]
        assert stages[0]["run"] == stages[1]["run"]
    assert all(
        "verify_promotion.sh draft" not in step.get("run", "")
        for step in jobs["stage-trial"]["steps"]
    )


def run_candidate_stage(
    tmp_path: Path,
    version: str,
    *,
    trial: bool = False,
    corrupt: bool = False,
    known_issues: str | None = None,
) -> subprocess.CompletedProcess[str]:
    """Run the candidate workflow's seal step against small staged files and fake release I/O."""
    jobs = candidate_workflow()["jobs"]
    # On a workflow without a trial entry point, exercising the ordinary entry exposes the write.
    job = jobs.get("stage-trial", jobs["stage"]) if trial else jobs["stage"]
    (seal,) = [step for step in job["steps"] if step.get("name") == "Seal the release files"]
    shutil.copytree(REPO / "scripts", tmp_path / "scripts")
    (tmp_path / "ragon-rs").symlink_to(REPO / "ragon-rs", target_is_directory=True)
    specs = tmp_path / "specs"
    specs.mkdir()
    description = "Release description.\n"
    if version == "0.9.12":
        description += "\n### Known issues\n\n- The preview needs a restart.\n"
    (specs / f"DREAMFERENCE_RELEASE_{version}.md").write_text(
        f"# Notes\n\n---\n\n{description}\n---\n", encoding="utf-8"
    )
    if known_issues is not None:
        (specs / f"DREAMFERENCE_KNOWN_ISSUES_{version}.md").write_text(
            known_issues, encoding="utf-8"
        )
    builds = tmp_path / "builds"
    builds.mkdir()
    targets = (
        "aarch64-unknown-linux-gnu",
        "x86_64-unknown-linux-gnu",
        "aarch64-apple-darwin",
        "x86_64-apple-darwin",
        "x86_64-pc-windows-msvc",
    )
    names = {f"ragon-rescue-{target}.gz" for target in targets}
    names.update(f"ragon-telemetry-export-{target}.gz" for target in targets[2:])
    names.add(f"ragon-desktop-{version}-windows-x64.files")
    if version != "0.9.12":
        names.add(f"Ragon-Setup-{version}-arm64.exe")
        names.add(f"ragon-desktop-{version}-windows-arm64.files")
    names.update(
        {
            "ragon-glm53-pair-aarch64-unknown-linux-gnu.gz",
            "plugins-mirror.tar.zst",
            f"ragon-sidecars-{version}-windows-x86_64.zip",
        }
    )
    for name in names:
        (builds / name).write_bytes(b"staged")
    program = "ragon-rescue-aarch64-unknown-linux-gnu.gz"
    digest = hashlib.sha256((builds / program).read_bytes()).hexdigest()
    (builds / "ragon-aarch64-unknown-linux-gnu.sha256sums").write_text(
        f"{digest}  {program}\n", encoding="ascii"
    )
    if corrupt:
        (builds / program).write_bytes(b"wrong staged file")
    gh = tmp_path / "gh"
    gh.write_text(
        '#!/bin/sh\ncase "$*" in\n'
        '  "api --paginate "*) echo v0.9.11.1;;\n'
        '  "release view "*) ;;\n'
        '  "release create "*) printf "%s\\n" "$@" > draft-arguments; cp notes.md draft-notes;;\n'
        "  *) exit 99;;\nesac\n",
        encoding="utf-8",
    )
    gh.chmod(0o755)
    return subprocess.run(
        ["bash", "-e", "-c", seal["run"]],
        cwd=tmp_path,
        env={
            **os.environ,
            "PATH": f"{tmp_path}:{os.environ['PATH']}",
            "GITHUB_REPOSITORY": "example/product",
            "GITHUB_SHA": "a" * 40,
            "GITHUB_STEP_SUMMARY": str(tmp_path / "summary"),
            "RELEASE_VERSION": version,
            **job.get("env", {}),
        },
        capture_output=True,
        text=True,
        check=False,
    )


@pytest.mark.skipif(sys.platform == "win32", reason="candidate staging targets bash on Linux")
def test_ordinary_dispatch_makes_the_same_0912_draft(tmp_path: Path) -> None:
    done = run_candidate_stage(tmp_path, "0.9.12")
    assert done.returncode == 0, done.stdout + done.stderr
    arguments = (tmp_path / "draft-arguments").read_text(encoding="utf-8").splitlines()
    assert arguments[:6] == [
        "release",
        "create",
        "candidate-0.9.12-aaaaaaaaaaaa",
        "-R",
        "example/product",
        "--draft",
    ]
    assert arguments[arguments.index("--target") + 1] == "a" * 40
    assert arguments[arguments.index("--notes-file") + 1] == "notes.md"
    assert arguments[-1] == "SHA256SUMS"
    assert (tmp_path / "draft-notes").read_text(encoding="utf-8") == (
        "Release description.\n\n### Known issues\n\n- The preview needs a restart.\n"
    )


@pytest.mark.skipif(sys.platform == "win32", reason="candidate staging targets bash on Linux")
@pytest.mark.parametrize("corrupt", [False, True])
def test_trial_checks_the_staged_files_without_creating_a_draft(
    tmp_path: Path, corrupt: bool
) -> None:
    done = run_candidate_stage(tmp_path, "0.9.12", trial=True, corrupt=corrupt)
    assert (done.returncode == 0) is not corrupt, done.stdout + done.stderr
    assert not (tmp_path / "draft-arguments").exists()
    if corrupt:
        assert "FAILED" in done.stdout
    else:
        assert (tmp_path / "SHA256SUMS").is_file()
