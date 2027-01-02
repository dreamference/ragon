"""Run the copy job's real shell steps against a file-backed GitHub host."""

import ctypes
import errno
import re
import shutil
import subprocess
import sys
from pathlib import Path

import pytest

FIXTURES = Path(__file__).resolve().parent
ROOT = FIXTURES.parents[2]


def isolated():
    """Disable sockets in the shell and all its descendants, including real tools."""
    lib = ctypes.CDLL("libseccomp.so.2")
    lib.seccomp_init.restype = ctypes.c_void_p
    lib.seccomp_rule_add.argtypes = [ctypes.c_void_p, ctypes.c_uint, ctypes.c_int, ctypes.c_uint]
    lib.seccomp_load.argtypes = [ctypes.c_void_p]
    ctx = lib.seccomp_init(0x7FFF0000)
    for syscall in (b"socket", b"socketcall", b"io_uring_setup"):
        number = lib.seccomp_syscall_resolve_name(syscall)
        if number >= 0 and lib.seccomp_rule_add(ctx, 0x50000 | errno.EPERM, number, 0):
            raise RuntimeError("could not disable sockets")
    if lib.seccomp_load(ctx):
        raise RuntimeError("could not load test seccomp filter")


def execute(args, cwd, env=None):
    return subprocess.run(
        args,
        cwd=cwd,
        env=env,
        preexec_fn=isolated,
        capture_output=True,
        text=True,
        timeout=15,
        check=False,
    )


class Runner:
    """Execute Bash steps with a file-backed host and GitHub's step-file protocol."""

    def __init__(self, path):
        self.path = path
        self.repo = path / "repo"
        (self.repo / ".github").mkdir(parents=True)
        (self.repo / "scripts").mkdir()
        shutil.copy(ROOT / "scripts/outside_copies.py", self.repo / "scripts")
        self.host = path / "host"
        self.host.mkdir()
        self.target = path / "installed"
        self.env = {
            "PATH": f"{path / 'bin'}:{Path(sys.executable).parent}:/usr/bin:/bin",
            "HOME": str(path),
            "PYTHONPATH": str(FIXTURES),
            "FAKE_HOST": str(self.host),
            "GITHUB_WORKSPACE": str(self.repo),
            "GITHUB_REPOSITORY": "example/product",
            "GITHUB_REF": "refs/heads/main",
            "GITHUB_EVENT_NAME": "workflow_dispatch",
            "GITHUB_RUN_ID": "102",
            "GITHUB_SHA": "a" * 40,
            "RUNNER_TEMP": str(path),
            "GITHUB_ENV": str(path / "env"),
            "GITHUB_OUTPUT": str(path / "output"),
        }
        (path / "bin").mkdir()
        (path / "bin/gh").symlink_to(FIXTURES / "gh")
        self.inputs = {"names": "alpha", "destination": str(self.target)}
        self.outputs = {}
        self.log = ""

    def evaluate(self, value):
        facts = {
            "github.ref": self.env["GITHUB_REF"],
            "github.repository": "example/product",
            "github.sha": self.env["GITHUB_SHA"],
            "github.run_id": self.env["GITHUB_RUN_ID"],
            "runner.temp": str(self.path),
            "github.workspace": str(self.repo),
            "github.token": "fixture-read-token",
            "secrets.GITHUB_TOKEN": "fixture-read-token",
            "secrets.OUTSIDE_COPIES_PRIVATE_TOKEN": "fixture-private-token",
            "vars.OUTSIDE_COPIES_PRIVATE_REPOSITORY": "example/vault",
        }

        def value_of(match):
            key = match[1].strip()
            if key.startswith("inputs."):
                return self.inputs.get(key[7:], "")
            if key.startswith("env."):
                return self.env[key[4:]]
            if key.startswith("steps."):
                _, step, _, name = key.split(".")
                return self.outputs[step][name]
            return facts[key]

        return re.sub(r"\$\{\{\s*(.*?)\s*\}\}", value_of, value)

    def steps(self, steps):
        for step in steps:
            if "if" in step:
                guard = step["if"].removeprefix("${{").removesuffix("}}").strip()
                assert guard in {"success()", "github.ref == 'refs/heads/main'"}, guard
                if guard.startswith("github.ref") and self.env["GITHUB_REF"] != "refs/heads/main":
                    continue
            env = self.env | {key: self.evaluate(val) for key, val in step.get("env", {}).items()}
            if "run" in step:
                assert step.get("shell", "bash").startswith("bash")
                for name in ("GITHUB_ENV", "GITHUB_OUTPUT"):
                    Path(env[name]).write_text("")
                result = execute(
                    ["bash", "-eo", "pipefail", "-c", self.evaluate(step["run"])], self.repo, env
                )
                self.log += result.stdout + result.stderr
                if result.returncode:
                    return result.returncode
                self.outputs[step.get("id", "")] = self.records(env["GITHUB_OUTPUT"])
                self.env.update(self.records(env["GITHUB_ENV"]))
            elif step["uses"].startswith("actions/checkout@"):
                continue
            elif step["uses"].startswith("actions/upload-artifact@"):
                settings = step["with"]
                assert settings["name"] == "outside-copies"
                source = self.repo / self.evaluate(settings["path"])
                shutil.copytree(source, self.host / "uploaded")
            else:
                pytest.fail(f"unsupported test-runner step: {step['uses']}")
        return 0

    @staticmethod
    def records(path):
        return dict(line.split("=", 1) for line in Path(path).read_text().splitlines() if line)
