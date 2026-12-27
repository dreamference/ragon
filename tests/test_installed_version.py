"""`ragon-admin` typed on a machine that keeps two versions starts the installed one (tracker #216)."""

import json
import os
import stat
import subprocess
import sys
from pathlib import Path

import pytest

from dreamference.cli.installed_version import InstalledVersion

STARTER = """import sys
from pathlib import Path
from dreamference.cli.installed_version import InstalledVersion
InstalledVersion(state=Path({state!r}), rescue=Path({rescue!r})).hand_over()
print("old version", sys.argv[1:])
"""


class Machine:
    """A stand-in for the folders of the set-up, with a `ragon-rescue` that gives one answer."""

    def __init__(self, root: Path) -> None:
        self.state = root / "state"
        self.rescue = root / "generations" / "ragon-rescue"
        self.asked = root / "asked"
        self.admin = root / "old" / "bin" / "ragon-admin"
        self.new = root / "generations" / "0.9.13" / "venv" / "bin" / "ragon-admin"
        for folder in (self.state, self.new.parent, self.admin.parent):
            folder.mkdir(parents=True)
        self.admin.write_text(
            STARTER.format(state=str(self.state), rescue=str(self.rescue)), encoding="utf-8"
        )
        self.new.write_text("import sys\nprint('new version', sys.argv[1:])\n", encoding="utf-8")

    def set_up(self, answer: str, code: int = 0) -> None:
        """Writes a record, and what `ragon-rescue --which` answers from now on."""
        (self.state / "record.json").write_text("{}", encoding="utf-8")
        script = f"#!/bin/sh\nprintf '%s\\n' \"$@\" >> '{self.asked}'\ncat <<'END'\n{answer}\nEND\nexit {code}\n"
        self.rescue.write_text(script, encoding="utf-8")
        self.rescue.chmod(self.rescue.stat().st_mode | stat.S_IXUSR)

    def type(self, program: Path | None = None) -> subprocess.CompletedProcess[str]:
        """Runs `ragon-admin server status` as a person does."""
        repo = Path(__file__).resolve().parents[1]
        return subprocess.run(
            [sys.executable, str(program or self.admin), "server", "status"],
            capture_output=True,
            text=True,
            check=False,
            timeout=60,
            env={**os.environ, "PYTHONPATH": str(repo)},
        )


pytestmark = pytest.mark.skipif(
    sys.platform != "linux", reason="ragon-admin is a program of the Linux node"
)


@pytest.fixture
def machine(tmp_path: Path) -> Machine:
    """A machine that was never set up for update rollback."""
    return Machine(tmp_path)


def test_without_a_record_nothing_is_asked(machine: Machine) -> None:
    """No record: the program goes on, also where a `ragon-rescue` lies."""
    machine.set_up(json.dumps([sys.executable, str(machine.new)]))
    (machine.state / "record.json").unlink()
    done = machine.type()
    assert (done.returncode, done.stdout) == (0, "old version ['server', 'status']\n")
    assert not machine.asked.exists()


def test_the_installed_version_runs_in_its_place(machine: Machine) -> None:
    """The arguments go along, and the question names the program that was typed."""
    machine.set_up(json.dumps([sys.executable, str(machine.new)]))
    done = machine.type()
    assert (done.returncode, done.stdout) == (0, "new version ['server', 'status']\n"), done.stderr
    assert machine.asked.read_text(encoding="utf-8").split() == [
        "--which",
        "--",
        str(machine.admin),
    ]


def test_a_link_on_path_is_followed_by_the_answer(machine: Machine, tmp_path: Path) -> None:
    """`~/.local/bin/ragon-admin` is a link; the question may name it, as `ragon-rescue` reads links."""
    machine.set_up(json.dumps([sys.executable, str(machine.new)]))
    link = tmp_path / "bin" / "ragon-admin"
    link.parent.mkdir()
    link.symlink_to(machine.admin)
    assert machine.type(link).stdout == "new version ['server', 'status']\n"


def test_it_goes_on_itself_when_it_is_the_answer(machine: Machine) -> None:
    """While rollback is being set up the old paths count."""
    machine.set_up(json.dumps([str(machine.admin)]))
    assert machine.type().stdout == "old version ['server', 'status']\n"


UNFINISHED = "an update or rollback is unfinished; run ragon-rescue --resume"


@pytest.mark.parametrize("answer", [UNFINISHED, "[]", '"ragon-admin"', "[1]"])
def test_it_stops_when_nothing_may_start(machine: Machine, answer: str) -> None:
    """A refusal, and an answer that is no command line."""
    machine.set_up(answer, code=1 if " " in answer else 0)
    done = machine.type()
    assert (done.returncode, done.stdout) == (1, "")
    assert (
        done.stderr.startswith("❌ ragon-admin was not started: ")
        and "ragon-rescue --status" in done.stderr
    )
    assert answer in done.stderr


def test_it_stops_when_the_rescue_program_is_gone(machine: Machine) -> None:
    """The record is there, so the old version is perhaps not the installed one."""
    machine.set_up("[]")
    machine.rescue.unlink()
    done = machine.type()
    assert (
        done.returncode == 1
        and "ragon-admin was not started" in done.stderr
        and "Traceback" not in done.stderr
    )


def test_a_program_of_a_version_asks_nobody(machine: Machine) -> None:
    """The services and the update itself start it by that path."""
    machine.set_up(json.dumps([sys.executable, str(machine.new)]))
    own = machine.rescue.parent / "0.9.12" / "venv" / "bin" / "ragon-admin"
    own.parent.mkdir(parents=True)
    own.write_text(machine.admin.read_text(encoding="utf-8"), encoding="utf-8")
    assert machine.type(own).stdout == "old version ['server', 'status']\n"
    assert not machine.asked.exists()


def test_the_paths_are_those_of_the_set_up() -> None:
    """`ragon-rs/update-rollback/src/platform.rs` names them."""
    source = Path(__file__).resolve().parents[1] / "ragon-rs/update-rollback/src/platform.rs"
    text = source.read_text(encoding="utf-8")
    linux = text[text.index("pub fn linux()") : text.index("pub fn mac()")]
    version = InstalledVersion()
    assert f'"{version.state.as_posix()}"' in linux
    assert (
        f'"{version.rescue.parent.as_posix()}"' in linux and version.rescue.name == "ragon-rescue"
    )


@pytest.mark.parametrize(
    ("source", "name"),
    [
        ("ragon-web-rs/src/bin/ragon-search.rs", "ragon-search"),
        ("ragon-web-rs/src/bin/ragon-fetch.rs", "ragon-fetch"),
        ("ragon-code-rs/src/main.rs", "ragon-code"),
    ],
)
def test_a_command_beside_ragon_asks_before_it_reads_its_arguments(source: str, name: str) -> None:
    """`tests/typed.rs` of `ragon-rs/update-rollback` tests what the call does."""
    text = (Path(__file__).resolve().parents[1] / source).read_text(encoding="utf-8")
    main = text[text.index("\nfn main() -> ExitCode {\n") :].splitlines()[2:]
    first = next(line.strip() for line in main if not line.strip().startswith("//"))
    assert first == f'ragon_update_rollback::hand_over_at_start("{name}");'


def test_the_command_line_asks_first(monkeypatch: pytest.MonkeyPatch) -> None:
    """`main` asks before it reads its arguments, and only for a typed command."""
    from dreamference.cli import dreamference_cli_controller as cli

    steps: list[str] = []
    monkeypatch.setattr(cli.InstalledVersion, "hand_over", lambda self: steps.append("asked"))
    monkeypatch.setattr(
        cli.DreamferenceCLIController, "run_cli", lambda *args, **kwargs: steps.append("ran")
    )
    cli.main()
    assert steps == ["asked", "ran"]
    cli.main(["server", "status"])
    assert steps == ["asked", "ran", "ran"]


REMOVED = "❌ The current folder was removed: change to another folder and run this again.\n"
MAIN = "from dreamference.cli import main\nmain()\n"


def from_a_removed_folder(
    tmp_path: Path, program: Path, *arguments: str
) -> subprocess.CompletedProcess[str]:
    """Runs a typed program from a folder that was deleted meanwhile."""
    folder = tmp_path / "removed"
    folder.mkdir()
    env = {**os.environ, "PYTHONPATH": str(Path(__file__).resolve().parents[1])}
    env["HOME"] = str(tmp_path)
    env.pop("DREAMFERENCE_CONFIG_PATH", None)
    shell = 'cd "$1" && rmdir "$1" && shift && exec "$@"'
    return subprocess.run(
        ["sh", "-c", shell, "sh", str(folder), sys.executable, str(program), *arguments],
        capture_output=True,
        text=True,
        check=False,
        timeout=60,
        env=env,
    )


@pytest.fixture
def typed_admin(tmp_path: Path) -> Path:
    """A `ragon-admin` that runs the whole command line, as the installed script does."""
    program = tmp_path / "ragon-admin"
    program.write_text(MAIN, encoding="utf-8")
    return program


def test_help_works_from_a_removed_folder(tmp_path: Path, typed_admin: Path) -> None:
    """`--help` needs no current folder (tracker #1650)."""
    done = from_a_removed_folder(tmp_path, typed_admin, "--help")
    assert done.returncode == 0, done.stderr
    assert "usage:" in done.stdout
    assert "Traceback" not in done.stderr


@pytest.mark.parametrize("command", [("remote", "status"), ("night", "status"), ("status",)])
def test_a_command_that_needs_the_folder_says_so_in_one_line(
    tmp_path: Path, typed_admin: Path, command: tuple[str, ...]
) -> None:
    """One line and no traceback (tracker #1650)."""
    done = from_a_removed_folder(tmp_path, typed_admin, *command)
    assert (done.returncode, done.stderr) == (1, REMOVED)


def test_a_removed_folder_still_hands_over(tmp_path: Path, machine: Machine) -> None:
    """With an update record, a program typed by its full path needs no current folder."""
    machine.set_up(json.dumps([sys.executable, str(machine.new)]))
    done = from_a_removed_folder(tmp_path, machine.admin, "--help")
    assert (done.returncode, done.stdout) == (0, "new version ['--help']\n"), done.stderr


@pytest.mark.parametrize("folder_gone", [False, True])
def test_another_missing_file_is_not_blamed_on_the_folder(
    monkeypatch: pytest.MonkeyPatch, tmp_path: Path, folder_gone: bool
) -> None:
    """An absolute path, or a folder that is there, leaves the error as it is."""
    from dreamference.cli import dreamference_cli_controller as cli

    name = str(tmp_path / "no-such-file") if folder_gone else "no-such-file"

    def fail(*args: object, **kwargs: object) -> None:
        raise FileNotFoundError(2, "No such file or directory", name)

    monkeypatch.setattr(cli, "_current_folder_is_gone", lambda: folder_gone)
    monkeypatch.setattr(cli.DreamferenceCLIController, "run_cli", fail)
    with pytest.raises(FileNotFoundError):
        cli.main(["server", "status"])
