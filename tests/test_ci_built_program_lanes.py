"""The lanes that test the really built program exist, demand it, and cannot be switched off.

Tracker #4968 (#3208, #3233, #3240, #3200, #3880, #3539, #3869, #3071, #3076): each test below
fails when its lane, or the setting that turns a skip into a failure, is taken out of the workflow.
"""

import gzip
import hashlib
import json
import os
import stat
import subprocess
import sys
from pathlib import Path

import pytest
import yaml

ROOT = Path(__file__).resolve().parents[1]
WORKFLOWS = ROOT / ".github" / "workflows"
posix = pytest.mark.skipif(sys.platform == "win32", reason="runs POSIX shell steps")


def job(workflow: str, name: str) -> dict:
    return yaml.safe_load((WORKFLOWS / workflow).read_text(encoding="utf-8"))["jobs"][name]


def step(workflow: str, job_name: str, name: str) -> dict:
    """The one step of that name, which nothing may skip or forgive."""
    (found,) = [s for s in job(workflow, job_name)["steps"] if s.get("name") == name]
    assert "continue-on-error" not in found
    return found


def order(workflow: str, job_name: str) -> list[str]:
    return [s.get("name", "") for s in job(workflow, job_name)["steps"]]


@posix
def test_the_built_ragons_commands_run_in_the_release_build(tmp_path: Path) -> None:
    """Run the step with a stand-in `python` that records what pytest was asked to do."""
    found = step("release-build.yml", "ragon", "Test the built ragon's commands")
    assert "if" not in found
    names = order("release-build.yml", "ragon")
    assert names.index("Build ragon") < names.index(found["name"])
    record = tmp_path / "record"
    fake = tmp_path / "python"
    fake.write_text(
        "#!/bin/sh\n"
        'if [ "$1" = -c ]; then echo /built/bin/codex; exit 0; fi\n'
        f'{{ echo "$*"; env | grep "^RAGON_"; }} > "{record}"\n'
    )
    fake.chmod(fake.stat().st_mode | stat.S_IXUSR)
    env = {"PATH": f"{tmp_path}{os.pathsep}{os.environ['PATH']}"}
    subprocess.run(["bash", "-e", "-o", "pipefail", "-c", found["run"]], env=env, check=True)
    asked, *settings = record.read_text().splitlines()
    assert asked == "-m pytest -q -rs tests/test_ragon_commands_built.py"
    assert {
        "RAGON_BIN=/built/bin/ragon",
        "RAGON_E2E_RAGON=/built/bin/ragon",
        "RAGON_REQUIRE_BUILT=1",
    } <= set(settings)


def test_a_real_firefox_pairs_with_the_built_ragon_in_the_release_build() -> None:
    found = step(
        "release-build.yml", "ragon", "Test that ragon browser pair pairs with a real Firefox"
    )
    assert "if" not in found
    script = found["run"]
    assert "RAGON_REQUIRE_BUILT=1 RAGON_REQUIRE_FIREFOX=1" in script
    assert "test_the_pair_command_pairs_with_a_real_firefox" in script
    assert script.index("sha256sum -c") < script.index("tar -xJf")


def test_the_scanned_page_test_cannot_skip_in_the_release_build() -> None:
    env = step("release-build.yml", "ragon", "Test the local file index")["env"]
    assert env["RAGON_RELEASE_GATE"] == "1"
    assert env["RAGON_DOCS_OCR_DIR"] == "${{ steps.docs-assets.outputs.ocr-dir }}"
    steps = job("release-build.yml", "ragon")["steps"]
    (assets,) = [s for s in steps if s.get("id") == "docs-assets"]
    assert 'print(f"ocr-dir={OCR_DIR}")' in assets["run"]


@posix
@pytest.mark.parametrize(
    ("name", "ran", "skipped"),
    [
        (
            "Direct exec-server of the built ragon",
            "test result: ok. 2 passed; 0 failed; 0 ignored",
            "test result: ok. 0 passed; 0 failed; 2 ignored",
        ),
        (
            "Test /worktree apply of the built ragon",
            "1 passed in 30.00s",
            "1 skipped in 0.01s",
        ),
    ],
)
def test_a_skipped_proof_of_the_built_ragon_fails_the_release_build(
    tmp_path: Path, name: str, ran: str, skipped: str
) -> None:
    """Run the step with a stand-in `python` and `cargo` that print what the tests answered."""
    found = step("release-build.yml", "ragon", name)
    assert "if" not in found
    names = order("release-build.yml", "ragon")
    assert names.index("Build ragon") < names.index(name) < names.index("Package")
    home = tmp_path / "home"
    (home / ".cache/dreamference/ragon-codex/src/codex-rs").mkdir(parents=True)
    cargo = home / ".cargo" / "bin" / "cargo"
    cargo.parent.mkdir(parents=True)
    python = tmp_path / "python"
    python.write_text('#!/bin/sh\n[ "$1" = -c ] && echo /bin/true || echo "$ANSWER"\n')
    cargo.write_text('#!/bin/sh\necho "$ANSWER"\n')
    for program in (python, cargo):
        program.chmod(0o755)
    env = {
        "PATH": f"{tmp_path}{os.pathsep}{os.environ['PATH']}",
        "HOME": str(home),
        "RUNNER_TEMP": str(tmp_path),
    }

    def status(answer: str) -> int:
        command = ["bash", "-e", "-c", found["run"]]
        done = subprocess.run(command, cwd=tmp_path, env={**env, "ANSWER": answer}, check=False)
        return done.returncode

    assert status(ran) == 0
    assert status(skipped) != 0


def test_the_release_build_runs_the_patch_and_worktree_tests() -> None:
    """The named tests are in the files the steps run, and the direct exec-server's are asked for."""
    sandbox = step("release-build.yml", "ragon", "Test the sandbox of the built ragon")
    assert "if" not in sandbox
    assert sandbox["env"]["RAGON_RELEASE_GATE"] == "1"
    assert "pytest tests/test_sandbox_binary.py -q" in sandbox["run"]
    worktree = step("release-build.yml", "ragon", "Test /worktree apply of the built ragon")["run"]
    file, _, test = worktree.split('pytest "')[1].split('"')[0].partition("::")
    assert f"def {test}(" in (ROOT / file).read_text(encoding="utf-8")
    direct = step("release-build.yml", "ragon", "Direct exec-server of the built ragon")["run"]
    assert "-p ragon-launcher --test direct_executor -- --ignored" in direct


@pytest.mark.parametrize(
    ("workflow", "job_name", "name", "channel"),
    [
        (
            "build-clients.yml",
            "homebrew",
            "Install this build with Homebrew from a stand-in release",
            "homebrew",
        ),
        ("windows.yml", "checks", "Install this build with Scoop from a stand-in release", "scoop"),
    ],
)
def test_the_package_channels_install_this_build(
    workflow: str, job_name: str, name: str, channel: str
) -> None:
    found = step(workflow, job_name, name)
    assert f"stand_in_channel.py {channel} dist" in found["run"]
    assert "if" not in found


def test_the_homebrew_check_runs_for_each_mac_build_without_a_secret() -> None:
    """Beside the signing identity Homebrew's own code could use it (tracker #3903)."""
    found = job("build-clients.yml", "homebrew")
    build = job("build-clients.yml", "build")
    assert found["needs"] == ["build"]
    assert found["name"] == "Homebrew install - ${{ matrix.target }}"
    # Not skipped because another leg of `build` is red; skipped when no Mac was asked for.
    asked = "contains(inputs.targets || 'apple-darwin', 'apple-darwin')"
    assert found["if"] == "${{ !cancelled() && " + asked + " }}"
    matrix = dict(found["strategy"]["matrix"])
    assert matrix.pop("exclude") == [{"target": "x86_64-unknown-linux-gnu"}]
    assert matrix == build["strategy"]["matrix"]
    assert "environment" not in found and "secrets." not in yaml.safe_dump(found)
    assert found["permissions"] == {"contents": "read"}
    assert "MACOS_RUNNER" not in found["runs-on"]
    (upload,) = [s for s in build["steps"] if s.get("uses", "").startswith("actions/upload-art")]
    (download,) = [s for s in found["steps"] if s.get("uses", "").startswith("actions/download-")]
    assert download["with"] == {"name": upload["with"]["name"], "path": "dist"}


@posix
def test_the_homebrew_check_preserves_an_existing_tap(tmp_path: Path) -> None:
    found = step(
        "build-clients.yml", "homebrew", "Install this build with Homebrew from a stand-in release"
    )
    tap = tmp_path / "Library" / "Taps" / "dreamference" / "homebrew-release-check"
    tap.mkdir(parents=True)
    sentinel = tap / "local-notes"
    sentinel.write_text("existing tap", encoding="utf-8")
    runner_temp = tmp_path / "runner"
    runner_temp.mkdir()
    brew = tmp_path / "brew"
    brew.write_text(
        '#!/bin/sh\ncase "$1" in --repository) printf "%s\\n" "$BREW_REPOSITORY";; *) exit 1;; esac\n',
        encoding="utf-8",
    )
    python = tmp_path / "python"
    python.write_text("#!/bin/sh\nexit 0\n", encoding="utf-8")
    for executable in (brew, python):
        executable.chmod(0o700)
    done = subprocess.run(
        ["bash", "-e", "-o", "pipefail", "-c", found["run"]],
        env={
            "PATH": f"{tmp_path}{os.pathsep}{os.environ['PATH']}",
            "BREW_REPOSITORY": str(tmp_path),
            "RUNNER_TEMP": str(runner_temp),
        },
        capture_output=True,
        text=True,
    )
    assert sentinel.read_text(encoding="utf-8") == "existing tap"
    assert done.returncode == 1
    assert "cannot reserve the Homebrew test tap" in done.stdout


def packaged(folder: Path, target: str, names: tuple[str, ...]) -> Path:
    folder.mkdir()
    lines = []
    for name in names:
        asset = folder / f"{name}-{target}.gz"
        asset.write_bytes(gzip.compress(name.encode()))
        lines.append(f"{hashlib.sha256(asset.read_bytes()).hexdigest()}  {asset.name}")
    (folder / f"ragon-{target}.sha256sums").write_text("\n".join(lines) + "\n")
    return folder


def stand_in(channel: str, dist: Path, out: Path) -> subprocess.CompletedProcess[str]:
    script = ROOT / ".github" / "scripts" / "stand_in_channel.py"
    return subprocess.run(
        [sys.executable, str(script), channel, str(dist), "http://127.0.0.1:9", str(out)],
        capture_output=True,
        text=True,
    )


PROGRAMS = ("ragon", "codex-code-mode-host", "ragon-search", "ragon-fetch", "ragon-code")


@posix
@pytest.mark.parametrize(
    ("channel", "target"),
    [("homebrew", "aarch64-apple-darwin"), ("scoop", "x86_64-pc-windows-msvc")],
)
def test_the_stand_in_release_is_what_the_generator_writes(
    tmp_path: Path, channel: str, target: str
) -> None:
    dist = packaged(tmp_path / "dist", target, PROGRAMS)
    out = tmp_path / "out"
    done = stand_in(channel, dist, out)
    assert done.returncode == 0, done.stderr
    text = Path(done.stdout.strip()).read_text()
    assert "/releases/download" not in text
    for name in PROGRAMS:
        asset = f"{name}-{target}.gz"
        assert f"http://127.0.0.1:9/v0.0.1/{asset}" in text
        served = (out / "v0.0.1" / asset).read_bytes()
        assert hashlib.sha256(served).hexdigest() in text
    if channel == "scoop":
        assert json.loads(text)["version"] == "0.0.1"


@posix
def test_a_missing_program_stops_the_stand_in_release(tmp_path: Path) -> None:
    dist = packaged(tmp_path / "dist", "x86_64-pc-windows-msvc", PROGRAMS[2:])
    done = stand_in("scoop", dist, tmp_path / "out")
    assert done.returncode != 0
    assert "SHA-256 entry for ragon-x86_64-pc-windows-msvc.gz" in done.stderr
    assert not (tmp_path / "out" / "ragon.json").exists()
