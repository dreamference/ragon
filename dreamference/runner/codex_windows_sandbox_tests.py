"""Codex's Windows sandbox crate, tested on Windows.

`codex-windows-sandbox` compiles to almost nothing off Windows, and its tests want two helper
programs beside them, so `ragon-admin codex test` on Windows runs this instead of the Linux run.
What a machine cannot do is left out by name, from `codex-tests/windows-sandbox.toml`.
"""

import ctypes
import os
import pathlib
import shutil
import subprocess
import sys
import tomllib
from typing import Final

from dreamference.runner.codex_branded_builder import REPO_ROOT

FILTER_FILE: Final[str] = str(pathlib.Path(REPO_ROOT, "codex-tests", "windows-sandbox.toml"))
PACKAGE: Final[str] = "codex-windows-sandbox"
HELPERS: Final[tuple] = ("codex-windows-sandbox-setup.exe", "codex-command-runner.exe")
DISPOSABLE_ENV: Final[str] = "RAGON_DISPOSABLE_WINDOWS"
ABILITIES: Final[tuple] = ("administrator", "desktop", "disposable")
CARGO: Final[str] = "cargo"
BUILD: Final[str] = "build"
WINDOWS: Final[str] = "win32"
YES: Final[str] = "1"
TEST_KIND: Final[str] = "test"
THREADS: Final[str] = "test_threads"


class CodexWindowsSandboxTests:
    """Builds the sandbox crate's helpers and runs its tests in an exported Codex tree."""

    @classmethod
    def abilities(cls, environment: dict) -> set[str]:
        """What this session can do, of `ABILITIES`.

        Args:
            environment (dict): The environment the run was started in.

        Returns:
            set[str]: `administrator` for an administrator's token, `desktop` outside an SSH
                login, `disposable` when the caller says the machine is thrown away.
        """
        have = set()
        if sys.platform == WINDOWS and ctypes.windll.shell32.IsUserAnAdmin():  # type: ignore[attr-defined]
            have.add("administrator")
        if not (environment.get("SSH_CONNECTION") or environment.get("SSH_CLIENT")):
            have.add("desktop")
        if environment.get(DISPOSABLE_ENV) == YES:
            have.add("disposable")
        return have

    @classmethod
    def load_filters(cls, path: str = FILTER_FILE) -> dict:
        """Reads the filter file.

        Args:
            path (str): The TOML file to read.

        Returns:
            dict: `test`, `unsorted` and `ignored` entries, each with its filter and reason.

        Raises:
            ValueError: If an entry lacks its filter or reason, or a test names no ability.
        """
        with pathlib.Path(path).open("rb") as handle:
            data = tomllib.load(handle)
        kinds: dict[str, tuple[str, ...]] = {TEST_KIND: ("needs", "filter", "reason")}
        kinds |= dict.fromkeys(("unsorted", "ignored"), ("filter", "reason"))
        for kind, keys in kinds.items():
            for entry in data.get(kind, []):
                if not all(str(entry.get(key, "")).strip() for key in keys):
                    raise ValueError(f"{path}: a [[{kind}]] entry lacks one of {keys}: {entry}")
                if kind == TEST_KIND and entry["needs"] not in ABILITIES:
                    raise ValueError(f"{path}: unknown needs {entry['needs']!r}")
        return {kind: data.get(kind, []) for kind in kinds}

    @classmethod
    def commands(
        cls,
        filters: dict,
        have: set[str],
        profile: str,
        narrowing: dict[str, str] | None = None,
    ) -> list[list[str]]:
        """The Cargo commands of one run: the helpers, the tests, then the ignored ones.

        Args:
            filters (dict): What `load_filters` returned.
            have (set[str]): What `abilities` returned.
            profile (str): The Cargo profile.
            narrowing (dict[str, str] | None): `jobs` to compile at once, `test_threads` to run at
                once, `filter`, a filterset to narrow the run to.

        Returns:
            list[list[str]]: The commands, in order.
        """
        narrowing = narrowing or {}
        jobs, user_filter = narrowing.get("jobs"), narrowing.get("filter")
        jobs_args = ["--jobs", jobs] if jobs else []
        build = [CARGO, "build", "--profile", profile, *jobs_args, "-p", PACKAGE, "--bins"]
        nextest = [CARGO, "nextest", "run", "--cargo-profile", profile, "-p", PACKAGE]
        nextest += ["--no-fail-fast", "--no-tests", "pass"]
        if THREADS in narrowing:
            nextest += ["--test-threads", narrowing[THREADS]]
        left_out = [
            f"({' '.join(entry['filter'].split())})"
            for entry in [*filters["unsorted"], *filters["test"]]
            if entry.get("needs") not in have
        ]
        parts = [f"({user_filter})"] if user_filter else []
        if left_out:
            parts.append(f"not ({' | '.join(left_out)})")
        commands = [build, nextest + (["-E", " & ".join(parts)] if parts else [])]
        if have.issuperset(ABILITIES) and filters["ignored"]:
            wanted = " | ".join(f"({' '.join(e['filter'].split())})" for e in filters["ignored"])
            if user_filter:
                wanted = f"({user_filter}) & ({wanted})"
            commands.append([*nextest, "--run-ignored", "only", "-E", wanted])
        return commands

    @classmethod
    def run(
        cls,
        workspace_dir: str,
        target_dir: str,
        tools_dir: str,
        profile: str,
        narrowing: dict[str, str] | None = None,
    ) -> int:
        """Builds and runs the crate's tests in an exported `codex-rs` with its patches applied.

        Args:
            workspace_dir (str): The exported `codex-rs` directory.
            target_dir (str): Cargo's target directory.
            tools_dir (str): The directory holding `cargo-nextest`.
            profile (str): The Cargo profile.
            narrowing (dict[str, str] | None): As `commands` takes it.

        Returns:
            int: 0 if every test that ran passed, the first failing command's code otherwise.
        """
        filters = cls.load_filters()
        have = cls.abilities(dict(os.environ))
        for entry in filters["unsorted"]:
            sys.stdout.write(f"⚠️ Not run: {entry['reason']}\n")
        for entry in filters["test"]:
            if entry["needs"] not in have:
                sys.stdout.write(f"⚠️ Not run (needs {entry['needs']}): {entry['reason']}\n")
        environment = dict(
            os.environ,
            CARGO_TARGET_DIR=target_dir,
            PATH=os.pathsep.join([tools_dir, os.environ.get("PATH", "")]),
            INSTA_UPDATE="no",
            RAGON_UPSTREAM_TESTS="1",
            RUST_MIN_STACK="8388608",
        )
        status = 0
        for command in cls.commands(filters, have, profile, narrowing):
            code = subprocess.call(command, cwd=workspace_dir, env=environment)
            if command[1] == BUILD:
                if code != 0:
                    return code
                output = pathlib.Path(target_dir, profile)
                (output / "deps").mkdir(exist_ok=True, parents=True)
                for helper in HELPERS:
                    shutil.copy2(output / helper, output / "deps" / helper)
            status = status or code
        return status
