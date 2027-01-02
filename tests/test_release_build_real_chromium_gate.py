"""The release build runs the real Chromium smoke test against a real browser (tracker #446)."""

import os
import subprocess
import sys
from pathlib import Path
from typing import Any

import pytest
import yaml

ROOT = Path(__file__).resolve().parent.parent
WORKFLOW = ROOT / ".github" / "workflows" / "release-build.yml"
SMOKE = ROOT / "ragon-rs" / "browser" / "tests" / "real_chromium_smoke.rs"
INSTALL = "Install Chromium for the release tests"
CRATES = "Test every ragon-rs crate"
PAGES = "Test the web pages in a real browser"
SHIPPED_PAGES = "Test the web pages in a real browser (shipped TypeScript builders)"


def _steps(job: str = "ragon-crates") -> list[dict[str, Any]]:
    steps = yaml.safe_load(WORKFLOW.read_text(encoding="utf-8"))["jobs"][job]["steps"]
    assert isinstance(steps, list)
    return steps


def _index(name: str, job: str = "ragon-crates") -> int:
    found = [i for i, step in enumerate(_steps(job)) if step.get("name") == name]
    assert len(found) == 1, f"expected one step named {name!r}, found {len(found)}"
    return found[0]


def test_chromium_is_installed_before_the_crate_tests_and_the_step_cannot_be_skipped() -> None:
    assert _index(INSTALL) < _index(CRATES)
    assert _index(INSTALL, "ragon") < _index(PAGES, "ragon")
    for name, job in ((INSTALL, "ragon-crates"), (CRATES, "ragon-crates"), (INSTALL, "ragon")):
        step = _steps(job)[_index(name, job)]
        assert "if" not in step and "continue-on-error" not in step


def test_the_crate_tests_are_a_job_the_release_needs_and_build_the_same_ragon() -> None:
    """GitHub ends a job after 6 hours: with these 170 minutes in it, `ragon` never reached its upload."""
    jobs = yaml.safe_load(WORKFLOW.read_text(encoding="utf-8"))["jobs"]
    ragon, crates = jobs["ragon"], jobs["ragon-crates"]
    assert {"ragon", "ragon-crates"} <= set(jobs["required-jobs"]["needs"])
    for key in ("needs", "if", "runs-on", "env"):
        assert crates.get(key) == ragon.get(key), key
    built = _index("Build ragon")
    assert built == _index("Build ragon", "ragon")
    assert crates["steps"][: built + 1] == ragon["steps"][: built + 1]
    assert crates["steps"][_index(INSTALL)] == ragon["steps"][_index(INSTALL, "ragon")] | {
        "run": crates["steps"][_index(INSTALL)]["run"]
    }
    assert not {s.get("name") for s in crates["steps"][built + 1 :]} & {"Package"}
    assert "upload-artifact" not in str(crates)
    assert CRATES not in [step.get("name") for step in ragon["steps"]]


def test_the_crate_tests_get_that_browser_and_fail_without_one() -> None:
    install, crates = _steps()[_index(INSTALL)], _steps()[_index(CRATES)]
    assert crates["env"]["RAGON_BROWSER_EXECUTABLE"] == (
        f"${{{{ steps.{install['id']}.outputs.executable }}}}"
    )
    assert crates["env"]["RAGON_REQUIRE_CHROME"] == "1"
    assert "-p ragon-browser" in crates["run"]
    source = SMOKE.read_text(encoding="utf-8")
    assert "fn real_chromium_gates_hold_over_the_devtools_pipe()" in source
    assert 'panic!("RAGON_REQUIRE_CHROME=1 but no Chromium-family browser was found")' in source


def test_the_page_tests_look_where_the_browser_was_installed() -> None:
    directory = _steps("ragon")[_index(INSTALL, "ragon")]["env"]["PLAYWRIGHT_BROWSERS_PATH"]
    assert directory == "${{ runner.temp }}/ms-playwright"
    assert (
        'PLAYWRIGHT_BROWSERS_PATH="$RUNNER_TEMP/ms-playwright"'
        in _steps("ragon")[_index(PAGES, "ragon")]["run"]
    )


def test_every_page_test_step_builds_the_server_with_the_shipped_pages() -> None:
    """Without the folder the test server holds no page: `bundled_chunk` then finds no file."""
    page_tests = [
        step
        for step in _steps("ragon")
        if "-p ragon-web-server" in step.get("run", "") and "--test browser_" in step["run"]
    ]
    dist = 'RAGON_WEB_UI_DIST="$GITHUB_WORKSPACE/desktop/ui/dist" \\\n'
    assert [step["name"] for step in page_tests] == [PAGES, SHIPPED_PAGES]
    for step in page_tests:
        assert dist in step["run"], step["name"]


def test_the_browser_keeps_its_own_sandbox() -> None:
    for name in (INSTALL, CRATES):
        assert "no-sandbox" not in str(_steps()[_index(name)])


def _install(tmp_path: Path, browser: Path) -> tuple[int, str]:
    """The step's own script against stand-ins for npm, npx, node and sudo."""
    tools = tmp_path / "bin"
    tools.mkdir()
    for tool, script in (
        ("npm", "exit 0"),
        ("npx", "exit 0"),
        ("node", f"echo '{browser}'"),
        ("sudo", "cat > /dev/null"),
    ):
        (tools / tool).write_text(f"#!/bin/sh\n{script}\n")
        (tools / tool).chmod(0o755)
    output = tmp_path / "output"
    output.touch()
    # GitHub runs a step without `shell:` as `bash -e`.
    status = subprocess.run(
        ["bash", "-e", "-c", _steps()[_index(INSTALL)]["run"]],
        env={"PATH": f"{tools}:{os.environ['PATH']}", "GITHUB_OUTPUT": str(output)},
        capture_output=True,
        timeout=60,
    ).returncode
    return status, output.read_text()


@pytest.mark.skipif(
    sys.platform != "linux", reason="Linux only: the step runs on Ubuntu and needs GNU realpath"
)
def test_the_install_step_names_a_browser_that_runs_and_fails_without_one(tmp_path: Path) -> None:
    for name in ("good", "missing", "broken"):
        (tmp_path / name).mkdir()
    good = tmp_path / "good" / "chrome"
    good.write_text("#!/bin/sh\necho Chromium 1\n")
    good.chmod(0o755)
    assert _install(tmp_path / "good", good) == (0, f"executable={good.resolve()}\n")

    status, output = _install(tmp_path / "missing", tmp_path / "missing" / "chrome")
    assert status != 0 and output == ""

    broken = tmp_path / "broken" / "chrome"
    broken.write_text("#!/bin/sh\nexit 127\n")
    broken.chmod(0o755)
    status, output = _install(tmp_path / "broken", broken)
    assert status != 0 and output == ""
