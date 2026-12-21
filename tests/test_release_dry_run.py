"""The nightly release dry run (release-dry-run.yml) and the build workflow it shares with release.yml.

The workflows are read, never run: their shape is asserted. What matters is that the dry run runs
the release's own build and test jobs (one file, release-build.yml, called by both, so the two cannot
drift) and that nothing in it can tag, sign with the release key or publish.
"""

from __future__ import annotations

import re
from pathlib import Path
from typing import Any, Final

import yaml

ROOT: Final = Path(__file__).resolve().parent.parent
WORKFLOWS: Final = ROOT / ".github" / "workflows"
BUILD_JOBS: Final = {
    "test",
    "release-note-row",
    "python-dist",
    "desktop",
    "desk-bundles",
    "ragon",
    "windows",
    "wsl-distribution",
    "ragon-clients",
    "mac-engine",
    "desktop-mac",
}
PUBLISHING: Final = (
    "gh release",
    "git tag",
    "git push",
    "RELEASE_SIGNING_KEY",
    "ssh-keygen",
    "attest-build-provenance",
)


def workflow(name: str) -> dict[Any, Any]:
    data = yaml.safe_load((WORKFLOWS / name).read_text(encoding="utf-8"))
    assert isinstance(data, dict)
    return data


def trigger(data: dict[Any, Any]) -> dict[str, Any]:
    # PyYAML reads the bare key `on` as True.
    value = data.get("on", data.get(True))
    assert isinstance(value, dict)
    return value


def granted(data: dict[Any, Any]) -> list[dict[str, str]]:
    """Every permissions block in a workflow: the top level's and each job's."""
    blocks = [data.get("permissions", {})]
    blocks += [job.get("permissions", {}) for job in data["jobs"].values()]
    return blocks


def test_the_release_keeps_only_its_own_jobs_and_calls_the_shared_build() -> None:
    jobs = workflow("release.yml")["jobs"]
    assert set(jobs) == {"validate", "mac-clients", "build", "suites", "release"}
    assert jobs["build"]["uses"] == "./.github/workflows/release-build.yml"
    assert jobs["release"]["needs"] == ["validate", "build", "mac-clients", "suites"]
    assert "needs.build.result == 'success'" in jobs["release"]["if"]
    # Every input the release dispatch takes for its builds reaches the shared workflow.
    inputs = trigger(workflow("release.yml"))["workflow_dispatch"]["inputs"]
    passed = jobs["build"]["with"]
    # mac_clients goes to the mac-clients job, whose lists then reach the build.
    for name in set(inputs) - {
        "prerelease",
        "draft",
        "generated_notes",
        "allow_fewer_assets",
        "mac_clients",
    }:
        assert passed[name] == f"${{{{ inputs.{name} }}}}", name


def test_only_the_release_job_can_write_and_only_a_dispatch_starts_it() -> None:
    # Security review, finding 2: a moved tag must not run with a token that publishes.
    release = workflow("release.yml")
    assert set(trigger(release)) == {"workflow_dispatch"}
    assert release["permissions"] == {"contents": "read"}
    for name, job in release["jobs"].items():
        writes = {key for key, value in job.get("permissions", {}).items() if value == "write"}
        # And mac-clients, which only reads the draft holding the Mac files staged from our own Mac
        # (only a token that can write sees a draft): contents alone, no environment, no secret.
        reader = job.get("permissions") == {"contents": "write"} and "environment" not in job
        assert not writes or name == "release" or (name == "mac-clients" and reader), name
    assert release["jobs"]["release"]["permissions"]["contents"] == "write"
    # An input reaches shell code only as a validated boolean; any other goes through env.
    inputs = trigger(release)["workflow_dispatch"]["inputs"]
    for job in release["jobs"].values():
        for step in job.get("steps", []):
            for name in re.findall(r"\$\{\{\s*inputs\.(\w+)\s*\}\}", step.get("run", "")):
                assert inputs[name]["type"] == "boolean", (step.get("name"), name)


def test_the_shared_build_holds_every_build_and_publishes_nothing() -> None:
    build = workflow("release-build.yml")
    assert set(trigger(build)) == {"workflow_call"}
    assert set(build["jobs"]) == BUILD_JOBS
    for block in granted(build):
        assert set(block.values()) <= {"read"}, block
    text = (WORKFLOWS / "release-build.yml").read_text(encoding="utf-8")
    for word in PUBLISHING:
        assert word not in text, word
    # The release's defaults are the shared workflow's, so a dry run that passes none builds them.
    release_inputs = trigger(workflow("release.yml"))["workflow_dispatch"]["inputs"]
    build_inputs = trigger(build)["workflow_call"]["inputs"]
    for name, spec in build_inputs.items():
        if name in release_inputs:
            assert spec.get("default") == release_inputs[name].get("default"), name
    assert build_inputs["sign"]["default"] is False


def test_the_dry_run_runs_by_hand_and_the_timer_and_calls_the_same_build_and_calls_the_same_build() -> (
    None
):
    dry = workflow("release-dry-run.yml")
    on = trigger(dry)
    # gx10's ragon-release-dry-run.timer is the only scheduler (a second one ran it twice a day).
    assert "schedule" not in on
    assert "workflow_dispatch" in on
    jobs = dry["jobs"]
    build = jobs["build"]
    assert build["uses"] == "./.github/workflows/release-build.yml"
    assert build["needs"] == "gate"
    # Every platform: the clients and the Mac dmgs, which a release dispatch leaves to an input.
    assert build["with"]["build_clients"] is True
    # Never the release environment, so never the Apple identity either.
    assert build["with"]["sign"] is False
    assert not {"run_tests", "build_windows", "build_desktop", "build_ragon"} & set(build["with"])


def test_the_dry_run_cannot_tag_sign_or_publish() -> None:
    dry = workflow("release-dry-run.yml")
    text = (WORKFLOWS / "release-dry-run.yml").read_text(encoding="utf-8")
    for word in PUBLISHING:
        assert word not in text, word
    assert "environment:" not in text
    assert not any("environment" in job for job in dry["jobs"].values())
    assert "secrets." not in text
    assert dry["permissions"] == {"contents": "read"}
    # Only the report may write, and only issues.
    for name, job in dry["jobs"].items():
        writes = {key for key, value in job.get("permissions", {}).items() if value == "write"}
        assert writes == ({"issues"} if name == "report" else set()), name


def test_a_scheduled_run_is_skipped_when_main_has_not_moved() -> None:
    gate = workflow("release-dry-run.yml")["jobs"]["gate"]
    check = next(s for s in gate["steps"] if s.get("id") == "check")
    run = str(check["run"])
    assert '"$EVENT" == "schedule"' in run
    assert "release-dry-run.yml/runs?branch=main&status=success&per_page=1" in run
    assert '"$last" == "$GITHUB_SHA"' in run
    assert "run=false" in run


def test_the_report_opens_updates_and_closes_one_issue() -> None:
    report = workflow("release-dry-run.yml")["jobs"]["report"]
    assert report["needs"] == ["gate", "build", "suites"]
    assert report["if"].startswith("${{ !cancelled()")
    assert report["env"]["TITLE"] == "Release dry run failing"
    run = str(report["steps"][0]["run"])
    assert 'select(.title == \\"$TITLE\\")' in run
    assert "--paginate" in run and "/jobs?per_page=100" in run
    assert 'gh issue create --title "$TITLE"' in run
    assert 'gh issue edit "$number"' in run
    assert 'gh issue close "$number"' in run
    assert '"$GITHUB_REF" == "refs/heads/main"' in run


def test_electron_is_fetched_once_before_any_desktop_test() -> None:
    # Electron's package fetches its binary on first `require`; vitest's workers raced to do it.
    for name, job in (
        ("release-build.yml", "desktop"),
        ("windows.yml", "desktop"),
        ("mac-preview.yml", "build"),
    ):
        steps = workflow(name)["jobs"][job]["steps"]
        electron = [s for s in steps if s.get("working-directory") == "desktop/electron"]
        lines = "\n".join(str(s["run"]) for s in electron).splitlines()
        script = "\n".join(line for line in lines if not line.lstrip().startswith("#"))
        fetch = script.index("node node_modules/electron/install.js")
        assert script.index("npm ci") < fetch < script.index("npm test"), name
        assert all(m.start() > fetch for m in re.finditer(r"npm test|vitest", script)), name


def test_the_release_build_tests_every_ragon_rs_package() -> None:
    """Audit row 45: a crate added under ragon-rs/ must join the release's `cargo test`, or this fails.

    The export's codex-rs workspace holds the launcher and every crate reachable from it by path
    dependency, minus the ones the export excludes (those declare their own `[workspace]`). A `-p`
    naming anything else makes Cargo abort package selection; such a crate is tested by manifest.
    """
    import tomllib

    root = ROOT / "ragon-rs"
    manifests = {
        path.parent: tomllib.loads(path.read_text(encoding="utf-8"))
        for path in [root / "Cargo.toml", *root.glob("*/Cargo.toml")]
    }
    names = {d: m["package"]["name"] for d, m in manifests.items()}

    def path_deps(directory: Path) -> list[Path]:
        manifest = manifests[directory]
        tables = [manifest, *manifest.get("target", {}).values()]
        specs = [
            spec
            for table in tables
            for kind in ("dependencies", "dev-dependencies", "build-dependencies")
            for spec in table.get(kind, {}).values()
        ]
        paths = [
            (directory / spec["path"]).resolve()
            for spec in specs
            if isinstance(spec, dict) and "path" in spec
        ]
        return [path for path in paths if path in manifests]

    reachable, queue = set(), [root.resolve()]
    while queue:
        directory = queue.pop()
        if directory not in reachable:
            reachable.add(directory)
            queue.extend(path_deps(directory))
    standalone = {d for d, m in manifests.items() if "workspace" in m}
    members = {names[d] for d in reachable - standalone}
    leaves = {names[d] for d in set(manifests) - reachable - standalone}
    exported = {names[d] for d in standalone}
    # The export excludes exactly the standalone crates from its workspace.
    builder = (ROOT / "dreamference/runner/codex_branded_builder.py").read_text(encoding="utf-8")
    excluded = set(
        re.findall(r'"ragon/([\w-]+)"', builder.split("exclude = [", 1)[1].split("]", 1)[0])
    )
    assert excluded <= {d.name for d in standalone}

    steps = {
        step["name"]: step["run"]
        for step in yaml.safe_load((WORKFLOWS / "release-build.yml").read_text(encoding="utf-8"))[
            "jobs"
        ]["ragon"]["steps"]
        if "name" in step and "run" in step
    }
    selected = set(re.findall(r"-p (\S+)", steps["Test every ragon-rs crate"]))
    assert selected == members, (
        selected ^ members,
        "-p must name exactly the exported workspace's members",
    )

    def looped(step: str) -> set[str]:
        loop = re.search(r"for crate in ([^;]+); do", steps[step])
        assert loop and "--manifest-path" in steps[step]
        return {"ragon-" + c for c in loop.group(1).split()}

    assert looped("Test the standalone ragon-rs crates in the export") == exported
    leaf_step = steps["Test the leaf ragon-rs crates"]
    assert set(re.findall(r"-p (\S+)", leaf_step)) == leaves
    listed = set(re.findall(r'"ragon/([\w-]+)"', leaf_step))
    assert listed == {d.name for d in manifests if names[d] in leaves}


def test_the_e2e_step_leaves_no_spec_a_reason_to_skip_but_the_gate_fixtures() -> None:
    """The e2e step feeds the look and theme specs.

    The guard fails on any skip outside the fixture-bound specs.
    """
    run = next(
        step["run"]
        for step in yaml.safe_load((WORKFLOWS / "release-build.yml").read_text(encoding="utf-8"))[
            "jobs"
        ]["desktop"]["steps"]
        if step.get("name") == "Electron e2e specs"
    )
    assert 'export RAGON_LOOK_DIR="$RUNNER_TEMP/look"' in run
    assert run.index("RAGON_LOOK_DIR") < run.index("npm run e2e")
    assert run.index("RAGON_E2E_CHROME") < run.index("npm run e2e")
    exempt = re.search(r"grep -vE '([^']+)'", run)
    assert exempt is not None
    fixture_specs = {
        "gate-signin",
        "node-pieces",
        "node-chat",
        "admin-entry",
        "web-signin",
        "gate-forge",
    }
    assert set(exempt.group(1).split("|")) == fixture_specs
    e2e = ROOT / "desktop" / "electron" / "e2e"
    admin = (e2e / "admin-entry.e2e.ts").read_text(encoding="utf-8")
    fixture = re.search(r"const (\w+) = process\.env\.RAGON_GATE_ADMIN_CASE;", admin)
    assert fixture and f"test.skip(!{fixture[1]}," in admin
    # Every spec that skips on an env var is either fed here or exempt above.
    skipping = {
        path.stem.removesuffix(".e2e")
        for path in e2e.glob("*.e2e.ts")
        if re.search(
            r"test\.skip\([^)]*(RAGON_GATE_E7_DIR|RAGON_E2E_NODE|\bout\b|dir\b)",
            path.read_text(encoding="utf-8"),
        )
    }
    assert skipping - (fixture_specs | {"look", "theme"}) == set()


def test_desktop_release_runs_electron_tests_with_the_staged_launcher() -> None:
    steps = workflow("release-build.yml")["jobs"]["desktop"]["steps"]
    step = next(
        s
        for s in steps
        if s.get("working-directory") == "desktop/electron" and "npm test" in s["run"]
    )
    assert (
        step["env"]["RAGON_REAL_BIN"] == "${{ github.workspace }}/desktop/electron/resources/ragon"
    )
    lines = step["run"].splitlines()
    assert lines.index('test -x "$RAGON_REAL_BIN"') < lines.index("npm test")


def test_every_e2e_suite_runs_in_ci_and_a_skip_fails_the_run() -> None:
    """Audit row 46: the Electron specs and the Admin/Ask suites run in CI, headed, and fail on a skip."""
    steps = {s.get("name"): s for s in workflow("release-build.yml")["jobs"]["desktop"]["steps"]}
    desktop = workflow("release-build.yml")["jobs"]["desktop"]
    # A disabled step or job runs nothing and reports green: none of the e2e steps may carry an `if`.
    assert "if" not in desktop or "false" not in str(desktop["if"]).lower()
    for name in ("Electron e2e specs", "Admin and Ask browser suites"):
        assert "if" not in steps[name], name
        assert steps[name].get("continue-on-error") in (None, False), name
    electron = steps["Electron e2e specs"]["run"]
    assert "xvfb-run -a npm run e2e" in electron
    assert "|| true" not in electron
    guard = next(line for line in electron.splitlines() if "grep -E '^ +- +[0-9]+ '" in line)
    assert guard.rstrip().endswith("exit 1; fi")
    admin = steps["Admin and Ask browser suites"]["run"]
    on_disk = {
        p.relative_to(ROOT / "desktop" / "ui").as_posix()
        for p in (ROOT / "desktop" / "ui" / "src" / "admin").rglob("*.e2e.mjs")
    }
    assert on_disk
    for spec in on_disk:
        assert spec in admin, spec
    assert "node --test" in admin and "CHROMIUM_EXECUTABLE" in admin
    qa = (WORKFLOWS / "windows-qa.yml").read_text()
    assert "npm run e2e" in qa
    assert "if ($env:E2E_SKIP_OK -ne 'true') { throw $note }" in qa


def test_the_desktop_job_runs_every_admin_e2e_mjs_suite() -> None:
    """Admin .e2e.mjs suites match neither Vitest nor Playwright; only a `node --test` line runs them."""
    steps = yaml.safe_load((WORKFLOWS / "release-build.yml").read_text())["jobs"]["desktop"][
        "steps"
    ]
    ui = ROOT / "desktop" / "ui"
    on_disk = {p.relative_to(ui).as_posix() for p in (ui / "src" / "admin").rglob("*.e2e.mjs")}
    assert on_disk
    commands = [
        line.strip()
        for s in steps
        if s.get("working-directory") == "desktop/ui"
        for line in s.get("run", "").splitlines()
        if line.strip().startswith("node --test ")  # a commented-out line starts with '#'
    ]
    assert len(commands) == 1
    command = re.sub(r"\s+#.*$", "", commands[0])
    # The step runs in desktop/ui, so the arguments must be paths relative to it, as Node receives them.
    args = command.split()[2:]
    assert set(args) == on_disk and len(args) == len(on_disk)
    assert all((ui / a).is_file() for a in args)
