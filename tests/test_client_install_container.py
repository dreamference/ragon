"""Release step installing the Linux arm64 client with install.sh in a clean container (#1998)."""

from __future__ import annotations

import importlib.util
import os
import shlex
import shutil
import subprocess
import sys
from pathlib import Path
from typing import Any, Final

import pytest
import yaml

ROOT: Final[Path] = Path(__file__).resolve().parent.parent
WORKFLOWS: Final[Path] = ROOT / ".github" / "workflows"
SCRIPT: Final[Path] = ROOT / "scripts" / "ci" / "client_install_container.py"
PACKAGE_SCRIPT: Final[Path] = ROOT / "scripts" / "package_ragon.sh"
TARGET: Final[str] = "aarch64-unknown-linux-gnu"
STEP_NAME: Final[str] = "Install the client with install.sh in a clean container"
STEP_COMMAND: Final[str] = (
    'python scripts/ci/client_install_container.py --installer install.sh --dist dist --version "$VERSION"'
    ' --target "$(uname -m)-unknown-linux-gnu"'
)


def _workflow(name: str) -> dict[str, Any]:
    data = yaml.safe_load((WORKFLOWS / name).read_text(encoding="utf-8"))
    assert isinstance(data, dict)
    return data


def test_release_build_installs_the_linux_arm64_client_with_install_sh_in_a_clean_container() -> (
    None
):
    """Both release workflows call release-build.yml, whose arm64 ragon job runs the container check."""
    for caller in ("release.yml", "release-dry-run.yml"):
        assert _workflow(caller)["jobs"]["build"]["uses"] == "./.github/workflows/release-build.yml"

    build = _workflow("release-build.yml")
    trigger = build.get("on", build.get(True))
    assert trigger["workflow_call"]["inputs"]["ragon_runner"]["default"] == "ubuntu-24.04-arm"

    steps = build["jobs"]["ragon"]["steps"]
    step = next((s for s in steps if s.get("name") == STEP_NAME), None)
    assert step is not None, f"missing step {STEP_NAME!r} in release-build.yml ragon job"
    assert "if" not in step
    assert step.get("continue-on-error") in (None, False)
    assert STEP_COMMAND in step["run"].splitlines()

    package_idx = next(i for i, s in enumerate(steps) if s.get("name") == "Package")
    mirror_idx = next(i for i, s in enumerate(steps) if s.get("name") == "Build plugin mirror")
    step_idx = steps.index(step)
    upload_idx = next(i for i, s in enumerate(steps) if s.get("id") == "binaries")
    assert package_idx < mirror_idx < step_idx < upload_idx


@pytest.mark.skipif(sys.platform == "win32", reason="the workflow step is a bash script")
@pytest.mark.parametrize("arch", ["x86_64", "aarch64"])
def test_the_workflow_step_checks_the_target_of_its_runner(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch, arch: str
) -> None:
    """Run the step's own text on a stand-in runner and check which manifest it asks for (#2399)."""
    steps = _workflow("release-build.yml")["jobs"]["ragon"]["steps"]
    script = next(s["run"] for s in steps if s.get("name") == STEP_NAME)
    log = tmp_path / "argv"
    stubs = tmp_path / "stubs"
    stubs.mkdir()
    for name, body in (
        ("uname", f"echo {arch}"),
        ("python", f'printf "%s\\n" "$@" > {shlex.quote(str(log))}'),
    ):
        stub = stubs / name
        stub.write_text(f"#!/bin/sh\n{body}\n", encoding="utf-8")
        stub.chmod(0o755)
    env = {**os.environ, "PATH": f"{stubs}{os.pathsep}{os.environ['PATH']}", "VERSION": "0.9.12"}
    subprocess.run(["bash", "-euo", "pipefail", "-c", script], cwd=ROOT, env=env, check=True)

    spec = importlib.util.spec_from_file_location("client_install_container_2399", SCRIPT)
    assert spec and spec.loader
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    asked: list[str] = []
    monkeypatch.setattr(module, "run_check", lambda **kwargs: asked.append(kwargs["target"]))
    argv = log.read_text(encoding="utf-8").splitlines()
    assert argv[0] == "scripts/ci/client_install_container.py"
    assert module.main(argv[1:]) == 0
    assert asked == [f"{arch}-unknown-linux-gnu"]


def _build_dist(
    tmp_path: Path,
    *,
    reported_version: str = "0.9.12-test.1",
    exit_code: int = 0,
) -> Path:
    bin_dir = tmp_path / "built-bin"
    bin_dir.mkdir()
    names = (
        "ragon",
        "codex-code-mode-host",
        "ragon-search",
        "ragon-fetch",
        "ragon-code",
        "ragon-rescue",
        "ragon-docs",
        "ragon-signal",
        "ragon-delegate",
        "ragon-node-monitor",
        "ragon-automation-run-one",
        "ragon-automations",
        "ragon-primary-watchdog",
    )
    for name in names:
        program = bin_dir / name
        if name == "ragon":
            body = (
                "#!/bin/sh\n"
                'if [ "$1" = "--version" ]; then\n'
                f'  echo "ragon {reported_version}"\n'
                f"  exit {exit_code}\n"
                "fi\n"
                "exit 0\n"
            )
        else:
            body = "#!/bin/sh\nexit 0\n"
        program.write_text(body, encoding="utf-8")
        program.chmod(0o755)

    dist = tmp_path / "dist"
    subprocess.run(
        ["bash", str(PACKAGE_SCRIPT), TARGET, str(bin_dir), str(dist)],
        check=True,
        capture_output=True,
        text=True,
    )
    (dist / "THIRD-PARTY-LICENSE-codex-cli.txt").write_text("Apache-2.0\n", encoding="utf-8")
    (dist / "THIRD-PARTY-NOTICE-codex-cli.txt").write_text("Notice\n", encoding="utf-8")
    (dist / "plugins-mirror.tar.zst").write_bytes(b"pinned-plugins-mirror")
    return dist


def _install_fake_docker(tmp_path: Path) -> tuple[Path, Path, Path]:
    """Provide a stand-in `docker` CLI executing the container's shell inside an isolated home."""
    tools = tmp_path / "tools"
    tools.mkdir()
    container_tools = tmp_path / "container-tools"
    container_tools.mkdir()
    container_home = tmp_path / "container-home"
    container_home.mkdir()
    pci = tmp_path / "gb10-pci" / "0000:01:00.0"
    pci.mkdir(parents=True)
    (pci / "vendor").write_text("0x10de\n", encoding="utf-8")
    (pci / "device").write_text("0x2e12\n", encoding="utf-8")
    log_path = tmp_path / "docker-calls.log"

    uname = container_tools / "uname"
    uname.write_text(
        "#!/bin/sh\n"
        'case "$1" in\n'
        "  -s) echo Linux ;;\n"
        "  -m) echo aarch64 ;;\n"
        "  -r) echo 6.8.0-generic ;;\n"
        "  *) echo Linux ;;\n"
        "esac\n",
        encoding="utf-8",
    )
    uname.chmod(0o755)

    runner = tmp_path / "fake_docker.py"
    runner.write_text(
        "import os, subprocess, sys\n"
        "from pathlib import Path\n"
        f"log = Path({str(log_path)!r})\n"
        f"home = Path({str(container_home)!r})\n"
        f"ctools = Path({str(container_tools)!r})\n"
        f"pci = Path({str(pci.parent)!r})\n"
        "args = sys.argv[1:]\n"
        'with log.open("a", encoding="utf-8") as fh:\n'
        '    fh.write(" ".join(args) + "\\n")\n'
        'if args[:1] == ["build"]:\n'
        "    ctx = Path(args[-1])\n"
        '    dockerfile = (ctx / "Dockerfile").read_text(encoding="utf-8")\n'
        '    assert "FROM ubuntu:24.04" in dockerfile, dockerfile\n'
        '    assert "openssh-client" in dockerfile, dockerfile\n'
        '    assert "useradd" in dockerfile, dockerfile\n'
        "    sys.exit(0)\n"
        'if args[:2] == ["image", "rm"]:\n'
        "    sys.exit(0)\n"
        'assert args[:1] == ["run"], args\n'
        'for expected in ("--rm", "--pull=never"):\n'
        "    assert expected in args, args\n"
        'net_idx = args.index("--network")\n'
        'assert args[net_idx + 1] == "none", args\n'
        'plat_idx = args.index("--platform")\n'
        'assert args[plat_idx + 1] == "linux/arm64", args\n'
        'user_idx = args.index("--user")\n'
        'assert args[user_idx + 1] == "user", args\n'
        "mounts = {}\n"
        "i = 1\n"
        "while i < len(args):\n"
        "    arg = args[i]\n"
        '    if arg == "-v":\n'
        '        host, dest, mode = args[i + 1].split(":")\n'
        '        assert mode == "ro", args[i + 1]\n'
        "        mounts[dest] = host\n"
        "        i += 2\n"
        '    elif arg in ("--network", "--platform", "--user", "-w"):\n'
        "        i += 2\n"
        '    elif arg.startswith("-"):\n'
        "        i += 1\n"
        "    else:\n"
        "        break\n"
        "cmd = args[i + 1 :]\n"
        'assert cmd[:2] == ["bash", "-euc"] or cmd[:2] == ["bash", "-euo"], cmd\n'
        "script = cmd[-1]\n"
        "for dest, host in sorted(mounts.items(), key=lambda kv: -len(kv[0])):\n"
        "    script = script.replace(dest, host)\n"
        'script = script.replace("/home/user", str(home))\n'
        "env = {\n"
        '    "HOME": str(home),\n'
        '    "TMPDIR": str(home.parent),\n'
        '    "USER": "user",\n'
        '    "PATH": f"{ctools}:{os.environ[\'PATH\']}",\n'
        '    "RAGON_PCI_DEVICES": str(pci),\n'
        "}\n"
        "done = subprocess.run(cmd[:-1] + [script], cwd=home, env=env, text=True)\n"
        "sys.exit(done.returncode)\n",
        encoding="utf-8",
    )

    docker = tools / "docker"
    docker.write_text(
        f'#!/bin/sh\nexec "{sys.executable}" "{runner}" "$@"\n',
        encoding="utf-8",
    )
    docker.chmod(0o755)
    return tools, container_home, log_path


def _check_env(tools: Path, display: str | None = None) -> dict[str, str]:
    """The check's environment: a release run sets its own RAGON_DISPLAY_VERSION for every step."""
    env = {**os.environ, "PATH": f"{tools}{os.pathsep}{os.environ['PATH']}"}
    env.pop("RAGON_DISPLAY_VERSION", None)
    if display is not None:
        env["RAGON_DISPLAY_VERSION"] = display
    return env


@pytest.mark.skipif(
    sys.platform == "win32" or shutil.which("ssh-keygen") is None,
    reason="POSIX shell installer test needs bash and ssh-keygen",
)
@pytest.mark.parametrize("display", [None, "0.9.12-test.1+g0123456789ab"])
def test_client_install_container_installs_signed_release_folder_and_runs_ragon_version(
    tmp_path: Path,
    display: str | None,
) -> None:
    """Stage dist/, verify tampered signature is rejected, install the client, and run ragon --version."""
    assert SCRIPT.is_file(), f"missing {SCRIPT}"
    reported = display or "0.9.12-test.1"
    dist = _build_dist(tmp_path, reported_version=reported)
    before_files = sorted(p.name for p in dist.iterdir())
    tools, container_home, log_path = _install_fake_docker(tmp_path)

    env = _check_env(tools, display)
    done = subprocess.run(
        [
            sys.executable,
            str(SCRIPT),
            "--installer",
            str(ROOT / "install.sh"),
            "--dist",
            str(dist),
            "--version",
            "0.9.12-test.1",
        ],
        cwd=ROOT,
        env=env,
        capture_output=True,
        text=True,
        check=False,
    )
    assert done.returncode == 0, done.stdout + done.stderr
    assert sorted(p.name for p in dist.iterdir()) == before_files
    assert f"ragon {reported}\n" in done.stdout

    calls = log_path.read_text(encoding="utf-8").splitlines()
    assert any(line.startswith("build ") for line in calls)
    assert any(line.startswith("run ") for line in calls)
    assert any(line.startswith("image rm ") for line in calls)

    installed_bin = container_home / ".local/share/dreamference/ragon/bin/ragon"
    linked_bin = container_home / ".local/bin/ragon"
    assert installed_bin.is_file()
    assert linked_bin.is_symlink() and linked_bin.resolve() == installed_bin.resolve()
    assert (container_home / ".local/share/dreamference/ragon/plugins-mirror.tar.zst").is_file()
    assert (container_home / ".local/share/dreamference/ragon/VERSION").read_text(
        encoding="utf-8"
    ).strip() == "v0.9.12-test.1"


@pytest.mark.skipif(
    sys.platform == "win32" or shutil.which("ssh-keygen") is None,
    reason="POSIX shell installer test needs bash and ssh-keygen",
)
@pytest.mark.parametrize("case", ["wrong-version", "broken-binary", "corrupt-archive"])
def test_client_install_container_rejects_broken_binary_or_corrupt_archive(
    tmp_path: Path,
    case: str,
) -> None:
    """A wrong ragon --version, failing binary, or corrupt archive fails the check."""
    assert SCRIPT.is_file(), f"missing {SCRIPT}"
    dist = _build_dist(
        tmp_path,
        reported_version="0.9.11" if case == "wrong-version" else "0.9.12",
        exit_code=2 if case == "broken-binary" else 0,
    )
    if case == "corrupt-archive":
        archive = dist / f"ragon-{TARGET}.gz"
        archive.write_bytes(archive.read_bytes() + b"corrupt")
    tools, _, _ = _install_fake_docker(tmp_path)
    env = _check_env(tools)

    done = subprocess.run(
        [
            sys.executable,
            str(SCRIPT),
            "--installer",
            str(ROOT / "install.sh"),
            "--dist",
            str(dist),
            "--version",
            "0.9.12",
        ],
        cwd=ROOT,
        env=env,
        capture_output=True,
        text=True,
        check=False,
    )
    assert done.returncode != 0, done.stdout + done.stderr
