"""The prototype of an app-server of its own for each run of the bridges' self-test (tracker #6846).

The second form of specs/DREAMFERENCE_RAGON_CHAT.md, ST-L: the same program over its standard input,
so that nobody else can connect to it, with an empty home `self-test/<run id>`. All that it writes
goes there, and the folder goes with the run. The ticket is its only credential. It is handed over in
the environment and is in no file. `tests/test_self_test_gate.py` holds what this rests on.
"""

import shutil
from collections.abc import Iterable, Iterator
from contextlib import contextmanager
from pathlib import Path

from tests.test_heartbeat_real_app_server import AppServer

TICKET_ENV = "RAGON_SELF_TEST_AUTHORIZATION"
SETTINGS = (
    "features.hooks=false",
    "features.apps=false",
    "features.memories=false",
    "features.plugins=false",
    # A snapshot of the shell is a file with the whole environment, the ticket too.
    "features.shell_snapshot=false",
    # The folder lies in a person's home. Without this, an AGENTS.md of theirs above it is read.
    "project_root_markers=[]",
    # The launcher declares its browser for a server on standard input. Codex refuses a server that is
    # only switched off, so it has a command.
    'mcp_servers.ragon_browser={command="false",enabled=false}',
    f'model_providers.ragon.env_http_headers={{Authorization="{TICKET_ENV}"}}',
)


def clear(home: Path, ended: Iterable[str]) -> None:
    """Removes the folders of these runs: real folders directly in `self-test/`, and no others."""
    for run_id in ended:
        folder = home / "self-test" / run_id
        if folder.name == run_id and folder.is_dir() and not folder.is_symlink():
            shutil.rmtree(folder)


@contextmanager
def isolated(
    ragon: Path, home: Path, run_id: str, host: str, ticket: str, ended: Iterable[str] = ()
) -> Iterator[AppServer]:
    """The app-server of a run. It first clears after runs that have `ended` without doing so."""
    clear(home, ended)
    folder = home / "self-test" / run_id
    folder.mkdir(mode=0o700)
    env = {
        "PATH": "/usr/bin:/bin",
        "NO_COLOR": "1",
        **dict.fromkeys(("HOME", "CODEX_HOME", "TMPDIR", "XDG_RUNTIME_DIR"), str(folder)),
        "DREAMFERENCE_VLLM_HOST": host,
        "DREAMFERENCE_CONFIG_PATH": str(folder / "none.toml"),
        # Nothing that looks into folders or mail for a prompt: a run reads nothing of a person.
        "DREAMFERENCE_RAGON_GMAIL": "false",
        "DREAMFERENCE_RAGON_DOCS": "false",
        "RAGON_CODE_BIN": str(folder / "none"),
        "GIT_CEILING_DIRECTORIES": str(folder.parent),
        TICKET_ENV: f"Bearer {ticket}",
    }
    settings = [part for setting in SETTINGS for part in ("-c", setting)]
    with AppServer(ragon, folder, env, *settings) as server:
        yield server
    # Not when the block raises: that stands for the end of the program that started the run.
    clear(home, [run_id])
