"""Spool consumer and durable report delivery for cloud tasks (§7.5, S24, S25).

Cloud tasks run on the primary: its gate writes one private JSON document per task into
`<state_dir>/cloud-jobs/`. A node takes no new task, but finishes and reports the ones it held. This
consumer runs on the host outside the gate container:

* it picks up each spooled job and starts it as an existing Admin mode job unit (`AdminJobs.start`,
  `ragon-admin-job@<id>.service` on Linux and `NativeJobUnits` on macOS and Windows), with
  `report_secret` stored only in the unit's private secrets file. A job over the cap on agent runs
  waits in the spool for its place in the one queue of this machine (`node/agent_runs/`). The gate
  that keeps the task decides whether it still starts: on a node that is the primary's;
* inside the unit, `run_unit_job` runs `NodeJob` in its isolated task space and persists the signed
  report envelope to `<state_dir>/cloud-reports/<task_id>.json` (mode 0600) before attempting
  delivery to the primary; on the primary itself, delivery leaves the envelope in the gate's store
  folder, where the gate takes it (the gate is the only writer of the task store);
* if the primary is down or unreachable, the finished report waits on the node in `cloud-reports/`
  and `flush_reports` retries delivery on later ticks until the primary accepts it (or gives a
  terminal refusal, or the retention window expires).
"""

import asyncio
import contextlib
import importlib
import json
import os
import secrets
import stat
import subprocess
import sys
import time
from collections.abc import Callable, Mapping
from pathlib import Path
from typing import Any, Final

from dreamference.admin.jobs import STATE_DONE, STATE_FAILED, AdminJobs
from dreamference.config.ports import DEFAULT_MODEL_PORT
from dreamference.forge.forge_bind import ForgeBind
from dreamference.node.agent_runs.agent_run import AgentRun
from dreamference.node.agent_runs.live_runs import CLOUD, LiveRuns
from dreamference.node.agent_runs.primary_runs import RUN_MEMORY, PrimaryRuns
from dreamference.node.node_serve import NodeServe
from dreamference.remote.cloud_node_job import COMPLETED, FAILED, NodeJob
from dreamference.remote.cloud_task_isolation import Isolation
from dreamference.remote.cloud_task_result import Result
from dreamference.remote.cloud_task_rules import ID_RE, WINDOWS
from dreamference.remote.cloud_task_sandbox import Sandbox
from dreamference.vllm_server.model_gate_cloud import (
    JOB_KEYS,
    LOCAL_NODE,
    LOCAL_REPORTS_DIR,
    PENDING,
    REPORT_BODY_LIMIT,
    REPORT_PATH,
    RUNNING,
    SPOOL_DIR,
    STARTED,
    STARTING,
    STARTING_DIFF,
    WAIT_LIMIT_S,
    CloudTasks,
)
from dreamference.vllm_server.model_gate_placement import PRIMARY, SECONDARY, Config, GatePlacement

REPORTS_DIR: Final[str] = LOCAL_REPORTS_DIR
SPACES_DIR: Final[str] = "cloud-spaces"
CONSUMER_DIR: Final[str] = "cloud-consumer"
CONSUMER_LOCK: Final[str] = "lock"
JSON_SUFFIX: Final[str] = ".json"
POST_METHOD: Final[str] = "POST"
HTTP_OK: Final[int] = 200
# The primary keeps no such task, or it has ended there.
TASK_GONE: Final[frozenset[int]] = frozenset({404, 409})
REPORTS_MAX: Final[int] = 64
REPORT_KEEP_S: Final[float] = 7 * 86400.0
JOB_DOC_LIMIT: Final[int] = 256 * 1024
NANOSECONDS: Final[float] = 1e9
TERMINAL_STATUSES: Final[frozenset[int]] = frozenset({200, 400, 404, 409})
SYSTEM_ADMIN: Final[dict[str, str]] = {"id": "system", "username": "cloud-task"}
ENVELOPE_KEYS: Final[frozenset[str]] = frozenset({"task_id", "secret", "report", "created_at"})

ReportSender = Callable[[Path, dict[str, Any]], int]
JobFactory = Callable[[Path, Path], NodeJob]

_UNIT_JOB_FACTORY: JobFactory | None = None
_UNIT_REPORT_SENDER: ReportSender | None = None


def set_unit_seams(
    job_factory: JobFactory | None = None,
    report_sender: ReportSender | None = None,
) -> None:
    """Install test seams for `run_unit_job` inside the current process; None restores defaults.

    Args:
        job_factory: Builds the `NodeJob` runner for `(state_dir, jobs_root)`.
        report_sender: Sends a persisted report envelope and returns the HTTP status (0 on network error).
    """
    global _UNIT_JOB_FACTORY, _UNIT_REPORT_SENDER
    _UNIT_JOB_FACTORY = job_factory
    _UNIT_REPORT_SENDER = report_sender


def subprocess_step(
    argv: list[str],
    *,
    cwd: Path,
    env: dict[str, str],
    stdin: str = "",
    timeout: float = 60.0,
) -> Result:
    """Run one bounded subprocess step for `NodeJob` without a shell.

    Args:
        argv: Command and arguments.
        cwd: Working directory.
        env: Scrubbed environment dictionary.
        stdin: Standard input text.
        timeout: Step timeout in seconds.

    Returns:
        Result: Exit code, stdout and stderr.
    """
    try:
        ran = subprocess.run(
            argv,
            cwd=str(cwd),
            env=env,
            input=stdin,
            capture_output=True,
            text=True,
            timeout=timeout,
            check=False,
        )
    except (OSError, subprocess.TimeoutExpired) as error:
        return Result(1, "", type(error).__name__)
    return Result(ran.returncode, ran.stdout, ran.stderr)


def _placement(state_dir: Path) -> tuple[str | None, Config | None]:
    """This machine's role and placement; no file is a primary with no nodes, a bad one is None."""
    placement = GatePlacement(str(state_dir))
    config = placement.config()
    if config is None:
        return (None if placement.unusable else PRIMARY), None
    return config.role, config


def _model_address(state_dir: Path) -> tuple[str, int] | None:
    """The one address a task may reach: the primary's gate, on the primary its own LAN address."""
    role, config = _placement(state_dir)
    if role == PRIMARY:
        own = ForgeBind.lan_addresses()
        return (own[0], DEFAULT_MODEL_PORT) if own else None
    if role != SECONDARY or config is None or config.primary is None:
        return None
    return config.primary.host, config.primary.port


def _linux_egress_seams(
    state_dir: Path,
) -> tuple[Callable[[str], bool], Callable[[str], None]]:
    """Build the Linux per-task network namespace seams; fail closed when unavailable."""
    address = _model_address(state_dir)
    if address is None:
        return (lambda _name: False), (lambda _name: None)
    try:
        module = importlib.import_module("dreamference.remote.cloud_task_egress")
        egress = module.TaskEgress(*address)
    except (ImportError, ValueError):
        return (lambda _name: False), (lambda _name: None)
    return egress.make, egress.drop


def default_node_job(state_dir: Path, jobs_root: Path) -> NodeJob:
    """Construct the node's isolated `NodeJob` runner for `state_dir` and `jobs_root`.

    Args:
        state_dir: The gate's state folder (`placement.json`).
        jobs_root: Root directory where per-task spaces are created.

    Returns:
        NodeJob: Isolated runner failing closed where network or host isolation is missing.
    """
    sandbox = Sandbox()
    if sandbox.linux:
        make_ns, drop_ns = _linux_egress_seams(state_dir)
    else:
        make_ns, drop_ns = (lambda _name: True), (lambda _name: None)
    return NodeJob(Isolation(str(jobs_root), make_ns, drop_ns), sandbox, subprocess_step)


def default_report_sender(state_dir: Path, envelope: dict[str, Any]) -> int:
    """Send one signed report call over TLS to the primary; 0 when unreachable.

    On the primary itself the envelope goes to the gate's store folder, for the gate to take.

    Args:
        state_dir: This machine's gate state folder (`placement.json`).
        envelope: Stored report record containing `task_id`, `secret` and `report`.

    Returns:
        int: HTTP status code from the primary, or 0 when unreachable or unconfigured.
    """
    role, config = _placement(state_dir)
    if role == PRIMARY:
        store = CloudTasks(str(state_dir)).store_dir()
        # Without a store folder the envelope already is where the gate looks.
        kept = store != state_dir and persist_report(
            store,
            envelope["task_id"],
            envelope["secret"],
            envelope["report"],
            envelope["created_at"],
        )
        return HTTP_OK if kept else 0
    placement = GatePlacement(str(state_dir))
    if config is None or config.role != SECONDARY or config.primary is None or config.key is None:
        return 0
    payload = json.dumps(
        {
            "task_id": envelope["task_id"],
            "secret": envelope["secret"],
            "report": envelope["report"],
        }
    ).encode()
    try:
        status, _ = asyncio.run(
            placement.call(
                config.primary,
                POST_METHOD,
                REPORT_PATH,
                payload,
                (config.key, config.node_id),
                None,
            )
        )
    except OSError:
        return 0
    return int(status)


def _open_private_dir(folder: Path, *, create: bool) -> int | None:
    """Open an owner-only real directory as a descriptor without following symlinks."""
    if create:
        with contextlib.suppress(OSError):
            folder.parent.mkdir(parents=True, exist_ok=True)
            folder.mkdir(mode=0o700, exist_ok=True)
    flags = os.O_RDONLY | getattr(os, "O_DIRECTORY", 0) | getattr(os, "O_NOFOLLOW", 0)
    try:
        dfd = os.open(folder, flags)
    except OSError:
        return None
    try:
        info = os.fstat(dfd)
        owned = not hasattr(os, "geteuid") or info.st_uid == os.geteuid()
        private = sys.platform == WINDOWS or not (info.st_mode & (stat.S_IRWXG | stat.S_IRWXO))
        if stat.S_ISDIR(info.st_mode) and owned and private:
            return dfd
    except OSError:
        os.close(dfd)
        return None
    os.close(dfd)
    return None


def _read_json_at(dfd: int, name: str, limit: int) -> Any | None:  # noqa: ANN401
    """Read one bounded regular JSON file inside `dfd` without following symlinks."""
    flags = os.O_RDONLY | getattr(os, "O_NOFOLLOW", 0) | getattr(os, "O_NONBLOCK", 0)
    try:
        fd = os.open(name, flags, dir_fd=dfd)
    except OSError:
        return None
    try:
        with os.fdopen(fd, "rb") as stream:
            info = os.fstat(stream.fileno())
            if not stat.S_ISREG(info.st_mode) or info.st_size > limit:
                return None
            raw = stream.read(limit + 1)
    except OSError:
        return None
    if len(raw) > limit:
        return None
    try:
        return json.loads(raw)
    except (ValueError, RecursionError):
        return None


def _envelope_ok(doc: object) -> bool:
    """True when `doc` is a well-formed persisted report envelope."""
    if not isinstance(doc, dict) or set(doc) != ENVELOPE_KEYS:
        return False
    return (
        isinstance(doc["task_id"], str)
        and bool(ID_RE.fullmatch(doc["task_id"]))
        and isinstance(doc["secret"], str)
        and isinstance(doc["report"], dict)
        and isinstance(doc["created_at"], int | float)
        and not isinstance(doc["created_at"], bool)
    )


def _dir_names(dfd: int) -> list[str]:
    """List sorted entry names from an open directory descriptor (`os.scandir`)."""
    with os.scandir(dfd) as entries:
        return sorted(entry.name for entry in entries)


def _unlink_at(dfd: int, name: str) -> None:
    """Remove `name` inside `dfd`, ignoring missing-file or permission errors."""
    with contextlib.suppress(OSError):
        os.unlink(name, dir_fd=dfd)


def _prune_reports_at(dfd: int, now: float) -> int:
    """Drop expired or unreadable report files inside `dfd` and return the live count."""
    live = 0
    for name in _dir_names(dfd):
        if not name.endswith(JSON_SUFFIX):
            continue
        doc = _read_json_at(dfd, name, REPORT_BODY_LIMIT)
        if doc is None or not _envelope_ok(doc) or now - float(doc["created_at"]) > REPORT_KEEP_S:
            _unlink_at(dfd, name)
            continue
        live += 1
    return live


def persist_report(
    state_dir: Path,
    task_id: str,
    secret: str,
    report: dict[str, Any],
    now: float | None = None,
) -> bool:
    """Persist a finished task's signed report (mode 0600) so it survives a primary outage.

    Args:
        state_dir: The secondary gate's state folder.
        task_id: Checked task identifier.
        secret: The task's one-time report secret.
        report: The outcome report dictionary (`status`, `turns`, `diff`, `error`).
        now: Optional timestamp override.

    Returns:
        bool: True when the report file is safely on disk in `cloud-reports/`.
    """
    if not ID_RE.fullmatch(task_id):
        return False
    dfd = _open_private_dir(state_dir / REPORTS_DIR, create=True)
    if dfd is None:
        return False
    stamp = time.time() if now is None else now
    target = task_id + JSON_SUFFIX
    temp = f".{task_id}.{secrets.token_hex(4)}.tmp"
    try:
        live = _prune_reports_at(dfd, stamp)
        if live >= REPORTS_MAX and target not in _dir_names(dfd):
            return False
        payload = json.dumps(
            {"task_id": task_id, "secret": secret, "report": report, "created_at": stamp}
        ).encode()
        if len(payload) > REPORT_BODY_LIMIT:
            return False
        fd = os.open(temp, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600, dir_fd=dfd)
        try:
            with os.fdopen(fd, "wb") as handle:
                handle.write(payload)
            os.replace(temp, target, src_dir_fd=dfd, dst_dir_fd=dfd)
        finally:
            with contextlib.suppress(OSError):
                os.unlink(temp, dir_fd=dfd)
    except OSError:
        return False
    finally:
        os.close(dfd)
    return True


def _delete_report(state_dir: Path, task_id: str) -> None:
    """Delete one persisted report file from `cloud-reports/` when present."""
    dfd = _open_private_dir(state_dir / REPORTS_DIR, create=False)
    if dfd is None:
        return
    try:
        _unlink_at(dfd, task_id + JSON_SUFFIX)
    finally:
        os.close(dfd)


def save_and_send_report(
    state_dir: Path,
    task_id: str,
    secret: str,
    report: dict[str, Any],
    *,
    sender: ReportSender | None = None,
    now: float | None = None,
) -> bool:
    """Persist a report on the node first, then attempt immediate delivery to the primary.

    Args:
        state_dir: The secondary gate's state folder.
        task_id: Checked task identifier.
        secret: The task's report secret.
        report: The report payload.
        sender: Optional report delivery function.
        now: Optional timestamp override.

    Returns:
        bool: True when the primary accepted the report (`200 OK`).
    """
    stamp = time.time() if now is None else now
    saved = persist_report(state_dir, task_id, secret, report, stamp)
    deliver = sender or _UNIT_REPORT_SENDER or default_report_sender
    envelope = {"task_id": task_id, "secret": secret, "report": report, "created_at": stamp}
    status = deliver(state_dir, envelope)
    if saved and status in TERMINAL_STATUSES:
        _delete_report(state_dir, task_id)
    return status == HTTP_OK


def run_unit_job(
    inputs: Mapping[str, Any],
    *,
    progress: Callable[[int | None, str], None],
    log: Callable[[str], None],
) -> dict[str, Any]:
    """Execute one cloud task inside its `AdminJobs` service unit (`cloud.node_job`).

    Args:
        inputs: Queued unit inputs with `report_secret` restored from private storage.
        progress: Unit progress callback (unused; output stays private).
        log: Unit log callback (unused; output stays private).

    Returns:
        dict[str, Any]: `AdminJobs.execute` result envelope (`ok` and `status`).
    """
    del progress, log
    job = {key: inputs.get(key) for key in JOB_KEYS}
    if STARTING_DIFF in inputs:
        job[STARTING_DIFF] = inputs[STARTING_DIFF]
    raw_state = inputs.get("state_dir")
    raw_root = inputs.get("jobs_root")
    if (
        not CloudTasks.job_ok(job)
        or not isinstance(raw_state, str)
        or not raw_state
        or not isinstance(raw_root, str)
        or not raw_root
    ):
        return {"ok": False, "status": FAILED}
    state_dir = Path(raw_state)
    jobs_root = Path(raw_root)
    factory = _UNIT_JOB_FACTORY or default_node_job
    runner = factory(state_dir, jobs_root)
    task_id = str(job["task_id"])
    secret = str(job["report_secret"])
    outcome = runner.run(
        job,
        lambda report_doc: save_and_send_report(state_dir, task_id, secret, report_doc),
    )
    return {"ok": outcome.status == COMPLETED, "status": outcome.status}


class CloudJobConsumer:
    """Claims spooled cloud tasks into `AdminJobs` units and retries held reports."""

    def __init__(
        self,
        state_dir: str | Path,
        *,
        jobs_root: str | Path | None = None,
        admin_bin: str | None = None,
        sender: ReportSender | None = None,
        clock: Callable[[], float] = time.time,
    ) -> None:
        """Set up the consumer for a secondary node's gate state folder.

        Args:
            state_dir: The gate's state folder (`cloud.json`, `placement.json`, `cloud-jobs/`).
            jobs_root: Root directory for isolated task workspaces; defaults under `state_dir`.
            admin_bin: Path to `ragon-admin` for `AdminJobs.start`.
            sender: Optional report sender seam for tests.
            clock: Wall-clock seconds callable.
        """
        self.state_dir = Path(state_dir)
        self.jobs_root = Path(jobs_root) if jobs_root is not None else self.state_dir / SPACES_DIR
        self.admin_bin = admin_bin or NodeServe.admin_executable()
        self.sender = sender or default_report_sender
        self.clock = clock
        self.gate = CloudTasks(str(state_dir), clock=clock)
        self.primary_silent = False

    @contextlib.contextmanager
    def _locked(self) -> Any:  # noqa: ANN401
        """Serialize consumer ticks on this node when `fcntl` is available."""
        dfd = _open_private_dir(self.state_dir / CONSUMER_DIR, create=True)
        if dfd is None:
            yield False
            return
        fd: int | None = None
        held = True
        try:
            try:
                flags = os.O_WRONLY | os.O_CREAT | getattr(os, "O_NOFOLLOW", 0)
                fd = os.open(CONSUMER_LOCK, flags, 0o600, dir_fd=dfd)
                import fcntl

                fcntl.flock(fd, fcntl.LOCK_EX | fcntl.LOCK_NB)
            except ImportError:
                pass
            except OSError:
                held = False
            yield held
        finally:
            if fd is not None:
                os.close(fd)
            os.close(dfd)

    def _flush_one_report(self, dfd: int, name: str) -> bool:
        """Deliver one persisted report file; unlink on terminal outcome, True on `200 OK`."""
        doc = _read_json_at(dfd, name, REPORT_BODY_LIMIT)
        if doc is None or not _envelope_ok(doc):
            _unlink_at(dfd, name)
            return False
        status = self.sender(self.state_dir, doc)
        if status in TERMINAL_STATUSES:
            _unlink_at(dfd, name)
        return status == HTTP_OK

    def flush_reports(self) -> int:
        """Retry every waiting report in `cloud-reports/`; return how many reached `200 OK`."""
        dfd = _open_private_dir(self.state_dir / REPORTS_DIR, create=False)
        if dfd is None:
            return 0
        delivered = 0
        now = self.clock()
        try:
            _prune_reports_at(dfd, now)
            for name in _dir_names(dfd):
                if name.endswith(JSON_SUFFIX) and self._flush_one_report(dfd, name):
                    delivered += 1
        finally:
            os.close(dfd)
        return delivered

    def _waiting_jobs(self, dfd: int) -> list[tuple[str, float]]:
        """The task ids in the spool and when each came, the first first.

        What is no job is removed, and so is a job whose task has ended, also for waiting too long.
        """
        found = []
        for name in _dir_names(dfd):
            if not name.endswith(JSON_SUFFIX):
                continue
            task_id = name.removesuffix(JSON_SUFFIX)
            with contextlib.suppress(OSError):
                came = os.stat(name, dir_fd=dfd, follow_symlinks=False).st_mtime_ns
                if self._job(dfd, task_id) is None or self._given_up(task_id, came / NANOSECONDS):
                    os.unlink(name, dir_fd=dfd)
                else:
                    found.append((came, task_id))
        return [(task_id, came / NANOSECONDS) for came, task_id in sorted(found)]

    def _given_up(self, task_id: str, came: float) -> bool:
        """Whether nobody waits for this job any more; a store that cannot be read keeps it.

        On a node the primary decides at the start (`_primary_lets_start`): it may have stopped the
        task's clock. What the primary never answers for goes when its report would.
        """
        try:
            task = self.gate.job_task(task_id)
        except (OSError, ValueError):
            return False
        if task is None:
            limit = REPORT_KEEP_S if self._is_node() else WAIT_LIMIT_S
            return self.clock() - came >= limit
        return task.get("status") not in (PENDING, RUNNING)

    def _is_node(self) -> bool:
        return _placement(self.state_dir)[0] == SECONDARY

    def _may_start(self, dfd: int, job: dict[str, Any]) -> bool:
        """Ask the gate that keeps the task right before the launch, and claim the start there.

        Raises:
            OSError: The store cannot be read or used; the job waits for the next tick.
        """
        task_id = job["task_id"]
        came = os.stat(task_id + JSON_SUFFIX, dir_fd=dfd, follow_symlinks=False).st_mtime
        try:
            if self._asks_primary(task_id):
                return self._primary_lets_start(dfd, job)
            return self.gate.claim_start(dfd, task_id, came)
        except ValueError as error:
            raise OSError(str(error)) from error

    def _asks_primary(self, task_id: str) -> bool:
        """Whether another machine keeps this job's task and its clock."""
        return self._is_node() and self.gate.job_task(task_id) is None

    def _primary_lets_start(self, dfd: int, job: dict[str, Any]) -> bool:
        """Claim the start at the primary; without its yes the job stays and is asked for again."""
        status = self._tell_primary(job, STARTING)
        if status in TASK_GONE:
            _unlink_at(dfd, job["task_id"] + JSON_SUFFIX)
        return status == HTTP_OK

    def _tell_primary(self, job: dict[str, Any], word: str) -> int:
        """Say where a job's start is; the primary's answer, 0 when it is away."""
        # One call per pass waits for a primary that is away: the queue's lock is held meanwhile.
        if self.primary_silent:
            return 0
        envelope = {
            "task_id": job["task_id"],
            "secret": job["report_secret"],
            "report": {"status": word},
            "created_at": self.clock(),
        }
        status = self.sender(self.state_dir, envelope)
        self.primary_silent = status == 0
        return status

    def _note_start(self, dfd: int, task_id: str) -> None:
        """A job's unit is up: its hour begins, here and at the primary that keeps its task.

        When the primary does not hear it, the claim stands there and the task has its whole day.
        """
        self.gate.note_start(dfd, task_id)
        with contextlib.suppress(OSError, ValueError):
            job = self._job(dfd, task_id) if self._asks_primary(task_id) else None
            if job is not None:
                self._tell_primary(job, STARTED)

    def _take_back_claims(self, dfd: int, waiting: list[tuple[str, float]], live: LiveRuns) -> None:
        """A job whose start was claimed but did not happen waits again, with its whole hour."""
        for task_id, came in waiting:
            if (
                self.gate.start_noted(task_id)
                and live.used(AgentRun(task_id, CLOUD, RUN_MEMORY, came)) is None
                and self._ended_as(task_id) is None
            ):
                self.gate.forget_start(dfd, task_id)

    @staticmethod
    def _job(dfd: int, task_id: str) -> dict[str, Any] | None:
        """The spooled job of a task, None when it is not there or not well formed."""
        if not ID_RE.fullmatch(task_id):
            return None
        job = _read_json_at(dfd, task_id + JSON_SUFFIX, JOB_DOC_LIMIT)
        if not isinstance(job, dict) or not CloudTasks.job_ok(job) or job["task_id"] != task_id:
            return None
        return job

    def _launch(self, dfd: int, task_id: str, node_id: str, live: LiveRuns) -> bool:
        """Start one spooled job as an `AdminJobs` unit; False when it cannot start.

        The job stays in the spool until its unit runs, so that a consumer that dies before that
        loses nothing. A job that is still there although it has already run is not run again.

        Raises:
            OSError: The job could not be written down; it waits for the next tick.
        """
        job = self._job(dfd, task_id)
        if job is None:
            return False
        ended = self._ended_as(task_id)
        if ended is None:
            if not self._may_start(dfd, job):
                return False
            record = self._start_unit(job, node_id)
            if record.get("state") != STATE_FAILED:
                live.launched(task_id, str(record["id"]))
                return True
            ended = STATE_FAILED
        if ended == STATE_FAILED:
            self._report_no_start(task_id, str(job["report_secret"]))
        _unlink_at(dfd, task_id + JSON_SUFFIX)
        return False

    @staticmethod
    def _ended_as(task_id: str) -> str | None:
        """How this task's own job ended; None when it never ran, or was cut off."""
        for record in AdminJobs.records():
            if (
                record.get("action") == AdminJobs.CLOUD_JOB_ACTION
                and record["inputs"].get("task_id") == task_id
                and record.get("state") in (STATE_DONE, STATE_FAILED)
            ):
                return str(record["state"])
        return None

    def _start_unit(self, job: dict[str, Any], node_id: str) -> dict[str, Any]:
        """Write the job's record and start its unit; the record says `failed` when it cannot."""
        request = {
            "node": node_id,
            "action": AdminJobs.CLOUD_JOB_ACTION,
            "inputs": {
                **job,
                "state_dir": str(self.state_dir),
                "jobs_root": str(self.jobs_root),
            },
            "admin": SYSTEM_ADMIN,
            "secret_fields": ("report_secret", STARTING_DIFF),
            "cancellable": False,
        }
        return AdminJobs.start(request, self.admin_bin)

    def _report_no_start(self, task_id: str, secret: str) -> None:
        """Tell the gate that the job's unit could not start."""
        failed_report = {
            "status": FAILED,
            "turns": [],
            "diff": "",
            "error": "The node could not start the job unit.",
        }
        save_and_send_report(
            self.state_dir,
            task_id,
            secret,
            failed_report,
            sender=self.sender,
            now=self.clock(),
        )

    def claim_spool(self) -> int:
        """Start the waiting jobs in `cloud-jobs/` that have a place now; return the count started.

        On a node only what its gate kept before nodes stopped taking tasks is there.
        """
        role, config = _placement(self.state_dir)
        if not CloudTasks(str(self.state_dir)).enabled() or role not in (PRIMARY, SECONDARY):
            return 0
        node_id = LOCAL_NODE if config is None else config.node_id
        dfd = _open_private_dir(self.state_dir / SPOOL_DIR, create=False)
        if dfd is None:
            return 0
        try:
            return self._start_in_turn(dfd, node_id)
        finally:
            os.close(dfd)

    def _start_in_turn(self, dfd: int, node_id: str) -> int:
        """Queue every spooled job and start those that may start now."""
        waiting = self._waiting_jobs(dfd)
        if not waiting:
            return 0
        live = LiveRuns()
        self.primary_silent = False
        self._take_back_claims(dfd, waiting, live)
        queue = PrimaryRuns.queue(live)
        for task_id, came in waiting:
            queue.add(AgentRun(task_id, CLOUD, RUN_MEMORY, came))
        with contextlib.suppress(
            OSError
        ):  # The first job not written down waits for the next tick.
            queue.start(
                lambda run: self._launch(dfd, run.run_id, node_id, live),
                mine=lambda run: run.kind == CLOUD,
            )
        spooled = {task_id for task_id, _ in waiting}
        # Also the jobs that a consumer started before it died: they run, so they wait no longer. A
        # job with a record and no unit yet stays: its consumer may have died between the two.
        held = [run.run_id for run in queue.running() if run.run_id in spooled]
        running = [task_id for task_id in held if live.begun(task_id)]
        for task_id in running:
            self._note_start(dfd, task_id)
            _unlink_at(dfd, task_id + JSON_SUFFIX)
        return len(running)

    def tick(self) -> dict[str, int]:
        """Run one consumer pass: flush waiting reports, then claim spooled jobs into units.

        Returns:
            dict[str, int]: Counts of `"started"` units and `"delivered"` held reports.
        """
        with self._locked() as held:
            if not held:
                return {"started": 0, "delivered": 0}
            delivered = self.flush_reports()
            started = self.claim_spool()
            return {"started": started, "delivered": delivered}
