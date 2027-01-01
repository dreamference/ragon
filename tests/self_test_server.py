"""The prototype of an app-server of its own for each run of the bridges' self-test (tracker #6846).

The second form of specs/DREAMFERENCE_RAGON_CHAT.md, ST-L: the same program over its standard input,
so that nobody else can connect to it, with an empty home `self-test/<run id>`. All that it writes
goes there, and the folder goes with the run. The ticket is its only credential. It is handed over in
the environment and is in no file. `tests/test_self_test_gate.py` holds what this rests on.

`self-test/self-test.sqlite3` records the runs (ST-30). A run is in it before its folder is made, with
a lease that only its living program renews (ST-26). So a start knows from the record which runs are
over (ST-32). A start cleans up a folder only when the expired run recorded that it made the folder.
"""

import os
import shutil
import sqlite3
import threading
import time
from collections.abc import Iterator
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


LEASE_S, RENEW_S = 90, 30


@contextmanager
def record(home: Path) -> Iterator[sqlite3.Connection]:
    """The record of the runs, for one writer at a time; an exception undoes what was written."""
    runs = home / "self-test"
    runs.mkdir(mode=0o700, exist_ok=True)
    if runs.is_symlink():
        raise NotADirectoryError(f"{runs} is a link")
    db = sqlite3.connect(runs / "self-test.sqlite3", timeout=30, isolation_level=None)
    try:
        db.execute("BEGIN IMMEDIATE")
        db.execute(
            "CREATE TABLE IF NOT EXISTS runs (id TEXT PRIMARY KEY, lease_until REAL, made INTEGER)"
        )
        columns = {column[1] for column in db.execute("PRAGMA table_info(runs)")}
        if "made" not in columns:
            # A legacy record can show that a run expired, but cannot prove who made its folder.
            db.execute("ALTER TABLE runs ADD COLUMN made INTEGER NOT NULL DEFAULT 0")
        yield db
        db.execute("COMMIT")
    finally:
        db.close()


def clear(home: Path, db: sqlite3.Connection) -> None:
    """Removes real folders directly in `self-test/` with an expired ownership record."""
    over = db.execute(
        "SELECT id FROM runs WHERE lease_until <= ? AND made = 1", (time.time(),)
    ).fetchall()
    for (run_id,) in over:
        folder = home / "self-test" / run_id
        if folder.name != run_id or folder.is_symlink() or not folder.is_dir():
            continue
        shutil.rmtree(folder)


def claim(home: Path, run_id: str) -> Path:
    """Clears after the runs that are over, and makes the folder of this one."""
    folder = home / "self-test" / run_id
    with record(home) as db:
        clear(home, db)
        if os.path.lexists(folder):
            raise FileExistsError(f"{folder} was there before the run")
        db.execute("INSERT INTO runs VALUES (?, ?, 0)", (run_id, time.time() + LEASE_S))
    try:
        folder.mkdir(mode=0o700)
    except OSError:
        # Whatever is there is not this run's, so the record must not say so.
        with record(home) as db:
            db.execute("DELETE FROM runs WHERE id = ?", (run_id,))
        raise
    with record(home) as db:
        db.execute("UPDATE runs SET made = 1 WHERE id = ?", (run_id,))
    return folder


def renew(home: Path, run_id: str, is_over: threading.Event) -> None:
    """Renews the lease until the run is over. A lost lease stays lost."""
    while not is_over.wait(RENEW_S):
        now = time.time()
        with record(home) as db:
            db.execute(
                "UPDATE runs SET lease_until = ? WHERE id = ? AND lease_until > ?",
                (now + LEASE_S, run_id, now),
            )


@contextmanager
def isolated(ragon: Path, home: Path, run_id: str, host: str, ticket: str) -> Iterator[AppServer]:
    """The app-server of a run. Its folder goes with it, however the run ends."""
    folder = claim(home, run_id)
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
    is_over = threading.Event()
    renewing = threading.Thread(target=renew, args=(home, run_id, is_over), daemon=True)
    renewing.start()
    try:
        server = AppServer(ragon, folder, env, *settings)
        try:
            with server:
                yield server
        finally:
            # A server that failed to start, or to stop, could still write into the folder.
            server.proc.kill()
            server.proc.wait()
    finally:
        is_over.set()
        renewing.join()
        with record(home) as db:
            db.execute("UPDATE runs SET lease_until = 0 WHERE id = ?", (run_id,))
        with record(home) as db:
            clear(home, db)
