"""Cloud tasks on the primary (specs/DREAMFERENCE_RAGON_REMOTE_SESSIONS.md §7.5, RS-1).

Executed inside the gate's container beside `model_gate_service.py`, so it uses the standard
library only. A task runs on the primary, never on a node: the primary keeps the environments and the tasks,
hands its own runner a job document (`launch`), and takes back the turns and the diff the runner
reports. A node still reports the tasks it held before that rule. Nothing here runs a prompt.

Without `cloud.json` (`{"enabled": true}`) in the gate's state folder none of it applies: the
routes keep answering with the 404 shape, exactly as before. A task with several attempts or with a
starting patch also needs the primary's `[features] remote_sessions`, as staged for the gate.

Every refusal is closed:

* a task belongs to the user who created it; any other user, and any unknown id, gets the same 404;
* a repository URL is checked here and again on the node (no local path, no `ext::`, no option);
* a report is accepted only from the machine the task was placed on, with the task's own secret, once,
  and only while the task runs; a second report, a late one, or a wrong one changes nothing;
* a task that no node takes, or that runs past its limit, ends as an error, never as a success;
* sizes are capped (prompt, turns, diff) and over-size input is refused, not cut.
"""

import asyncio
import contextlib
import errno
import hashlib
import hmac
import importlib
import json
import math
import os
import re
import secrets
import stat
import sys
import threading
import time
from collections.abc import Awaitable, Callable, Iterator
from itertools import islice
from pathlib import Path
from typing import Any, BinaryIO, Final

try:  # POSIX only
    import fcntl
except ImportError:  # Windows
    fcntl = None  # type: ignore[assignment]


def bounded_text(value: str, limit: int) -> bool:
    """Whether text is valid UTF-8 within a byte budget (this module runs alone in the gate image)."""
    if len(value) > limit:
        return False
    try:
        return len(value.encode()) <= limit
    except UnicodeEncodeError:
        return False


CLOUD_FILE: Final[str] = "cloud.json"
# `model_gate_exec_registry.FEATURE_FILE`, by value: this module runs alone in the gate image.
FEATURES_FILE: Final[str] = "remote-session-features.json"
PRE_APPLY_PATCH: Final[str] = "pre_apply_patch"
STARTING_DIFF: Final[str] = "starting_diff"
STARTING_DIFF_LIMIT: Final[int] = 128 * 1024
STARTING_DIFF_OFF: Final[str] = (
    "This node does not take uncommitted changes with a cloud task: [features] remote_sessions is "
    "off on the primary. Commit and push them, or submit without CODEX_STARTING_DIFF."
)
STORE_DIR: Final[str] = "cloud-store"
DIFFS_DIR: Final[str] = "cloud-diffs"
DIFF_SUFFIX: Final[str] = ".diff"
KEEP_DAYS: Final[int] = 7  # how long the runner's pass leaves such a file (`cloud_job_consumer.py`)
STATE_FILE: Final[str] = "cloud-state.json"
NEW_STATE_RE: Final[re.Pattern[str]] = re.compile(re.escape(STATE_FILE) + r"\.[0-9a-f]{8}")
# Windows locks this empty file in the store folder, for it cannot open a folder; it stays there.
LOCK_FILE: Final[str] = ".cloud-store.lock"
# A Windows host and a gate in a Linux container lock different things, and no lock of one system
# reaches the other. Where LOCK_FILE shows that a Windows host uses the store, the holder of its own
# side's lock also creates this file (tracker #2581). It names the side and, after a space, one turn.
CLAIM_FILE: Final[str] = ".cloud-store.claim"
CLAIM_LIMIT: Final[int] = 256
CLAIM_STALE_S: Final[float] = 120.0  # a claim of the other side this old was left by a dead process
TAKEN_OVER: Final[str] = "the cloud store was taken over by its other user"
NOTICES_FILE: Final[str] = "cloud-notices.json"
NOTICES_MAX: Final[int] = 200
NOTICES_LIMIT: Final[int] = 256 << 10
PENDING: Final[str] = "pending"
RUNNING: Final[str] = "in_progress"
COMPLETED: Final[str] = "completed"
FAILED: Final[str] = "failed"
FINAL: Final[tuple[str, ...]] = (COMPLETED, FAILED)
# What a node reports before it starts a job that it still holds: the primary answers whether it may.
STARTING: Final[str] = "starting"
# What it reports when the job's unit is up: the task's hour begins.
STARTED: Final[str] = "started"
STARTED_AT: Final[str] = "started_at"
# Whether `started_at` is only what the node asked for: no unit is known to be up yet.
START_CLAIMED: Final[str] = "start_claimed"
NODE_DEFAULT: Final[str] = "node default"
PROMPT_LIMIT: Final[int] = 64 * 1024
SETUP_LIMIT: Final[int] = 16 * 1024
DIFF_LIMIT: Final[int] = 8 * 1024 * 1024
TURN_LIMIT: Final[int] = 256 * 1024
TURNS_MAX: Final[int] = 200
TASKS_PER_USER: Final[int] = 200
ACTIVE_PER_USER: Final[int] = 4
MAX_ATTEMPTS: Final[int] = 4
PARENT_ID: Final[str] = "parent_id"
ATTEMPT_PLACEMENT: Final[str] = "attempt_placement"
STATE_LIMIT: Final[int] = 64 << 20
# What one member's tasks may take of the store, as stored JSON; the rest stays for the others.
USER_LIMIT: Final[int] = 16 << 20
CONFIG_LIMIT: Final[int] = 64 << 10
CREATE_LIMIT: Final[int] = 1 << 20
JOB_LIMIT_S: Final[float] = 3600.0
# How long a task may wait for its place among the primary's agent runs before it ends as an error.
WAIT_LIMIT_S: Final[float] = 86400.0
STORE_WAIT_S: Final[float] = 2.0  # a request waits so long for another process to leave the store
STORE_RETRY_S: Final[float] = 0.01
STATUS_STEP_S: Final[float] = 5.0
LIST_MAX: Final[int] = 100
LIST_DEFAULT: Final[int] = 20
PARENT: Final[str] = ".."
CONTROL: Final[int] = 32
NO_USER: Final[str] = "-"
GET: Final[str] = "GET"
POST: Final[str] = "POST"
MESSAGE: Final[str] = "message"
USER: Final[str] = "user"
ASSISTANT: Final[str] = "assistant"
SIBLING_SHAPE: Final[list[str]] = ["tasks", "turns", "sibling_turns"]
HTTP_OK: Final[int] = 200
HTTP_BAD: Final[int] = 400
HTTP_NOT_FOUND: Final[int] = 404
HTTP_CONFLICT: Final[int] = 409
HTTP_TOO_MANY: Final[int] = 429
HTTP_UNAVAILABLE: Final[int] = 503
ID_RE: Final[re.Pattern[str]] = re.compile(r"^[A-Za-z0-9_-]{1,64}\Z")
BRANCH_RE: Final[re.Pattern[str]] = re.compile(r"^[A-Za-z0-9][A-Za-z0-9._/-]{0,199}\Z")
SCP_RE: Final[re.Pattern[str]] = re.compile(r"^[A-Za-z0-9._-]+@[A-Za-z0-9.-]+:[A-Za-z0-9._/~-]+\Z")
URL_RE: Final[re.Pattern[str]] = re.compile(
    r"^(https|ssh|git)://[A-Za-z0-9._@:\[\]-]+(/[A-Za-z0-9._~%/+-]*)?\Z"
)
TAILS: Final[tuple[str, ...]] = ("wham/", "api/codex/")
# The node-to-node routes (signed with the placement key, TLS only): a node reports a task to the
# primary, and the primary hands a job to a secondary.
REPORT_PATH: Final[str] = "/ragon/v1/cloud/report"
JOB_PATH: Final[str] = "/ragon/v1/cloud/job"
SPOOL_DIR: Final[str] = "cloud-jobs"
# Where the primary's own runner leaves its results, inside the store folder: the only part of the
# gate's state a container may empty (`cloud_job_consumer.py` writes it).
LOCAL_REPORTS_DIR: Final[str] = "cloud-reports"
# Beside it, what the runner has claimed, and a result it could not put in the folder above yet.
LOCAL_CLAIMS_DIR: Final[str] = "cloud-claims"
HELD_RESULT: Final[str] = ".result"
# The id of the primary's own runner while the machine has no placement file.
LOCAL_NODE: Final[str] = "primary"
NODE_REFUSED: Final[str] = (
    "A cloud task cannot run on a node: nodes only compute the model, and every cloud task runs on "
    "the primary. Send it to the primary, {primary}."
)
# The sandbox of a cloud task is proven on Linux only (`cloud_task_platform.py`).
NO_SANDBOX: Final[frozenset[str]] = frozenset({"darwin", "win32"})
LINUX_ONLY: Final[str] = (
    "A primary on macOS or Windows cannot run cloud tasks: they need a primary that runs Linux."
)
LINUX_ONLY_BODY: Final[dict[str, Any]] = {
    "error": {"message": LINUX_ONLY, "code": "cloud_needs_linux"}
}
SPOOL_MAX: Final[int] = 256
SEEN: Final[str] = ".seen"
# A job in the spool, and one that was ended before its worker took it (`CloudTasks.end_job`).
JOB: Final[str] = ".json"
ENDED: Final[str] = ".ended"
START_LIMIT: Final[int] = 64
# The third word of a start's marker: the unit of the job was seen.
UNIT_UP: Final[str] = "up"
NO_PLACE: Final[str] = "The primary had no room to start this task within a day."
NOT_TAKEN: Final[str] = "The primary could not take the job."
NO_WORKER: Final[str] = "The task's worker was started, but did not begin the task within an hour."
NO_START: Final[str] = "The task has no result in time, and no start of its job is known."
SEEN_MAX: Final[int] = 4096
CREATE_BODY_LIMIT: Final[int] = 256 * 1024
JOB_BODY_LIMIT: Final[int] = 256 * 1024
REPORT_BODY_LIMIT: Final[int] = 16 * 1024 * 1024
SECRET_MIN: Final[int] = 20
SECRET_MAX: Final[int] = 128
JOB_KEYS: Final[frozenset[str]] = frozenset(
    {"task_id", "repo_url", "branch", "setup_script", "prompt", "report_secret"}
)
# The sign-in of one task's model calls (tracker #1337): made with the task, handed to its runner
# once, kept here only as a digest. `ModelGateAuth` refuses the prefix everywhere else.
MODEL_TOKEN: Final[str] = "model_token"
MODEL_DIGEST: Final[str] = "model_digest"
MODEL_TOKEN_PREFIX: Final[str] = "ragon-task-"
OPTIONAL_JOB_KEYS: Final[frozenset[str]] = frozenset({STARTING_DIFF, MODEL_TOKEN})
# What a task's token is good for, by exact path: asking the model, and the list of models.
MODEL_CALLS: Final[frozenset[tuple[str, str]]] = frozenset(
    {("POST", "/v1/responses"), ("POST", "/v1/chat/completions"), ("GET", "/v1/models")}
)

Place = Callable[[str], Awaitable[str | None]]
Launch = Callable[[str, dict[str, Any]], Awaitable[bool]]


def repo_url_ok(url: Any) -> bool:  # noqa: ANN401
    """True for a remote repository URL a node may clone: https, ssh or git, or `user@host:path`.

    Refused: a local path, `file:`, `ext::` and every other helper scheme, anything starting with
    `-`, whitespace or control characters, and `..` path steps.
    """
    if not isinstance(url, str) or not 1 <= len(url) <= 512:  # noqa: PLR2004
        return False
    if (
        url.startswith("-")
        or PARENT in url.split("/")
        or any(c.isspace() or ord(c) < CONTROL for c in url)
    ):
        return False
    return bool(URL_RE.fullmatch(url) or SCP_RE.fullmatch(url))


def digest(secret: str) -> str:
    """The stored form of a task's report secret."""
    return hashlib.sha256(secret.encode()).hexdigest()


def model_token_ok(token: object) -> bool:
    """Whether a value has the shape of a task's model token."""
    return (
        isinstance(token, str)
        and token.startswith(MODEL_TOKEN_PREFIX)
        and SECRET_MIN <= len(token) <= SECRET_MAX
        and bool(ID_RE.fullmatch(token))
    )


def node_refused(primary: str) -> dict[str, Any]:
    """The 409 document of a node that is asked to run a cloud task; it names the primary."""
    message = NODE_REFUSED.format(primary=primary)
    return {"error": {"message": message, "code": "cloud_on_primary_only"}}


class CloudTasks:
    """The environments and the tasks, kept in the gate's state folder."""

    def __init__(self, state_dir: str, clock: Any = time.time) -> None:  # noqa: ANN401
        """Set up.

        Args:
            state_dir: The gate's state folder (`cloud.json`, `cloud-state.json`).
            clock: Wall-clock seconds.
        """
        self.state_dir = Path(state_dir)
        self.clock = clock
        self._turn = threading.local()  # its `held`: this thread has the lock of `_starts`

    # -- the file ---------------------------------------------------------------------------

    @staticmethod
    def read_file(path: Path, limit: int, *, replaceable: bool = False) -> bytes:
        """Read bounded data from the same regular file inspected before opening.

        A file that is read and then removed by its name (a left result) must be that same file,
        or a newer one would go unread. A `replaceable` one (the state, only ever replaced as a
        whole by a rename) may be the newer regular file that a writer put there meanwhile.

        Raises:
            ValueError: When it is no regular file or is over the limit.
            OSError: When it cannot be read now, also because it changed meanwhile.
        """
        before = path.lstat()
        if not stat.S_ISREG(before.st_mode) or before.st_size > limit:
            raise ValueError("unusable cloud file")
        flags = os.O_RDONLY | getattr(os, "O_NOFOLLOW", 0) | getattr(os, "O_NONBLOCK", 0)
        with os.fdopen(os.open(path, flags), "rb") as stream:
            opened = os.fstat(stream.fileno())
            same = (replaceable and stat.S_ISREG(opened.st_mode)) or os.path.samestat(
                before, opened
            )
            if not same or opened.st_size > limit:
                raise OSError("cloud file changed")
            data = stream.read(opened.st_size + 1)
        if len(data) != opened.st_size:
            raise OSError("cloud file changed during read")
        return data

    @classmethod
    def read_document(cls, path: Path, limit: int, *, replaceable: bool = False) -> Any:  # noqa: ANN401
        """Read a bounded JSON document."""
        try:
            return json.loads(cls.read_file(path, limit, replaceable=replaceable))
        except RecursionError as error:
            raise ValueError("cloud file nesting exceeds limit") from error

    def enabled(self) -> bool:
        """True only when `cloud.json` says `{"enabled": true}`; anything else is off."""
        try:
            document = self.read_document(self.state_dir / CLOUD_FILE, CONFIG_LIMIT)
        except (OSError, ValueError):
            return False
        return isinstance(document, dict) and document.get("enabled") is True

    def can_run(self) -> bool:
        """Whether a cloud task can run on this machine: not on macOS or Windows.

        The gate can be in a Linux container there, so `ragon-admin cloud on` writes the machine's
        own platform (`host`) to `cloud.json`.
        """
        host: object = None
        with contextlib.suppress(OSError, ValueError):
            document = self.read_document(self.state_dir / CLOUD_FILE, CONFIG_LIMIT)
            host = document.get("host") if isinstance(document, dict) else None
        return (host if isinstance(host, str) else sys.platform) not in NO_SANDBOX

    def remote_sessions_enabled(self) -> bool:
        """The primary's `[features] remote_sessions`, as `ModelGate` staged it for the gate."""
        try:
            features = self.read_document(self.state_dir / FEATURES_FILE, CONFIG_LIMIT)
        except (OSError, ValueError):
            return False
        return isinstance(features, dict) and features.get("remote_sessions") is True

    def store_dir(self) -> Path:
        """Writable subfolder for mutable state when present (Docker `:ro` gate), else `state_dir`.

        Raises:
            OSError: When it cannot be told now whether it is present: the other one is not the store.
        """
        sub = self.state_dir / STORE_DIR
        try:
            info = sub.lstat()
        except (FileNotFoundError, NotADirectoryError):
            return self.state_dir
        return sub if stat.S_ISDIR(info.st_mode) else self.state_dir

    def load(self) -> dict[str, Any]:
        """The saved state; an absent file is empty, an unreadable one raises (fail closed)."""
        state: Any = {"environments": {}, "tasks": {}}
        for folder in dict.fromkeys((self.store_dir(), self.state_dir)):
            with contextlib.suppress(FileNotFoundError):
                state = self.read_document(folder / STATE_FILE, STATE_LIMIT, replaceable=True)
                break
        if not isinstance(state, dict) or not isinstance(state.get("tasks"), dict):
            raise ValueError("cloud state is not usable")
        state.setdefault("environments", {})
        return state

    @contextlib.contextmanager
    def changing(self, wait: float = STORE_WAIT_S) -> Iterator[dict[str, Any]]:
        """The one way to change the store: the state as it is on the disk now, under its lock.

        Change what it gives and `save` it before leaving. Nothing that another process stored comes
        between the read and the write, so no older picture of a task is written back. A task that
        has ended stays as it was stored; only `make_room` and `fit` drop it, for new ones.

        Raises:
            OSError: The lock cannot be had now, whatever the reason, or the store cannot be read.
            ValueError: The store is not usable.
        """
        with self._starts(wait=wait) as held:
            if not held:
                raise BlockingIOError("the cloud store is in use")
            yield self.load()

    def save(self, state: dict[str, Any]) -> None:
        """Write the state atomically with owner-only permissions; called inside `changing`.

        Raises:
            OSError: It cannot be written now, or another process holds the store.
            ValueError: It is over the limit.
        """
        with self._starts(wait=STORE_WAIT_S) as held:
            if not held:
                raise BlockingIOError("the cloud store is in use")
            self._write(state)

    def _write(self, state: dict[str, Any]) -> None:
        """Put a new state file in the place of the old one, unless another turn began meanwhile.

        A claim can grow too old at any moment, also after the look at it here. So the order counts:
        this side makes its new file, then looks at its claim, then renames the file. A later turn
        makes its claim, then removes every such file (`_clear_new_states`), then reads the state.
        A claim that is still ours was followed by no turn yet: the next one finds our file and
        removes it, and the rename fails, or it reads the state that we have put in place.

        Raises:
            OSError: It cannot be written now, or another turn began meanwhile; nothing was changed.
            ValueError: It is over the limit.
        """
        path = self.store_dir() / STATE_FILE
        temp = path.with_name(f"{STATE_FILE}.{secrets.token_hex(4)}")
        flags = os.O_WRONLY | os.O_CREAT | os.O_EXCL
        descriptor = os.open(temp, flags, 0o600)
        try:
            with os.fdopen(descriptor, "wb") as handle:
                self.write_document(handle, state)
            if not self._still_ours(path.parent):
                raise BlockingIOError(TAKEN_OVER)
            try:
                temp.replace(path)
            except FileNotFoundError as error:
                raise BlockingIOError(TAKEN_OVER) from error
        finally:
            temp.unlink(missing_ok=True)

    def _still_ours(self, folder: Path) -> bool:
        """Whether no other turn has begun at the store since this one did."""
        mine = getattr(self._turn, "claim", None)
        if mine is None:  # Nobody shared the store then: a Windows host makes its lock file first.
            return fcntl is None or not os.path.lexists(folder / LOCK_FILE)
        found = self._read_claim(folder / CLAIM_FILE)
        return found is not None and found[0] == mine

    @staticmethod
    def write_document(handle: BinaryIO, state: dict[str, Any]) -> None:
        """Stream a bounded state snapshot into the exclusive temporary file."""
        remaining = STATE_LIMIT
        for chunk in json.JSONEncoder().iterencode(state):
            data = chunk.encode()
            remaining -= len(data)
            if remaining < 0:
                raise ValueError("cloud state exceeds limit")
            handle.write(data)

    # -- environments -----------------------------------------------------------------------

    def add_environment(self, label: str, repo_url: str, setup_script: str = "") -> str | None:
        """Add a named repository URL with its setup script; the id, or None when refused."""
        if not repo_url_ok(repo_url) or not label or len(label) > 100:  # noqa: PLR2004
            return None
        if not isinstance(setup_script, str) or not bounded_text(setup_script, SETUP_LIMIT):
            return None
        identifier = "env_" + secrets.token_hex(6)
        with self.changing() as state:
            state["environments"][identifier] = {
                "id": identifier,
                "label": label,
                "repo_url": repo_url,
                "setup_script": setup_script,
            }
            self.save(state)
        return identifier

    def remove_environment(self, identifier: str) -> bool:
        """Remove an environment when it exists and no pending or running task uses it."""
        if not isinstance(identifier, str) or not ID_RE.fullmatch(identifier):
            return False
        with self.changing() as state:
            in_use = any(
                self._open(task) and task.get("environment_id") == identifier
                for task in state["tasks"].values()
            )
            if in_use or identifier not in state["environments"]:
                return False
            state["environments"].pop(identifier)
            self.save(state)
        return True

    @classmethod
    def environment_row(cls, environment: dict[str, Any], count: int) -> dict[str, Any]:
        """One environment as Codex lists it (the repository's URL and script stay on the primary)."""
        return {
            "id": environment["id"],
            "label": environment["label"],
            "is_pinned": False,
            "task_count": count,
            "internet_access": NODE_DEFAULT,
            "container_image": NODE_DEFAULT,
        }

    # -- the routes -------------------------------------------------------------------------

    def handles(self, tail: str) -> bool:
        """True when this service answers the `/backend-api/` tail (and cloud is on)."""
        return self.enabled() and any(
            tail.startswith(prefix + kind) for prefix in TAILS for kind in ("tasks", "environments")
        )

    @classmethod
    def not_found(cls, route: str) -> tuple[int, dict[str, Any]]:
        """The one 404 for an unknown, foreign or malformed id."""
        return HTTP_NOT_FOUND, {
            "error": {
                "message": f"Not found: {route}",
                "type": "invalid_request_error",
                "param": None,
                "code": "not_found",
            }
        }

    @classmethod
    def bad(cls, message: str, code: str = "bad_request") -> tuple[int, dict[str, Any]]:
        """A 400 body."""
        return HTTP_BAD, {
            "error": {
                "message": message,
                "type": "invalid_request_error",
                "param": None,
                "code": code,
            }
        }

    def bind_account(self, user: str, identifier: str, subject: str | None) -> None:
        """Note the sender's account on a new task and its attempts: their model calls count for it."""
        if subject is None:
            return
        with self.changing() as state:
            task = self.owned(user, state, identifier)
            if task is None:
                return
            for job in (task, *self.sibling_jobs(state, task)):
                if self._open(job):
                    job["account"] = subject
            self.save(state)

    def model_caller(self, token: str, own: set[str]) -> dict[str, Any] | None:
        """The running task a model token belongs to: its `user` and `account`; None for any other.

        Nothing is cached: the token ends the moment the task does, by its report, by its time
        limit (counted here, not by the next read that notices it) or by losing its record.

        Args:
            token: What the request carried.
            own: The ids this machine's tasks run under; a task placed elsewhere has no call here.
        """
        if not model_token_ok(token) or not self.enabled():
            return None
        try:
            tasks = self.load()["tasks"].values()
        except (OSError, ValueError):
            return None
        wanted, now = digest(token), self.clock()
        for task in tasks:
            if not isinstance(task, dict) or not hmac.compare_digest(
                str(task.get(MODEL_DIGEST) or ""), wanted
            ):
                continue
            elapsed = now - float(task["created_at"]) - float(task.get("paused_s", 0.0))
            live = task["status"] == RUNNING and task.get("paused_at") is None
            if live and task["node_id"] in own and elapsed < JOB_LIMIT_S:
                return {"user": task["user"], "account": task.get("account")}
            return None
        return None

    def answer(  # noqa: PLR0911
        self, user: str, method: str, tail: str, query: dict[str, str], body: bytes
    ) -> tuple[int, dict[str, Any] | list[Any]]:
        """Answer a read route (everything but create), for the user the gate authenticated."""
        route = "/backend-api/" + tail
        if not user or user == NO_USER:
            return self.not_found(route)
        parts = [p for p in tail.split("/") if p][1 if tail.startswith("wham/") else 2 :]
        try:
            if parts == ["tasks"] and method == POST:
                with self.changing() as state:
                    self.expire(state)
                    return self.create(user, state, body)
            state = self.load()
        except (OSError, ValueError):
            return 503, {
                "error": {"message": "Cloud tasks are unavailable.", "code": "unavailable"}
            }
        self.expire(state)
        if parts[:1] == ["environments"]:
            return (
                self.environments(user, state, parts[1:], route)
                if method == GET
                else self.not_found(route)
            )
        if method != GET:
            return self.not_found(route)
        if parts == ["tasks", "list"]:
            return self.listing(user, state, query)
        if len(parts) == 2 and parts[0] == "tasks":  # noqa: PLR2004
            task = self.owned(user, state, parts[1])
            return (
                (HTTP_OK, self.details(task, self.visible_siblings(state, task)))
                if task
                else self.not_found(route)
            )
        if parts[0::2] == SIBLING_SHAPE and len(parts) == len(SIBLING_SHAPE) * 2 - 1:
            return self.sibling_turns(user, state, parts[1], parts[3], route)
        return self.not_found(route)

    @classmethod
    def owned(cls, user: str, state: dict[str, Any], identifier: str) -> dict[str, Any] | None:
        """The task when it is this user's; None for unknown, malformed and foreign ids alike."""
        if not ID_RE.fullmatch(identifier):
            return None
        task = state["tasks"].get(identifier)
        return task if isinstance(task, dict) and task.get("user") == user else None

    @classmethod
    def sibling_jobs(cls, state: dict[str, Any], task: dict[str, Any]) -> list[dict[str, Any]]:
        """Look up a task's additional jobs in submission order."""
        siblings = []
        for identifier in task.get("sibling_job_ids", ()):
            sibling = cls.owned(task["user"], state, identifier)
            if sibling is not None and sibling.get(PARENT_ID) == task["id"]:
                siblings.append(sibling)
        return siblings

    def sibling_turns(
        self, user: str, state: dict[str, Any], identifier: str, turn_id: str, route: str
    ) -> tuple[int, dict[str, Any]]:
        """Expose sibling results through the client's existing attempt-selection route."""
        task = self.owned(user, state, identifier)
        if task is None:
            return self.not_found(route)
        siblings = self.visible_siblings(state, task)
        attempts = [task, *siblings] if siblings else []
        others = [job for job in attempts if job["id"] + "_a" != turn_id]
        if siblings and len(others) == len(attempts):
            return self.not_found(route)
        return HTTP_OK, {
            "sibling_turns": [self.assistant_turn(job, include_diff=True) for job in others]
        }

    def visible_siblings(self, state: dict[str, Any], task: dict[str, Any]) -> list[dict[str, Any]]:
        """The task's other attempts, or none while the switch is off."""
        return self.sibling_jobs(state, task) if self.remote_sessions_enabled() else []

    def environments(
        self, user: str, state: dict[str, Any], rest: list[str], route: str
    ) -> tuple[int, dict[str, Any] | list[Any]]:
        """`/wham/environments` and `/wham/environments/by-repo/<provider>/<owner>/<repo>`."""
        counts: dict[str, int] = {}
        for task in state["tasks"].values():
            if task.get("user") == user and PARENT_ID not in task:
                counts[task["environment_id"]] = counts.get(task["environment_id"], 0) + 1
        chosen = list(state["environments"].values())
        if rest[:1] == ["by-repo"] and len(rest) == 4:  # noqa: PLR2004
            _, provider, owner, repo = rest
            needle = f"/{owner}/{repo}".lower().removesuffix(".git")
            chosen = [
                e
                for e in chosen
                if provider.lower() in e["repo_url"].lower()
                and e["repo_url"].lower().removesuffix(".git").endswith(needle)
            ]
        elif rest:
            return self.not_found(route)
        return HTTP_OK, [self.environment_row(e, counts.get(e["id"], 0)) for e in chosen]

    def create(
        self, user: str, state: dict[str, Any], body: bytes
    ) -> tuple[int, dict[str, Any] | list[Any]]:
        """`POST /wham/tasks`: validate and store a pending task; `dispatch` places it."""
        try:
            if len(body) > CREATE_LIMIT:
                raise ValueError("body exceeds limit")
            document = json.loads(body)
        except (ValueError, RecursionError):
            return self.bad("The body must be valid JSON within the size limit.")
        new_task = document.get("new_task") if isinstance(document, dict) else None
        items = document.get("input_items") if isinstance(document, dict) else None
        if not isinstance(new_task, dict) or not isinstance(items, list):
            return self.bad("Missing new_task or input_items.")
        env_id = new_task.get("environment_id")
        environment = state["environments"].get(env_id) if isinstance(env_id, str) else None
        branch = new_task.get("branch") or "main"
        if (
            environment is None
            or not isinstance(branch, str)
            or not BRANCH_RE.fullmatch(branch)
            or PARENT in branch
        ):
            return self.bad("Unknown environment or bad branch.")
        prompt = self.prompt_of(items)
        try:
            if not prompt.strip() or not bounded_text(prompt, PROMPT_LIMIT):
                raise ValueError("The prompt is missing or too long.")
            starting_diff = self.starting_diff_of(items)
            attempts = self.attempt_count(document)
        except ValueError as error:
            return self.bad(str(error))
        return self.admit(user, state, environment, branch, (prompt, starting_diff), attempts)

    def attempt_count(self, document: dict[str, Any]) -> int:
        """Read the pinned client's metadata, defaulting to the legacy single job."""
        if not self.remote_sessions_enabled():
            return 1
        metadata = document.get("metadata", {})
        count = metadata.get("best_of_n", 1) if isinstance(metadata, dict) else None
        if type(count) is not int or not 1 <= count <= MAX_ATTEMPTS:
            raise ValueError(f"metadata.best_of_n must be an integer from 1 to {MAX_ATTEMPTS}.")
        return count

    def admit(
        self,
        user: str,
        state: dict[str, Any],
        environment: dict[str, Any],
        branch: str,
        text: tuple[str, str | None],
        attempts: int,
    ) -> tuple[int, dict[str, Any]]:
        """Admit all requested jobs in one store write, subject to the existing job caps.

        `text` is the prompt and the starting patch, when there is one.
        """
        prompt, starting_diff = text
        mine = [t for t in state["tasks"].values() if t.get("user") == user]
        active = sum(t["status"] in (PENDING, RUNNING) for t in mine)
        if active + attempts > ACTIVE_PER_USER or not self.make_room(state, mine, attempts):
            return HTTP_TOO_MANY, {
                "error": {"message": "Too many tasks.", "code": "too_many_tasks"}
            }
        jobs = [self.new_job(user, environment, branch, prompt) for _ in range(attempts)]
        root = jobs[0]
        if attempts > 1:
            root["sibling_job_ids"] = [job["id"] for job in jobs[1:]]
            root[ATTEMPT_PLACEMENT] = 0
            for placement, job in enumerate(jobs[1:], 1):
                job.update({PARENT_ID: root["id"], ATTEMPT_PLACEMENT: placement})
        if starting_diff is not None:
            for job in jobs:
                job[STARTING_DIFF] = starting_diff
        state["tasks"].update((job["id"], job) for job in jobs)
        return self.stored(state, root["id"])

    def new_job(
        self, user: str, environment: dict[str, Any], branch: str, prompt: str
    ) -> dict[str, Any]:
        """Build a pending job with its own spool identity and report credential."""
        secret = secrets.token_urlsafe(32)
        model_token = MODEL_TOKEN_PREFIX + secrets.token_urlsafe(32)
        now = self.clock()
        return {
            "id": "task_" + secrets.token_hex(12),
            "user": user,
            "environment_id": environment["id"],
            "environment_label": environment["label"],
            "branch": branch,
            "prompt": prompt,
            "title": prompt.strip().splitlines()[0][:80],
            "status": PENDING,
            "node_id": None,
            "report_digest": digest(secret),
            "created_at": now,
            "updated_at": now,
            "turns": [],
            "diff": "",
            "error": None,
            "secret": secret,  # handed to the node once, then dropped by `settle`
            MODEL_DIGEST: digest(model_token),
            MODEL_TOKEN: model_token,  # as `secret`
        }

    def stored(self, state: dict[str, Any], identifier: str) -> tuple[int, dict[str, Any]]:
        """The `create` answer once the new task is saved.

        429 when the member's limit is reached, 503 when the store is full or cannot be written.
        """
        if not self.fit(state["tasks"][identifier]["user"], state, identifier):
            return HTTP_TOO_MANY, {
                "error": {
                    "message": "Your unfinished cloud tasks use all of your storage limit. "
                    "Try again when one has finished.",
                    "code": "too_many_tasks",
                }
            }
        try:
            self.save(state)
        except (OSError, ValueError):  # not writable, or full
            return 503, {
                "error": {"message": "Cloud tasks are unavailable.", "code": "unavailable"}
            }
        return HTTP_OK, {"task": {"id": identifier}, "id": identifier}

    @classmethod
    def make_room(cls, state: dict[str, Any], mine: list[dict[str, Any]], attempts: int) -> bool:
        """Make room by evicting oldest fully finished groups, keeping sibling results together."""
        excess = len(mine) + attempts - TASKS_PER_USER
        if excess <= 0:
            return True
        old_roots = sorted(
            (job for job in mine if PARENT_ID not in job and job["status"] in FINAL),
            key=lambda job: job.get("created_at", 0),
        )
        evict: list[str] = []
        for root in old_roots:
            group = [root, *cls.sibling_jobs(state, root)]
            if any(job["status"] not in FINAL for job in group):
                continue
            evict.extend(job["id"] for job in group)
            if len(evict) >= excess:
                for identifier in evict:
                    state["tasks"].pop(identifier, None)
                return True
        return False

    @classmethod
    def fit(cls, user: str, state: dict[str, Any], keep: str) -> bool:
        """Keep one member within `USER_LIMIT`: their oldest finished tasks make way.

        False when the unfinished tasks and `keep` alone are over the limit; nothing is dropped.
        """
        tasks = state["tasks"]
        sizes = {k: len(json.dumps(t)) for k, t in tasks.items() if t.get("user") == user}
        groups: dict[str, list[str]] = {}
        for key in sizes:
            groups.setdefault(tasks[key].get(PARENT_ID, key), []).append(key)
        finished = sorted(
            (
                keys
                for keys in groups.values()
                if keep not in keys
                and all(tasks[k].get("status") not in (PENDING, RUNNING) for k in keys)
            ),
            key=lambda keys: min(tasks[k].get("created_at", 0) for k in keys),
        )
        over = sum(sizes.values()) - USER_LIMIT
        if over > sum(sizes[k] for keys in finished for k in keys):
            return False
        for keys in finished:
            if over <= 0:
                break
            for key in keys:
                over -= sizes[key]
                tasks.pop(key)
        return True

    @classmethod
    def prompt_of(cls, items: list[Any]) -> str:
        """The text of the first user message in the input items; empty when there is none."""
        for item in items:
            if isinstance(item, dict) and item.get("type") == MESSAGE and item.get("role") == USER:
                content = item.get("content")
                texts = [
                    c.get("text") if isinstance(c, dict) else c
                    for c in (content if isinstance(content, list) else [])
                ]
                return "\n".join(t for t in texts if isinstance(t, str))
        return ""

    def starting_diff_of(self, items: list[Any]) -> str | None:
        """Read the optional pinned-client pre_apply_patch item; refused while the switch is off."""
        patches = [
            item.get("output_diff")
            for item in items
            if isinstance(item, dict) and item.get("type") == PRE_APPLY_PATCH
        ]
        if not patches:
            return None
        if not self.remote_sessions_enabled():
            raise ValueError(STARTING_DIFF_OFF)
        if len(patches) != 1 or not isinstance(patches[0], dict):
            raise ValueError("Expected one starting patch with an output_diff object.")
        patch = patches[0].get("diff")
        if not isinstance(patch, str) or not patch or not bounded_text(patch, STARTING_DIFF_LIMIT):
            raise ValueError("The starting patch is missing, invalid or too large.")
        return patch

    def listing(
        self, user: str, state: dict[str, Any], query: dict[str, str]
    ) -> tuple[int, dict[str, Any] | list[Any]]:
        """`GET /wham/tasks/list`: this user's tasks, newest first, with an offset cursor."""
        try:
            limit = min(max(int(query.get("limit", LIST_DEFAULT)), 1), LIST_MAX)
            start = int(query.get("cursor", "0") or 0)
        except ValueError:
            return self.bad("limit and cursor must be numbers.")
        if start < 0:
            return self.bad("cursor must not be negative.")
        wanted = query.get("environment_id")
        rows = sorted(
            (
                t
                for t in state["tasks"].values()
                if t.get("user") == user
                and PARENT_ID not in t
                and wanted in (None, "", t["environment_id"])
            ),
            key=lambda t: -t["created_at"],
        )
        page = rows[start : start + limit]
        more = start + limit < len(rows)
        return HTTP_OK, {
            "items": [self.list_item(t, self.visible_siblings(state, t)) for t in page],
            "cursor": str(start + limit) if more else None,
        }

    @classmethod
    def status_display(cls, task: dict[str, Any], siblings: list[dict[str, Any]]) -> dict[str, Any]:
        """The status block Codex's `cloud list` and `status` read."""
        added = sum(
            1
            for line in task["diff"].splitlines()
            if line.startswith("+") and not line.startswith("+++")
        )
        removed = sum(
            1
            for line in task["diff"].splitlines()
            if line.startswith("-") and not line.startswith("---")
        )
        files = sum(1 for line in task["diff"].splitlines() if line.startswith("diff --git "))
        return {
            "environment_label": task["environment_label"],
            "latest_turn_status_display": {
                "turn_status": task["status"],
                "updated_at": task["updated_at"],
                "sibling_turn_ids": [job["id"] + "_a" for job in siblings],
                "diff_stats": {
                    "files_modified": files,
                    "lines_added": added,
                    "lines_removed": removed,
                },
            },
        }

    @classmethod
    def list_item(cls, task: dict[str, Any], siblings: list[dict[str, Any]]) -> dict[str, Any]:
        """One task as `TaskListItem`."""
        return {
            "id": task["id"],
            "title": task["title"],
            "has_generated_title": False,
            "created_at": task["created_at"],
            "updated_at": task["updated_at"],
            "task_status_display": cls.status_display(task, siblings),
            "archived": False,
            "has_unread_turn": task["status"] in FINAL,
            "pull_requests": [],
        }

    @classmethod
    def details(cls, task: dict[str, Any], siblings: list[dict[str, Any]]) -> dict[str, Any]:
        """One task as `CodeTaskDetailsResponse`: the user turn, the assistant turn, the diff turn."""
        user_turn = {
            "id": task["id"] + "_u",
            "turn_status": COMPLETED,
            "sibling_turn_ids": [],
            "input_items": [
                {
                    "type": "message",
                    "role": "user",
                    "content": [{"content_type": "text", "text": task["prompt"]}],
                }
            ],
            "output_items": [],
        }
        assistant = cls.assistant_turn(task)
        assistant["sibling_turn_ids"] = [job["id"] + "_a" for job in siblings]
        diff_turn = cls.assistant_turn(task, include_diff=True) if task["diff"] else None
        if diff_turn is not None:
            diff_turn.update(id=task["id"] + "_d", sibling_turn_ids=assistant["sibling_turn_ids"])
        return {
            # `ragon cloud status <task>` reads the task and its state from these two.
            "task": {
                key: task.get(key)
                for key in ("id", "title", "environment_id", "created_at", "updated_at")
            },
            "task_status_display": cls.status_display(task, siblings),
            "current_user_turn": user_turn,
            "current_assistant_turn": assistant,
            "current_diff_task_turn": diff_turn,
        }

    @classmethod
    def assistant_turn(cls, task: dict[str, Any], *, include_diff: bool = False) -> dict[str, Any]:
        """Render an attempt in the existing assistant turn format."""
        assistant: dict[str, Any] = {
            "id": task["id"] + "_a",
            "turn_status": task["status"],
            "sibling_turn_ids": [],
            "input_items": [],
            "output_items": [
                {
                    "type": "message",
                    "role": "assistant",
                    "content": [{"content_type": "text", "text": turn["text"]}],
                }
                for turn in task["turns"]
                if turn.get("role") == ASSISTANT
            ],
        }
        if ATTEMPT_PLACEMENT in task:
            assistant.update(
                attempt_placement=task[ATTEMPT_PLACEMENT], created_at=task["created_at"]
            )
        if task["error"]:
            assistant["error"] = {"code": "node_job_failed", "message": task["error"]}
            # The pinned client shows no `error` beside a text or a diff, but it shows every text.
            assistant["output_items"].append(
                {
                    "type": "message",
                    "role": "assistant",
                    "content": [{"content_type": "text", "text": f"Error: {task['error']}"}],
                }
            )
        if include_diff and task["diff"]:
            assistant["output_items"].append({"type": "pr", "output_diff": {"diff": task["diff"]}})
        return assistant

    # -- the node job -----------------------------------------------------------------------

    def running_nodes(self) -> set[str]:
        """The node ids currently holding an in-progress task (empty when off or unreadable)."""
        if not self.enabled():
            return set()
        try:
            state = self.load()
        except (OSError, ValueError):
            return set()
        return {
            task["node_id"]
            for task in state["tasks"].values()
            if isinstance(task, dict)
            and task.get("status") == RUNNING
            and isinstance(task.get("node_id"), str)
        }

    def note_restart(self) -> None:
        """Pause in-progress task clocks across a primary restart until each node is seen again."""
        if not self.enabled():
            return
        with contextlib.suppress(OSError, ValueError), self.changing() as state:
            changed = False
            for task in state["tasks"].values():
                if (
                    isinstance(task, dict)
                    and task.get("status") == RUNNING
                    and task.get("paused_at") is None
                ):
                    task["paused_at"] = float(
                        task["created_at"] if task.get("last_up_at") is None else task["last_up_at"]
                    )
                    changed = True
            if changed:
                self.save(state)

    def sync_away(self, away: set[str]) -> None:
        """Pause expiry while a task's placed node is away, and resume when it returns (S25)."""
        now = self.clock()

        def update(state: dict[str, Any]) -> bool:
            changed = False
            for task in state["tasks"].values():
                if isinstance(task, dict) and task.get("status") == RUNNING:
                    changed |= self._update_pause(task, task.get("node_id") in away, now)
            return changed

        # A store that is full or cannot be written must not fail the request that ran this, and
        # one with nothing to note is not locked.
        with contextlib.suppress(OSError, ValueError):
            if not update(self.load()):
                return
            with self.changing() as state:
                if update(state):
                    self.save(state)

    @staticmethod
    def _update_pause(task: dict[str, Any], is_away: bool, now: float) -> bool:
        """Update one running task's pause bookkeeping; True when the stored record changed."""
        paused_at = task.get("paused_at")
        if is_away:
            if paused_at is not None:
                return False
            task["paused_at"] = float(
                task["created_at"] if task.get("last_up_at") is None else task["last_up_at"]
            )
            return True
        if paused_at is not None:
            task["paused_s"] = float(task.get("paused_s", 0.0)) + max(0.0, now - float(paused_at))
            task["paused_at"] = None
            task["last_up_at"] = now
            return True
        last_up = float(
            task["created_at"] if task.get("last_up_at") is None else task["last_up_at"]
        )
        if now - last_up >= STATUS_STEP_S:
            task["last_up_at"] = now
            return True
        return False

    @staticmethod
    def _is_file(path: Path) -> bool:
        """Whether a file is there. Not `Path.is_file`: from Python 3.14 on it hides a failed look.

        Raises:
            OSError: When that cannot be told now.
        """
        try:
            return stat.S_ISREG(path.lstat().st_mode)
        except (FileNotFoundError, NotADirectoryError):
            return False

    def _result_waits(self, identifier: str) -> bool:
        """Whether this machine's runner has left a result that the store could not take yet.

        Raises:
            OSError: When that cannot be told now.
        """
        name = f"{identifier}.json"
        # In the order in which a result moves; its old place goes only when it is in the next one.
        folders = dict.fromkeys((self.state_dir, self.store_dir()))
        held = self.state_dir / LOCAL_CLAIMS_DIR / (identifier + HELD_RESULT)
        return self._is_file(held) or any(
            self._is_file(folder / LOCAL_REPORTS_DIR / name) for folder in folders
        )

    def _may_have_result(self, identifier: str) -> bool:
        """`_result_waits`, and True when that cannot be told now."""
        try:
            return self._result_waits(identifier)
        except OSError:
            return True

    def expire(self, state: dict[str, Any]) -> None:
        """End every unpaused task that has run past its limit as an error (saved on change).

        Outside `changing`, `state` becomes the state as it is stored then.

        The time a job waits for its place on this machine is not its running time. One that finished
        in time and whose result waits, as on a full disk, is not ended, nor is one of which that
        cannot be told now. What ends is decided under the lock, by the state that is stored then:
        another gate may have stored a result meanwhile. While somebody else has the lock, nothing
        ends here; the next look does it.
        """
        now = self.clock()
        if not any(
            self._ends(identifier, task, now) for identifier, task in state["tasks"].items()
        ):
            return
        if self._has_turn():
            self._end_overdue(state, now)
            return
        with contextlib.suppress(OSError, ValueError), self.changing(wait=0) as current:
            self._end_overdue(current, now)
            state.update(current)

    def _ends(self, identifier: str, task: dict[str, Any], now: float) -> str | None:
        """Why a task has to end now; None while it may go on or that cannot be told."""
        if not self._open(task):
            return None
        try:
            error = self._overdue(identifier, task, now)
            return None if error is None or self._result_waits(identifier) else error
        except OSError:
            return None  # the next look can tell

    def _end_overdue(self, state: dict[str, Any], now: float) -> None:
        changed = False
        for identifier, task in state["tasks"].items():
            error = self._ends(identifier, task, now)
            if error is None:
                continue
            if error not in (NO_WORKER, NO_PLACE) or self._ends_wait(identifier, task):
                task.update(status=FAILED, error=error, updated_at=now)
                self._drop_job(task)
                changed = True
        if changed:
            # A store that is full or cannot be written must not fail the read that noticed the
            # expiry; the next look ends it again.
            with contextlib.suppress(OSError, ValueError):
                self.save(state)

    def _ends_wait(self, identifier: str, task: dict[str, Any]) -> bool:
        """Whether a job that waited too long is ended here; False when its worker has it after all."""
        if STARTED_AT in task:
            return True  # a node has the job; it asks before each start
        if fcntl is None:
            return True  # no worker runs on Windows, so none can have it
        with contextlib.suppress(OSError), contextlib.ExitStack() as stack:
            flags = os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW
            directory = os.open(self.state_dir / SPOOL_DIR, flags)
            stack.callback(os.close, directory)
            return self.end_job(directory, identifier)
        return False  # the next look tries again

    @staticmethod
    def end_job(directory: int, identifier: str) -> bool:
        """Take a job away from its worker, so that its task can be ended without it.

        The worker takes the job out of the spool before it begins, and this renames it there: only
        one of them finds it. What was ended says so until no worker can begin it any more.

        Args:
            directory: The open spool folder.
            identifier: The task id.

        Returns:
            bool: True when no worker begins the job; False when one has taken it.

        Raises:
            OSError: When that is not decided, or not safe on the disk; nothing may be reported yet.
        """
        try:
            os.rename(
                identifier + JOB, identifier + ENDED, src_dir_fd=directory, dst_dir_fd=directory
            )
        except FileNotFoundError:
            try:
                os.stat(identifier + ENDED, dir_fd=directory, follow_symlinks=False)
            except FileNotFoundError:
                return False
        os.fsync(directory)
        return True

    @staticmethod
    def _open(task: object) -> bool:
        """Whether a stored task has not ended."""
        return isinstance(task, dict) and task.get("status") in (PENDING, RUNNING)

    @contextlib.contextmanager
    def _starts(self, *, wait: float) -> Iterator[bool]:
        """Hold the lock under which a job's start and every task's end are decided and stored.

        Args:
            wait: How many seconds to wait for it; the answer is False when another process holds it
                still, or, without a wait, when the folder cannot be opened now. A thread that has
                the lock gets it again.

        Raises:
            OSError: When the folder cannot be opened now and the caller waits for the lock.
        """
        if self._has_turn():
            yield True
            return
        with contextlib.ExitStack() as stack:
            held = True
            try:
                lock = self._open_lock()
            except (FileNotFoundError, NotADirectoryError):
                pass  # no store and no spool: there is nobody to agree with
            except OSError:
                if wait:
                    raise
                held = False
            else:
                stack.callback(os.close, lock)
                end = time.monotonic() + wait
                held = self._lock(lock, wait)
                if held:
                    stack.callback(self._unlock, lock)
                    held = self._claim_shared(stack, end)
            self._turn.held = held
            stack.callback(setattr, self._turn, "held", False)
            stack.callback(setattr, self._turn, "claim", None)
            yield held

    def _open_lock(self) -> int:
        """Open what `_lock` locks: the store folder itself, or on Windows a file in it.

        A link in that file's place is refused: two processes could follow it to two files, or to a
        missing folder, which must not look like a missing store.

        Raises:
            OSError: It cannot be opened now; `FileNotFoundError` when there is no such folder.
        """
        folder = self.store_dir()
        if fcntl is None:
            folder.stat()
            path = folder / LOCK_FILE
            try:
                lock = os.open(path, os.O_RDWR | os.O_CREAT | getattr(os, "O_NOFOLLOW", 0), 0o600)
            except FileNotFoundError as error:
                raise OSError(errno.ELOOP, "the cloud store's lock leads nowhere") from error
            try:
                # Windows follows a link in `open`; what the name itself is shows it.
                there = path.lstat()
                if stat.S_ISREG(there.st_mode) and os.path.samestat(there, os.fstat(lock)):
                    return lock
                raise OSError(errno.ELOOP, "the cloud store's lock is no file of its own")
            except OSError:
                os.close(lock)
                raise
        return os.open(folder, os.O_RDONLY | getattr(os, "O_DIRECTORY", 0))

    @classmethod
    def _lock(cls, lock: int, wait: float) -> bool:
        """Lock what `_open_lock` opened; False when that fails for longer than `wait` seconds.

        Raises:
            OSError: It cannot be locked, for a caller that waits without an end.
        """
        if wait == math.inf and fcntl is not None:
            fcntl.flock(lock, fcntl.LOCK_EX)
            return True
        end = time.monotonic() + wait
        while True:
            try:
                cls._try_lock(lock)
            except OSError as error:  # held by another process, or no lock to be had now (ENOLCK)
                if wait == math.inf and error.errno != errno.EACCES:  # Windows: EACCES is "held"
                    raise
                if time.monotonic() >= end:
                    return False
                time.sleep(STORE_RETRY_S)
            else:
                return True

    @staticmethod
    def _try_lock(lock: int) -> None:
        """Take the lock without a wait; the system frees it when the process dies.

        `config.file_lock` does the same, but this module runs alone in the gate image.

        Raises:
            OSError: It is held, or cannot be had now.
        """
        if fcntl is not None:
            fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
            return
        msvcrt: Any = importlib.import_module("msvcrt")
        msvcrt.locking(lock, msvcrt.LK_NBLCK, 1)  # `LK_LOCK` gives up after ten seconds

    @staticmethod
    def _unlock(lock: int) -> None:
        """Free the lock where closing the file may free it only later (Windows)."""
        if fcntl is None:
            msvcrt: Any = importlib.import_module("msvcrt")
            with contextlib.suppress(OSError):
                msvcrt.locking(lock, msvcrt.LK_UNLCK, 1)

    def _claim_shared(self, stack: contextlib.ExitStack, end: float) -> bool:
        """Claim a store that a Windows host shares, and clear what an earlier turn left in it.

        False when the store cannot be had by `end`. A store that is not shared needs no claim: the
        lock proves that every earlier writer is done, so what cannot be removed there does no harm.
        """
        folder = self.store_dir()
        if not os.path.lexists(folder / LOCK_FILE):
            self._clear_new_states(folder)
            return True
        mine = self._claim(folder / CLAIM_FILE, end)
        if mine is None:
            return False
        self._turn.claim = mine
        stack.callback(self._drop_claim, folder / CLAIM_FILE, mine)
        while not self._clear_new_states(folder):
            if time.monotonic() >= end:
                return False  # a writer that stood still could still put it in place
            time.sleep(STORE_RETRY_S)
        self._clear_old_rights(folder)
        return True

    @staticmethod
    def _clear_new_states(folder: Path) -> bool:
        """Remove the new state files of earlier writers, dead or slow; False when one may be left."""
        try:
            left = [path for path in folder.iterdir() if NEW_STATE_RE.fullmatch(path.name)]
            for path in left:
                path.unlink(missing_ok=True)
        except OSError:
            return False
        return True

    @staticmethod
    def _clear_old_rights(folder: Path) -> None:
        """Remove the rights (`_sole_right`) and clock probes that dead processes left."""
        with contextlib.suppress(OSError):
            now = (folder / CLAIM_FILE).stat().st_mtime  # just made, by the clock of the disk
            left = [(path, path.stat().st_mtime) for path in folder.glob(f"{CLAIM_FILE}.*")]
            for path in (path for path, made in left if now - made > CLAIM_STALE_S):
                path.unlink(missing_ok=True)

    @staticmethod
    def _side() -> bytes:
        """The system whose lock this process takes."""
        return b"windows" if fcntl is None else b"linux"

    @classmethod
    def _new_claim(cls, claim: Path) -> bytes | None:
        """Create a claim that no other one equals; None when there is one already."""
        mine = cls._side() + b" " + secrets.token_hex(16).encode()
        try:
            if fcntl is None:
                # A process that dies between creating a file and writing it leaves an empty one,
                # which looks like a claim that the other side writes just now: link a written one.
                made = claim.with_name(f"{CLAIM_FILE}.{secrets.token_hex(8)}.new")
                cls._write_new(made, mine)
                try:
                    os.link(made, claim)
                    return mine
                except (FileExistsError, PermissionError):
                    raise
                except OSError:
                    pass  # a disk without hard links: write it in its place, as the other side does
                finally:
                    cls._unlink_claim(made)
            cls._write_new(claim, mine)
        except (FileExistsError, PermissionError):  # Windows: a file being removed
            return None
        return mine

    @staticmethod
    def _write_new(path: Path, data: bytes) -> None:
        descriptor = os.open(path, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600)
        with os.fdopen(descriptor, "wb") as handle:
            handle.write(data)

    @classmethod
    def _claim(cls, claim: Path, end: float) -> bytes | None:
        """Create the claim file that the other system sees; None when it cannot be had by `end`.

        Called with this side's lock held, so a claim of this side was left by a dead process.

        Raises:
            OSError: The store cannot be written.
        """
        while (mine := cls._new_claim(claim)) is None:
            if cls._remove_dead_claim(claim):
                continue
            if time.monotonic() >= end:
                return None
            time.sleep(STORE_RETRY_S)
        return mine

    @classmethod
    def _read_claim(cls, claim: Path) -> tuple[bytes, float] | None:
        """What a claim says and when it was written; None when it cannot be read now."""
        try:
            return cls.read_file(claim, CLAIM_LIMIT), claim.stat().st_mtime
        except (OSError, ValueError):
            return None

    @classmethod
    def _remove_dead_claim(cls, claim: Path) -> bool:
        """Remove a claim of this side, or an old one of the other; True when it is gone.

        Both sides may find the same claim dead at once, and one of them may be slow: only the one
        with the right to that very claim removes it, so nobody removes the claim that follows it.
        """
        found = cls._read_claim(claim)
        if found is None:
            return False
        said, written = found
        # Of this side: our lock proves its process dead. An empty one is not written yet.
        ours = said.split(b" ")[0] == cls._side()
        if not ours and cls._store_time(claim) - written <= CLAIM_STALE_S:
            return False
        with cls._sole_right(claim, said) as granted:
            # Read again with its time: two claims that are not written yet say the same, nothing.
            return granted and cls._read_claim(claim) == found and cls._unlink_claim(claim)

    @staticmethod
    def _store_time(claim: Path) -> float:
        """The time by the clock that dates the store's files: the two sides' own may differ."""
        probe = claim.with_name(f"{claim.name}.{secrets.token_hex(8)}.now")
        try:
            descriptor = os.open(probe, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600)
            try:
                return os.fstat(descriptor).st_mtime
            finally:
                os.close(descriptor)
                probe.unlink(missing_ok=True)
        except OSError:
            return time.time()

    @classmethod
    @contextlib.contextmanager
    def _sole_right(cls, claim: Path, said: bytes) -> Iterator[bool]:
        """Whether `claim` says `said` still, and nobody else is to remove it inside this block.

        The right is a file named after the claim's text, itself a claim: one that a dead process
        left is removed under the right to that one. A turn's text never comes again, so a process
        that comes late finds another text and leaves the claim alone. One that stands still in here
        until its right is too old may remove a later claim; `_write` is safe from that too.
        """
        right = claim.with_name(f"{CLAIM_FILE}.{hashlib.sha256(said).hexdigest()[:16]}")
        mine = cls._new_claim(right)
        if mine is None and cls._remove_dead_claim(right):
            mine = cls._new_claim(right)
        if mine is None:
            yield False
            return
        try:
            found = cls._read_claim(claim)
            yield found is not None and found[0] == said
        finally:
            cls._unlink_claim(right)

    @classmethod
    def _drop_claim(cls, claim: Path, mine: bytes) -> None:
        """Remove this turn's claim; one that the other side took over is no longer ours."""
        with cls._sole_right(claim, mine) as granted:
            if granted:
                cls._unlink_claim(claim)

    @staticmethod
    def _unlink_claim(claim: Path) -> bool:
        """Remove a file; Windows refuses while the other side reads it, so try a few times."""
        for _ in range(50):
            try:
                claim.unlink(missing_ok=True)
            except PermissionError:
                time.sleep(STORE_RETRY_S)
            else:
                return True
        return False

    def _has_turn(self) -> bool:
        """Whether this thread holds the lock of `_starts`."""
        return getattr(self._turn, "held", False)

    def _overdue(self, identifier: str, task: dict[str, Any], now: float) -> str | None:
        """Why an open task has to end now, None while it may go on: the one rule for its limits.

        A job waits until its unit is known to be up; then its hour begins. A start that is only
        claimed may have no unit: such a job still waits, and the claim keeps the end of its day
        off for an hour at most, since the unit may be up without the runner having said so.

        Raises:
            OSError: When it cannot be told now whether the job is in the spool or when it started.
        """
        if task.get("paused_at") is not None:
            return None
        if task["status"] != RUNNING:
            return NOT_TAKEN if self._ran(task, now) >= JOB_LIMIT_S else None
        # The spool first: a job leaves it only when its worker takes it, and its hour begins.
        # One that was ended there and is not reported yet did not begin either.
        spool = self.state_dir / SPOOL_DIR
        spooled = any(self._is_file(spool / (identifier + suffix)) for suffix in (JOB, ENDED))
        start, before, up = self._start_of(identifier, task)
        known = start >= float(task["created_at"])
        ran = self._ran(task, now, start, before) if known else self._ran(task, now)
        if spooled or task.get(START_CLAIMED):
            claimed = known and ran < JOB_LIMIT_S
            if claimed or self._ran(task, now) < WAIT_LIMIT_S:
                return None
            return NO_WORKER if up else NO_PLACE
        if ran < JOB_LIMIT_S:
            return None
        return "The node job did not finish in time." if known else NO_START

    @staticmethod
    def _ran(
        task: dict[str, Any], now: float, since: float | None = None, before: float = 0.0
    ) -> float:
        """The seconds a task's clock has run since a time, by default since the task came.

        `before` is how long the clock had stood until then.
        """
        since = float(task["created_at"]) if since is None else since
        return now - since - max(0.0, float(task.get("paused_s", 0.0)) - before)

    def _start_of(self, identifier: str, task: dict[str, Any]) -> tuple[float, float, bool]:
        """When the runner started the task's job, how long its clock stood before, and if it is up.

        The first two are 0 when the runner did not say; the third is whether the job's unit was seen.

        Raises:
            OSError: When it cannot be told now what the runner said.
        """
        if STARTED_AT in task:
            up = not task.get(START_CLAIMED)
            return float(task[STARTED_AT]), float(task["paused_before_s"]), up
        try:
            raw = self.read_file(self.state_dir / SPOOL_DIR / (identifier + SEEN), START_LIMIT)
            words = raw.decode("ascii").split()
            begun, paused = (float(word) for word in words[:2])
        except (FileNotFoundError, NotADirectoryError, ValueError):
            return 0.0, 0.0, False
        if not (math.isfinite(begun) and math.isfinite(paused)):
            return 0.0, 0.0, False
        return begun, paused, words[2:] == [UNIT_UP]

    def job_task(self, identifier: str) -> dict[str, Any] | None:
        """The task of a spooled job, for the runner; None when this machine does not keep it.

        Raises:
            OSError: The store cannot be read.
            ValueError: The store is not usable.
        """
        task = self.load()["tasks"].get(identifier)
        return task if isinstance(task, dict) else None

    def claim_start(self, directory: int, identifier: str, came: float) -> bool:
        """Note that a waiting job starts now, unless its task has ended or has to end now.

        For an hour the end of its wait cannot end the task; its own hour begins with `note_start`.

        Args:
            directory: The open spool folder.
            identifier: The task id.
            came: When the job came, for a task that this machine does not keep.

        Raises:
            OSError: The store cannot be read, or the start cannot be noted.
            ValueError: The store is not usable.
        """
        with self._starts(wait=math.inf):
            task, now = self.job_task(identifier), self.clock()
            if task is None:
                may = now - came < WAIT_LIMIT_S
            else:
                may = self._open(task) and self._overdue(identifier, task, now) is None
            if may:
                self._write_start(directory, identifier, now, task)
            return may

    def note_start(self, directory: int, identifier: str) -> None:
        """Note that a job's unit is up: its hour begins now. The claim stands when that fails.

        The first note of a start stands: a unit that stays up and does not take its job has one hour.
        For a task that another machine keeps, the note only says that the unit was seen: that machine
        counts the hour.
        """
        with contextlib.suppress(OSError, ValueError), self._starts(wait=math.inf):
            if not self._start_of(identifier, {})[2]:
                task = self.job_task(identifier)
                self._write_start(directory, identifier, self.clock(), task, up=True)

    def hour_is_over(self, identifier: str) -> bool:
        """Whether a job's unit was seen on this machine and its hour has passed since.

        Raises:
            OSError: The store cannot be read.
            ValueError: The store is not usable.
        """
        start, before, _ = self._start_of(identifier, {})
        if not self.unit_seen(identifier):
            return False
        task = self.job_task(identifier) or {}
        ran = self._ran(task, self.clock(), start, before)
        return task.get("paused_at") is None and ran >= JOB_LIMIT_S

    def unit_seen(self, identifier: str) -> bool:
        """Whether the unit of a job was seen up on this machine since its last start.

        Raises:
            OSError: When that cannot be told now.
        """
        return self._start_of(identifier, {})[2]

    def start_noted(self, identifier: str) -> bool:
        """Whether a job's start is claimed or noted on this machine.

        Raises:
            OSError: When that cannot be told now.
        """
        return self._start_of(identifier, {})[0] > 0

    def forget_start(self, directory: int, identifier: str) -> None:
        """Take back the claim of a start that did not happen: the job waits again."""
        with contextlib.suppress(OSError), self._starts(wait=math.inf):
            self._write_private_text(directory, identifier + SEEN, "")

    @classmethod
    def _write_start(
        cls,
        directory: int,
        identifier: str,
        now: float,
        task: dict[str, Any] | None,
        *,
        up: bool = False,
    ) -> None:
        """Write the start into the task's marker, with the time its clock stood until then."""
        paused = float(task.get("paused_s", 0.0)) if task else 0.0
        if task and task.get("paused_at") is not None:
            paused += max(0.0, now - float(task["paused_at"]))
        cls._write_private_text(
            directory, identifier + SEEN, f"{now!r} {paused!r}" + f" {UNIT_UP}" * up
        )

    @staticmethod
    def _write_private_text(directory: int, name: str, text: str) -> None:
        """Publish an owner-only file in one step after a successful write."""
        temp = f".{secrets.token_hex(16)}.tmp"
        flags = os.O_CREAT | os.O_EXCL | os.O_WRONLY | os.O_NOFOLLOW
        descriptor = os.open(temp, flags, 0o600, dir_fd=directory)
        try:
            with os.fdopen(descriptor, "w", encoding="utf-8") as handle:
                handle.write(text)
            os.replace(temp, name, src_dir_fd=directory, dst_dir_fd=directory)
        except OSError:
            with contextlib.suppress(OSError):
                os.unlink(temp, dir_fd=directory)
            raise

    async def dispatch(self, user: str, identifier: str, place: Place, launch: Launch) -> bool:
        """Place each pending attempt independently, returning whether any was taken."""
        state = self.load()
        task = self.owned(user, state, identifier)
        if task is None:
            return False
        siblings = self.sibling_jobs(state, task)
        if not siblings:
            return await self.dispatch_job(user, identifier, place, launch)
        return any(
            await asyncio.gather(
                *(self.dispatch_job(user, job["id"], place, launch) for job in [task, *siblings])
            )
        )

    async def dispatch_job(self, user: str, identifier: str, place: Place, launch: Launch) -> bool:
        """Place one pending job; False leaves it failed or preserves an existing result.

        Args:
            user: The task's owner.
            identifier: The task id `create` returned.
            place: Names the machine that runs it (None when it cannot run now).
            launch: Hands that machine the job document; True when it was kept.
        """
        state = self.load()
        self.expire(state)
        task = self.owned(user, state, identifier)
        if task is None or task["status"] != PENDING:
            return False
        environment = state["environments"].get(task["environment_id"])
        node = await place(user) if environment else None
        # No await inside `changing`: what was stored while `place` or `launch` ran stands.
        with self.changing() as state:
            job = self._job_for(user, identifier, state, node)
        if job is None or node is None:
            return False
        accepted = await launch(node, job)
        self.settle(user, identifier, RUNNING if accepted else FAILED)
        return accepted

    def _job_for(
        self, user: str, identifier: str, state: dict[str, Any], node: str | None
    ) -> dict[str, Any] | None:
        """Mark a pending task as running on `node`; its job document, or None when it does not run.

        Args:
            user: The task's owner.
            identifier: The task id.
            state: What `changing` gave; it is saved here.
            node: The machine that runs it; None when none can.
        """
        self.expire(state)
        task = self.owned(user, state, identifier)
        if task is None or task["status"] != PENDING:
            return None
        environment = state["environments"].get(task["environment_id"])
        if not environment:
            return None
        secret = task.get("secret")
        if not (node and secret and isinstance(node, str) and ID_RE.fullmatch(node)):
            self._settle(state, task, FAILED)
            return None
        job = {
            "task_id": identifier,
            "repo_url": environment["repo_url"],
            "branch": task["branch"],
            "setup_script": environment["setup_script"],
            "prompt": task["prompt"],
            "report_secret": secret,
        }
        if MODEL_TOKEN in task:
            job[MODEL_TOKEN] = task.pop(MODEL_TOKEN)
        if STARTING_DIFF in task:
            job[STARTING_DIFF] = task.pop(STARTING_DIFF)
            if len(json.dumps(job).encode()) > JOB_BODY_LIMIT:
                self._settle(state, task, FAILED)
                return None
        # Running before the hand-over, so a fast node's report is not refused as "not running".
        now = self.clock()
        task.update(
            status=RUNNING,
            node_id=node,
            updated_at=now,
            last_up_at=now,
            paused_at=None,
            paused_s=0.0,
        )
        self.save(state)
        return job

    def settle(self, user: str, identifier: str, status: str) -> None:
        """After the hand-over: drop the secret, and fail the task when the node refused it.

        A node that was told that the task's hour begins has the job, whatever its answer says here:
        its worker may be running it.
        """
        with self.changing() as state:
            task = self.owned(user, state, identifier)
            if task is not None and self._open(
                task
            ):  # how one ended stands, with all that was stored with it
                self._settle(state, task, status)

    def _settle(self, state: dict[str, Any], task: dict[str, Any], status: str) -> None:
        """`settle` for an open task of the state that `changing` gave."""
        self._drop_job(task)
        begun = STARTED_AT in task and not task.get(START_CLAIMED)
        if status == FAILED and not begun and not self._may_have_result(task["id"]):
            task.update(status=FAILED, error=NOT_TAKEN, updated_at=self.clock())
        self.save(state)

    @staticmethod
    def _drop_job(task: dict[str, Any]) -> None:
        """Forget what only the job's hand-over needs."""
        task["secret"] = None
        task.pop(STARTING_DIFF, None)
        task.pop(MODEL_TOKEN, None)

    def report(
        self, node_id: str, identifier: str, secret: str, document: object
    ) -> tuple[int, dict[str, Any]]:
        """A node's result for a task: accepted once, from the placed node, with the task's secret."""
        if not (
            isinstance(node_id, str)
            and isinstance(secret, str)
            and len(secret) <= SECRET_MAX
            and isinstance(identifier, str)
            and ID_RE.fullmatch(identifier)
        ):
            return self.not_found("report")
        try:
            with self.changing() as state:
                return self._take_report(state, node_id, identifier, secret, document)
        except (OSError, ValueError):
            pass
        return HTTP_UNAVAILABLE, {
            "error": {"message": "Cloud tasks are unavailable.", "code": "unavailable"}
        }

    def _take_report(
        self, state: dict[str, Any], node_id: str, identifier: str, secret: str, document: object
    ) -> tuple[int, dict[str, Any]]:
        """`report`, for the state that `changing` gave."""
        candidate = state["tasks"].get(identifier)
        if (
            isinstance(candidate, dict)
            and candidate.get("status") == RUNNING
            and candidate.get("node_id") == node_id
            and candidate.get("paused_at") is not None
            and hmac.compare_digest(candidate["report_digest"], digest(secret))
        ):
            self._update_pause(candidate, False, self.clock())
        self.expire(state)
        task = state["tasks"].get(identifier)
        if (
            not isinstance(task, dict)
            or task["node_id"] != node_id
            or not hmac.compare_digest(task["report_digest"], digest(secret))
        ):
            return self.not_found("report")
        if task["status"] != RUNNING:
            return self.not_running()
        if isinstance(document, dict) and document.get("status") in (STARTING, STARTED):
            return self.accept_start(state, task, claim=document["status"] == STARTING)
        return self.accept_report(state, task, document)

    @classmethod
    def not_running(cls) -> tuple[int, dict[str, Any]]:
        """The 409 for a task that has ended."""
        return HTTP_CONFLICT, {
            "error": {"message": "The task is not running.", "code": "not_running"}
        }

    def accept_start(
        self, state: dict[str, Any], task: dict[str, Any], *, claim: bool
    ) -> tuple[int, dict[str, Any]]:
        """Let a placed node start a job it still holds, or note that the job's unit is up.

        The task's hour begins with the first note after a claim, and a yes says that it is not over.
        A node that asks again has not started the job: its last claim no longer keeps the end of the
        day off.
        """
        now, claimed = self.clock(), bool(task.get(START_CLAIMED))
        if claim and claimed and self._ran(task, now) >= WAIT_LIMIT_S:
            return self.not_running()
        try:
            if self._overdue(task["id"], task, now) is not None:
                return self.not_running()
        except OSError:
            return HTTP_UNAVAILABLE, {
                "error": {"message": "Cloud tasks are unavailable.", "code": "unavailable"}
            }
        if not claim and not claimed and STARTED_AT in task:
            return HTTP_OK, {"ok": True}  # said twice: the hour has begun
        paused = float(task.get("paused_s", 0.0))
        task.update({STARTED_AT: now, "paused_before_s": paused, START_CLAIMED: claim})
        try:
            self.save(state)
        except (OSError, ValueError):
            return HTTP_UNAVAILABLE, {
                "error": {"message": "Cloud tasks are unavailable.", "code": "unavailable"}
            }
        return HTTP_OK, {"ok": True}

    def accept_report(
        self, state: dict[str, Any], task: dict[str, Any], document: object
    ) -> tuple[int, dict[str, Any]]:
        """Store a placed node's checked result and queue its completion notice."""
        checked = self.check_report(document)
        if checked is None:
            return self.bad("The report is malformed or too large.")
        status, turns, diff, error = checked
        now = self.clock()
        task.update(status=status, turns=turns, diff=diff, error=error, updated_at=now)
        self._drop_job(task)
        try:
            if not self.fit(task["user"], state, task["id"]):
                self._compact_report(state, task, diff)
            self.save(state)
        except (OSError, ValueError):
            return HTTP_UNAVAILABLE, {
                "error": {"message": "Cloud tasks are unavailable.", "code": "unavailable"}
            }
        self.record_notice(task, now)
        return HTTP_OK, {"ok": True}

    def _compact_report(self, state: dict[str, Any], task: dict[str, Any], diff: str) -> None:
        """Keep the original outcome and put an out-of-quota diff in the primary's writable store."""
        folder = self.store_dir() / DIFFS_DIR
        name = task["id"] + DIFF_SUFFIX
        note = "The result is larger than your cloud task storage limit."
        if diff:
            kept = (folder / name).relative_to(self.state_dir)
            note += f" The primary keeps the diff for {KEEP_DAYS} days in its gate state folder, as {kept}."
        # What the worker said went wrong stays first; its words stay too where they fit.
        task.update(diff="", error=" ".join(part for part in (task["error"], note) if part))
        if not self.fit(task["user"], state, task["id"]):
            task["turns"] = []
            if not self.fit(task["user"], state, task["id"]):
                raise ValueError(note)
        if diff:
            self._keep_report_diff(folder, name, diff)

    @classmethod
    def _keep_report_diff(cls, folder: Path, name: str, diff: str) -> None:
        """Keep a diff in a private directory without following directory or file links."""
        folder.mkdir(mode=0o700, exist_ok=True)
        directory = os.open(folder, os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW)
        try:
            info = os.fstat(directory)
            if info.st_uid != os.geteuid() or info.st_mode & (stat.S_IRWXG | stat.S_IRWXO):
                raise PermissionError("The cloud diff directory must be private.")
            cls._write_private_text(directory, name, diff)
        finally:
            os.close(directory)

    def load_notices(self) -> dict[str, Any]:
        """Read the bounded notice outbox; absent or unreadable starts fresh without failing a report."""
        try:
            doc = self.read_document(self.store_dir() / NOTICES_FILE, NOTICES_LIMIT)
        except (OSError, ValueError):
            return {"seq": 0, "items": []}
        seq = doc.get("seq") if isinstance(doc, dict) else None
        items = doc.get("items") if isinstance(doc, dict) else None
        if (
            not isinstance(seq, int)
            or isinstance(seq, bool)
            or seq < 0
            or not isinstance(items, list)
        ):
            return {"seq": 0, "items": []}
        return {"seq": seq, "items": [item for item in items if isinstance(item, dict)]}

    def record_notice(self, task: dict[str, Any], now: float) -> None:
        """Append one bounded completion notice for `ragon web` and the messenger bridges (S24)."""
        with contextlib.suppress(OSError, ValueError):
            path = self.store_dir() / NOTICES_FILE
            if path.is_symlink():
                return
            outbox = self.load_notices()
            seq = int(outbox["seq"]) + 1
            items = list(outbox["items"])
            items.append(
                {
                    "id": seq,
                    "task_id": str(task["id"]),
                    "node_id": str(task.get("node_id") or ""),
                    "status": str(task["status"]),
                    "environment_label": str(task.get("environment_label") or ""),
                    "title": str(task.get("title") or ""),
                    "at": now,
                }
            )
            trimmed = items[-NOTICES_MAX:]
            temp = path.with_name(f"{NOTICES_FILE}.{secrets.token_hex(4)}")
            fd = os.open(temp, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600)
            try:
                with os.fdopen(fd, "wb") as handle:
                    handle.write(json.dumps({"seq": seq, "items": trimmed}).encode())
                if not path.is_symlink():
                    temp.replace(path)
            finally:
                temp.unlink(missing_ok=True)

    def report_call(self, caller: str, body: bytes) -> tuple[int, dict[str, Any]]:
        """A node's signed report call: `{"task_id", "secret", "report"}`; `caller` is verified."""
        try:
            document = json.loads(body)
        except (ValueError, RecursionError):
            return self.bad("The body is not JSON.")
        if not isinstance(document, dict) or set(document) != {"task_id", "secret", "report"}:
            return self.bad("Bad report call.")
        return self.report(caller, document["task_id"], document["secret"], document["report"])

    def take_local_reports(self, own: set[str]) -> int:
        """Takes the results this machine's own runner left; returns how many were stored.

        Args:
            own: The ids this machine's tasks were placed under (`LOCAL_NODE` before a pairing).

        A result stays for the next pass while it cannot be read or the store cannot take it; a
        settled, malformed or unknown one is dropped, as a node drops one its primary refuses.
        """
        try:
            folder = self.store_dir() / LOCAL_REPORTS_DIR
            paths = sorted(path for path in folder.glob("*.json"))
        except OSError:
            return 0
        stored = 0
        for path in paths:
            status = self._take_local_report(path, own)
            if status == HTTP_UNAVAILABLE:
                continue
            stored += status == HTTP_OK
            with contextlib.suppress(OSError):
                path.unlink()
        return stored

    def _take_local_report(self, path: Path, own: set[str]) -> int:
        """The store's answer to one left result, under whichever of this machine's ids fits."""
        try:
            left = self.read_document(path, REPORT_BODY_LIMIT)
        except OSError:
            return HTTP_UNAVAILABLE
        except ValueError:
            return HTTP_BAD
        if not isinstance(left, dict) or not {"task_id", "secret", "report"} <= left.keys():
            return HTTP_BAD
        status = HTTP_NOT_FOUND
        for node_id in sorted(own):
            status, _ = self.report(node_id, left["task_id"], left["secret"], left["report"])
            if status != HTTP_NOT_FOUND:
                break
        return status

    @classmethod
    def job_ok(cls, job: object) -> bool:
        """True for a well formed job with the required keys and optional starting diff."""
        if not isinstance(job, dict) or job.keys() - OPTIONAL_JOB_KEYS != JOB_KEYS:
            return False
        patch = job.get(STARTING_DIFF)
        if STARTING_DIFF in job and (
            not isinstance(patch, str) or not patch or not bounded_text(patch, STARTING_DIFF_LIMIT)
        ):
            return False
        if MODEL_TOKEN in job and not model_token_ok(job[MODEL_TOKEN]):
            return False
        secret, setup, prompt = job["report_secret"], job["setup_script"], job["prompt"]
        branch = job["branch"]
        return (
            isinstance(job["task_id"], str)
            and bool(ID_RE.fullmatch(job["task_id"]))
            and repo_url_ok(job["repo_url"])
            and isinstance(branch, str)
            and bool(BRANCH_RE.fullmatch(branch))
            and PARENT not in branch
            and isinstance(prompt, str)
            and bool(prompt)
            and bounded_text(prompt, PROMPT_LIMIT)
            and isinstance(setup, str)
            and len(setup) <= SETUP_LIMIT
            and isinstance(secret, str)
            and SECRET_MIN <= len(secret) <= SECRET_MAX
        )

    def spool(self, job: object) -> bool:
        """Keeps a job for this machine's own runner to pick up.

        The job is one private file (0600) in a private folder of the gate's state; a task id that
        is already there, a full spool, a folder that is not this user's own real directory, and a
        malformed job all refuse (False), and nothing is written.
        """
        if not self.enabled() or not self.job_ok(job):
            return False
        assert isinstance(job, dict)
        folder = self.state_dir / SPOOL_DIR
        try:
            import fcntl

            folder.mkdir(mode=0o700, exist_ok=True)
            directory = os.open(folder, os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW)
            with contextlib.ExitStack() as stack:
                stack.callback(os.close, directory)
                info = os.fstat(directory)
                if info.st_uid != os.geteuid() or info.st_mode & (stat.S_IRWXG | stat.S_IRWXO):
                    return False
                fcntl.flock(directory, fcntl.LOCK_EX | fcntl.LOCK_NB)
                if not self._store(directory, job):
                    return False
        except (ImportError, OSError):
            return False
        return True

    def _store(self, directory: int, job: dict[str, Any]) -> bool:
        """Marks the id, then publishes the job; a failed publication takes its marker back."""
        if not self._room(directory) or not self._mark_spooled(directory, job["task_id"]):
            return False
        try:
            self._publish_job(directory, job)
        except OSError:
            # nothing was spooled: the marker must not turn the honest retry away
            with contextlib.suppress(OSError):
                os.unlink(job["task_id"] + SEEN, dir_fd=directory)
            raise
        return True

    def _room(self, directory: int) -> bool:
        """Drops markers of ended tasks by their age; True when the spool and marker counts have room.

        The runner removes a job file when it takes it, so markers (not files) are what tell a
        replayed signed call from a first one; they count apart from the jobs waiting. The marker
        of an open task stays, however old: it says when the job started.
        """
        now, jobs, markers = self.clock(), 0, 0
        tasks: dict[str, Any] | None = None
        with contextlib.suppress(OSError, ValueError):
            tasks = self.load()["tasks"]
        with os.scandir(directory) as entries:
            for entry in islice(entries, 2 * (SEEN_MAX + SPOOL_MAX) + 1):
                if entry.name.endswith(ENDED):
                    continue
                if not entry.name.endswith(SEEN):
                    jobs += 1
                elif (
                    tasks is None
                    or self._open(tasks.get(entry.name.removesuffix(SEEN)))
                    or not self._expired(directory, entry, now)
                ):
                    markers += 1
        return jobs < SPOOL_MAX and markers < SEEN_MAX

    @staticmethod
    def _expired(directory: int, entry: os.DirEntry[str], now: float) -> bool:
        """Removes a marker older than a task can live; True when it is gone.

        A marker that says when the job started counts longer: the task's clock may have stood.
        """
        try:
            info = entry.stat(follow_symlinks=False)
            if now - info.st_mtime <= (WAIT_LIMIT_S if info.st_size else JOB_LIMIT_S):
                return False
            os.unlink(entry.name, dir_fd=directory)
        except OSError:
            return False
        return True

    @staticmethod
    def _mark_spooled(directory: int, task_id: str) -> bool:
        """Records that a task id was spooled; False on a repeat (or a marker that cannot be made)."""
        flags = os.O_CREAT | os.O_EXCL | os.O_WRONLY | os.O_NOFOLLOW
        try:
            os.close(os.open(task_id + SEEN, flags, 0o600, dir_fd=directory))
        except OSError:
            return False
        return True

    @staticmethod
    def _publish_job(directory: int, job: dict[str, Any]) -> None:
        final = job["task_id"] + ".json"
        temp = f".{secrets.token_hex(16)}.tmp"
        flags = os.O_CREAT | os.O_EXCL | os.O_WRONLY | os.O_NOFOLLOW
        fd = os.open(temp, flags, 0o600, dir_fd=directory)
        try:
            with os.fdopen(fd, "w", encoding="utf-8") as handle:
                json.dump(job, handle)
            os.link(temp, final, src_dir_fd=directory, dst_dir_fd=directory, follow_symlinks=False)
        finally:
            # A failed cleanup cannot undo a successful link or turn a published job into a refusal.
            with contextlib.suppress(OSError):
                os.unlink(temp, dir_fd=directory)

    @classmethod
    def check_report(
        cls, document: object
    ) -> tuple[str, list[dict[str, str]], str, str | None] | None:
        """The parts of a report when it is well formed and within the caps; None otherwise."""
        if not isinstance(document, dict) or document.get("status") not in FINAL:
            return None
        turns, diff, error = (
            document.get("turns", []),
            document.get("diff", ""),
            document.get("error"),
        )
        if (
            not isinstance(turns, list)
            or len(turns) > TURNS_MAX
            or not isinstance(diff, str)
            or not bounded_text(diff, DIFF_LIMIT)
        ):
            return None
        if error is not None and (not isinstance(error, str) or len(error) > 4096):  # noqa: PLR2004
            return None
        clean = []
        for turn in turns:
            ok = (
                isinstance(turn, dict)
                and turn.get("role") in ("user", "assistant")
                and isinstance(turn.get("text"), str)
            )
            if not ok or not bounded_text(turn["text"], TURN_LIMIT):
                return None
            clean.append({"role": turn["role"], "text": turn["text"]})
        if document["status"] == FAILED and not error:
            error = "The node job failed."
        return document["status"], clean, diff, error
