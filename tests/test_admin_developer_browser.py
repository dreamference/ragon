"""Admin > Developer: a source build and a filtered test run, started from the page in a browser.

The web server is the candidate's own `ragon web serve`; the page, the job, `ragon-admin`, the export
of the pinned Codex and its patches are real. The toolchain is a stand-in that records what it was
asked to run: `cargo` (and the seeded `cargo-nextest`), `npm`, and `systemd-run`, which a test's
throwaway HOME cannot use. The node runs a copy of this checkout, so a build writes nothing here.

Gated like tests/test_accounts_page_browser.py (RAGON_E2E_RAGON, RAGON_E2E_PLAYWRIGHT_DIR,
RAGON_E2E_REQUIRE=1). Needs the `codex` submodule, and the network when this machine has never
fetched the pinned V8.
"""

import json
import os
import shlex
import shutil
import subprocess
import sys
from pathlib import Path

import pytest
from conftest import profile_home

from dreamference.runner.codex_test_runner import NEXTEST_VERSION, TEST_BUILD_DISK_GIB
from tests.test_accounts_page_browser import NODE, PASSWORD, PLAYWRIGHT_DIR, RAGON
from tests.test_admin_support_bundle_browser import REPO, admin_node
from tests.test_admin_support_bundle_browser import pytestmark as node_marks

pytestmark = [*node_marks]

DRIVER = Path(__file__).with_name("admin_developer_driver.js")
FILTER = "package(codex-tui) & test(status_line)"

# Every tool appends one JSON line; `cargo build` also leaves the binaries it was asked for, each the
# candidate itself: the node asks its installed `ragon` whether it is air-gapped, and without an
# answer it is.
TOOL = """#!{python}
import json, os, sys
from pathlib import Path
name, args = Path(sys.argv[0]).name, sys.argv[1:]
with open({calls!r}, "a") as calls:
    print(json.dumps([name, *args]), file=calls)
if name == "systemd-run":
    command = args[args.index("--") + 1:]
    os.execvp(command[0], command)
if name == "npm" and args[:1] == ["ci"]:
    Path("node_modules").mkdir()
if name == "npm" and args == ["run", "build"]:
    Path("dist").mkdir(exist_ok=True)
    Path("dist/index.html").write_text("<!doctype html>")
if name == "cargo" and args[:1] == ["metadata"]:
    targets = [{{"name": name, "kind": ["test"]}} for name in ("stdio", "kept")]
    print(json.dumps({{"packages": [{{"name": "codex-code-mode-host", "targets": targets}}]}}))
if name == "cargo" and args[:1] == ["build"] and "--target-dir" in args:
    release = Path(args[args.index("--target-dir") + 1], "release")
    release.mkdir(parents=True, exist_ok=True)
    for flag, value in zip(args, args[1:]):
        if flag == "--bin":
            (release / value).write_text("#!/bin/sh\\nexec " + {ragon!r} + ' "$@"\\n')
            (release / value).chmod(0o755)
if name == "cargo" and args[:2] == ["nextest", "run"]:
    print("stand-in nextest ran", flush=True)
"""


def _checkout(target: Path) -> Path:
    """Copy what a build runs or writes to; link the rest of this checkout."""
    skipped = shutil.ignore_patterns("node_modules", "dist", "__pycache__")
    for entry in REPO.iterdir():
        if entry.name not in {"dreamference", "desktop", ".git"}:
            (target / entry.name).symlink_to(entry.resolve())
    shutil.copytree(REPO / "dreamference", target / "dreamference", ignore=skipped)
    shutil.copytree(REPO / "desktop" / "ui", target / "desktop" / "ui", ignore=skipped)
    (target / "desktop" / "electron").symlink_to(REPO / "desktop" / "electron")
    return target


@pytest.fixture
def node(claim, tmp_path, monkeypatch):
    assert (REPO / "codex" / "codex-rs").is_dir(), "the codex submodule is not checked out"
    monkeypatch.setenv("DREAMFERENCE_SCCACHE", "off")
    calls = tmp_path / "calls.jsonl"
    calls.touch()
    (tmp_path / "checkout").mkdir()
    repo = _checkout(tmp_path / "checkout")
    tool = TOOL.format(python=sys.executable, calls=str(calls), ragon=shlex.quote(RAGON))
    commands = dict.fromkeys(("cargo", "npm", "systemd-run"), tool)
    with admin_node(claim, tmp_path, repo, commands) as served:
        installed = served["home"] / ".local" / "share" / "dreamference" / "ragon" / "bin"
        installed.mkdir(parents=True)
        (installed / "ragon").symlink_to(RAGON)
        cache = served["home"] / ".cache" / "dreamference" / "ragon-codex"
        tools = cache / "tools"
        tools.mkdir(parents=True)
        (tools / "cargo-nextest").touch(mode=0o755)
        (tools / "cargo-nextest.version").write_text(NEXTEST_VERSION)
        # The runner wants room for a real test build, less what an earlier one holds: this sparse
        # file is that earlier build, so a nearly full machine can still run the test.
        (cache / "test-target").mkdir()
        with (cache / "test-target" / "earlier").open("wb") as earlier:
            earlier.truncate((TEST_BUILD_DISK_GIB + 1) << 30)
        # Verified against the pinned checksums again, whoever fetched it.
        fetched = Path(profile_home(), cache.relative_to(served["home"]))
        if (fetched / "rusty_v8").is_dir():
            shutil.copytree(fetched / "rusty_v8", cache / "rusty_v8")
        yield {**served, "calls": calls}


def _start(node, *steps):
    env = dict(
        os.environ,
        BASE=node["base"],
        USER="alice",
        PASSWORD=PASSWORD,
        STEPS=json.dumps(steps),
        NODE_PATH=str(Path(PLAYWRIGHT_DIR) / "node_modules"),
    )
    done = subprocess.run(
        [NODE, str(DRIVER)], env=env, capture_output=True, text=True, timeout=900, check=False
    )
    assert done.returncode == 0, done.stderr[-3000:]
    ran = [json.loads(line) for line in node["calls"].read_text().splitlines()]
    return json.loads(done.stdout.strip().splitlines()[-1]), ran


def _agent_builds(ran):
    return [
        call for call in ran if call[:3] == ["cargo", "build", "--release"] and "codex-cli" in call
    ]


def test_a_build_started_on_the_page_runs_cargo_and_force_builds_again(node):
    build = {"action": "codex.build", "check": ["noAudit"]}
    forced = {"action": "codex.build", "check": ["force", "noAudit"]}

    (first, again, force), ran = _start(node, build, build, forced)

    assert [first["state"], again["state"], force["state"]] == ["Completed"] * 3, (first, force)
    assert shlex.split(first["command"]) == ["ragon-admin", "codex", "build", "--no-audit"]
    assert "--force" in shlex.split(force["command"])
    # The second start found the build current; only the first and the forced one compiled.
    builds = _agent_builds(ran)
    assert len(builds) == 2, ran
    assert builds[0] == builds[1]
    target = node["home"] / ".cache" / "dreamference" / "ragon-codex" / "target"
    assert builds[0][builds[0].index("--target-dir") + 1] == str(target)
    assert builds[0][builds[0].index("codex-cli") + 1 :][:2] == ["--bin", "codex"]
    assert os.access(node["home"] / ".local/share/dreamference/ragon/bin/ragon", os.X_OK)


def test_a_filtered_test_run_started_on_the_page_gives_nextest_that_filter(node):
    (outcome,), ran = _start(
        node,
        {
            "action": "codex.test",
            "fill": {"filter": FILTER, "testThreads": "3", "memoryMax": "6G"},
        },
    )

    assert outcome["state"] == "Completed", outcome
    assert "stand-in nextest ran" in outcome["log"]
    assert FILTER in outcome["command"]
    runs = [call for call in ran if call[:3] == ["cargo", "nextest", "run"]]
    assert runs, ran
    for run in runs:
        assert f"({FILTER})" in run[run.index("-E") + 1], run
        assert run[run.index("--test-threads") + 1] == "3"
    scopes = [call for call in ran if call[0] == "systemd-run" and "--scope" in call]
    assert len(scopes) == len(runs) + 1  # the build of the test binaries, then each nextest run
    assert all("MemoryMax=6G" in scope for scope in scopes)
